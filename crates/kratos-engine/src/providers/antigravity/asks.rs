use kratos_acp_client::{PermissionAsk, PermissionOptionKind, ToolCall, ToolKind as AcpToolKind};
use kratos_command_safety::DangerousCommandPlatform;
use kratos_protocol::{
    AgentItem, Approval, ApprovalDecision, ApprovalId, ApprovalOutcome, ApprovalRequest, AskReason,
    ExtraAccess, Permission, SavedToolRule, ThreadEventBody, ThreadId, ThreadSettings, ToolKind,
    ToolRule, TurnId,
};
use kratos_store::Settle;

use super::NAME;
use super::actor::Actor;
use super::steps::{command_line, file_changes, is_kratos_tool, working_folder};
use super::threads::ThreadState;
use crate::providers::ProviderError;
use crate::providers::danger::is_dangerous;
use crate::providers::recovery::settle_closed;
use crate::providers::requests::{
    append_provider_error, record_approval, settle_approval_write, stored_approval,
};
use crate::providers::tool_rules::{asked_by, rule_for};

const MANY_ANSWERS: &str = "Antigravity asked a question with several answers, which Kratos cannot show yet, so it was closed without an answer";

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Allow,
    Refuse,
    Ask(AskReason),
}

impl Actor {
    pub(super) async fn on_permission(&mut self, thread_id: &ThreadId, ask: PermissionAsk) {
        self.end_quiet(thread_id);
        let Some(turn) = self.threads.get(thread_id).and_then(ThreadState::turn) else {
            return;
        };
        if turn.stop.is_requested() {
            return;
        }
        let call = turn.steps.completed_with(ask.request.tool_call.clone());
        let (turn_id, settings) = (turn.id.clone(), turn.settings.clone());
        if settings.plan_mode && call.kind == Some(AcpToolKind::SwitchMode) {
            if let Some(plan) = proposed_plan(&call) {
                self.record_plan(thread_id, turn_id, plan).await;
            }
            reject(ask);
            return;
        }
        if offers(&ask, PermissionOptionKind::AllowOnce) > 1 {
            append_provider_error(self, thread_id, turn_id, MANY_ANSWERS.to_owned(), false).await;
            return;
        }
        let Ok(rules) = self.store.call(|store| store.tool_rules()).await else {
            reject(ask);
            return;
        };
        match verdict(&call, &settings, &rules) {
            Verdict::Allow => allow(ask),
            Verdict::Refuse => reject(ask),
            Verdict::Ask(why) => self.ask_user(thread_id, turn_id, &call, why, ask).await,
        }
    }

    async fn record_plan(&mut self, thread_id: &ThreadId, turn_id: TurnId, item: AgentItem) {
        let _ = self
            .write(thread_id, move |write| {
                write
                    .append(ThreadEventBody::ItemCompleted {
                        turn_id,
                        item,
                        reason: None,
                    })
                    .map(drop)
            })
            .await;
    }

    async fn ask_user(
        &mut self,
        thread_id: &ThreadId,
        turn_id: TurnId,
        call: &ToolCall,
        why: AskReason,
        ask: PermissionAsk,
    ) {
        let id = ApprovalId::new(uuid::Uuid::new_v4().to_string());
        let approval = Approval {
            id: id.clone(),
            turn_id,
            item_id: Some(call.tool_call_id.clone()),
            request: shown(call),
            why,
        };
        let recorded = record_approval(self, thread_id, approval).await;
        let turn = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::turn_mut);
        if let (Ok(()), Some(turn)) = (recorded, turn) {
            turn.requests.approvals.insert(id, ask);
        }
    }

    pub(super) async fn decide(
        &mut self,
        id: ApprovalId,
        decision: ApprovalDecision,
    ) -> Result<ApprovalOutcome, ProviderError> {
        self.refuse_if_parked()?;
        let waiting = self.threads.iter_mut().find_map(|(thread_id, thread)| {
            let ask = thread.turn_mut()?.requests.approvals.remove(&id)?;
            Some((thread_id.clone(), ask))
        });
        let Some((thread_id, ask)) = waiting else {
            return stored_approval(&self.store, &id).await;
        };
        let outcome = settle_approval_write(self, &thread_id, id, Settle::Decide(decision)).await?;
        match decision {
            ApprovalDecision::Accept | ApprovalDecision::AcceptForSession => allow(ask),
            ApprovalDecision::Decline => reject(ask),
            ApprovalDecision::Cancel => {
                ask.cancel();
                self.interrupt(&thread_id, None).await;
            }
        }
        Ok(outcome)
    }

    pub(super) async fn close_requests(
        &mut self,
        thread_id: &ThreadId,
        reason: &str,
    ) -> Result<(), ProviderError> {
        let Some(turn) = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::turn_mut)
        else {
            return Ok(());
        };
        let extracted = turn.requests.extract_matching(|_| true, |()| true);
        if extracted.closed.is_empty() {
            return Ok(());
        }
        let (closed, reason) = (extracted.closed, reason.to_owned());
        self.write(thread_id, move |write| {
            settle_closed(write, &closed, &reason)
        })
        .await
    }
}

fn offers(ask: &PermissionAsk, kind: PermissionOptionKind) -> usize {
    let options = ask.request.options.iter();
    options.filter(|option| option.kind == kind).count()
}

fn choose(ask: PermissionAsk, kind: PermissionOptionKind) {
    let option = ask
        .request
        .options
        .iter()
        .find(|option| option.kind == kind)
        .map(|option| option.option_id.clone());
    match option {
        Some(option) => {
            ask.choose(&option);
        }
        None => ask.cancel(),
    }
}

fn allow(ask: PermissionAsk) {
    choose(ask, PermissionOptionKind::AllowOnce);
}

fn reject(ask: PermissionAsk) {
    choose(ask, PermissionOptionKind::RejectOnce);
}

fn tool_kind(call: &ToolCall) -> Option<ToolKind> {
    match call.kind? {
        AcpToolKind::Execute => Some(ToolKind::Commands),
        AcpToolKind::Edit | AcpToolKind::Delete | AcpToolKind::Move => Some(ToolKind::Edits),
        AcpToolKind::Read | AcpToolKind::Search => Some(ToolKind::Reads),
        AcpToolKind::Fetch => Some(ToolKind::Web),
        AcpToolKind::Think | AcpToolKind::SwitchMode | AcpToolKind::Other => None,
    }
}

fn verdict(call: &ToolCall, settings: &ThreadSettings, rules: &[SavedToolRule]) -> Verdict {
    if is_kratos_tool(call) {
        return Verdict::Allow;
    }
    let name = call.name.as_deref().unwrap_or_default();
    let rule = rule_for(rules, name, tool_kind(call));
    match rule.map(|saved| (saved.rule, saved)) {
        Some((ToolRule::Block, _)) => return Verdict::Refuse,
        Some((ToolRule::Ask, saved)) => return Verdict::Ask(asked_by(saved)),
        Some((ToolRule::Allow, _)) if !settings.plan_mode => return Verdict::Allow,
        _ => {}
    }
    if settings.runs_without_asking() {
        Verdict::Allow
    } else if settings.permission == Permission::FullAccess {
        verdict_while_planning_in_yolo(call)
    } else {
        Verdict::Ask(AskReason::AskEveryAction)
    }
}

fn verdict_while_planning_in_yolo(call: &ToolCall) -> Verdict {
    match tool_kind(call) {
        Some(ToolKind::Commands) if is_dangerous_here(&command_line(call)) => {
            Verdict::Ask(AskReason::Dangerous)
        }
        Some(ToolKind::Commands | ToolKind::Reads | ToolKind::Web) => Verdict::Allow,
        Some(ToolKind::Edits) | None => Verdict::Ask(AskReason::AskEveryAction),
    }
}

fn is_dangerous_here(command: &str) -> bool {
    let platform = DangerousCommandPlatform::host();
    let shell: &[&str] = if platform == DangerousCommandPlatform::Windows {
        &["powershell.exe", "-NoProfile", "-Command", command]
    } else {
        &["bash", "-lc", command]
    };
    let words: Vec<String> = shell.iter().map(|word| (*word).to_owned()).collect();
    is_dangerous(&words, platform)
}

fn proposed_plan(call: &ToolCall) -> Option<AgentItem> {
    let text = call
        .content
        .iter()
        .flatten()
        .filter_map(|part| part["content"]["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    (!text.trim().is_empty()).then(|| AgentItem::Plan {
        id: call.tool_call_id.clone(),
        text,
    })
}

fn shown(call: &ToolCall) -> ApprovalRequest {
    if call.kind == Some(AcpToolKind::Execute) {
        return ApprovalRequest::Command {
            command: command_line(call),
            cwd: working_folder(call),
            reason: None,
            access: ExtraAccess::default(),
        };
    }
    let changes = file_changes(call);
    if !changes.is_empty() {
        return ApprovalRequest::FileChanges {
            changes,
            reason: None,
        };
    }
    let action = call.title.as_deref().or(call.name.as_deref());
    ApprovalRequest::Permissions {
        reason: Some(format!(
            "{NAME} wants to use: {}",
            action.unwrap_or("a tool it did not name")
        )),
        access: ExtraAccess::default(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn call(kind: &str, title: &str) -> ToolCall {
        serde_json::from_value(json!({
            "toolCallId": "c", "name": "a_tool", "kind": kind, "title": title,
        }))
        .unwrap()
    }

    fn under(permission: Permission, plan_mode: bool, rules: &[SavedToolRule]) -> Verdict {
        let settings = ThreadSettings {
            permission,
            plan_mode,
            ..ThreadSettings::default()
        };
        verdict(&call("execute", "cargo test"), &settings, rules)
    }

    #[test]
    fn only_yolo_answers_agy_without_the_user() {
        let ask = || Verdict::Ask(AskReason::AskEveryAction);
        assert_eq!(under(Permission::FullAccess, false, &[]), Verdict::Allow);
        assert_eq!(under(Permission::FullAccess, true, &[]), Verdict::Allow);
        assert_eq!(under(Permission::ApproveForMe, false, &[]), ask());
        assert_eq!(under(Permission::AskMe, false, &[]), ask());
        assert_eq!(under(Permission::AskMe, true, &[]), ask());
    }

    #[test]
    fn planning_in_yolo_still_asks_before_an_edit_or_a_dangerous_command() {
        let settings = ThreadSettings {
            permission: Permission::FullAccess,
            plan_mode: true,
            ..ThreadSettings::default()
        };
        assert_eq!(
            verdict(&call("edit", "Edit a.rs"), &settings, &[]),
            Verdict::Ask(AskReason::AskEveryAction)
        );
        if DangerousCommandPlatform::host() == DangerousCommandPlatform::Windows {
            let opens_a_page = call("execute", "Start-Process https://example.com");
            assert_eq!(
                verdict(&opens_a_page, &settings, &[]),
                Verdict::Ask(AskReason::Dangerous)
            );
        }
    }

    #[test]
    fn a_saved_rule_beats_the_permission_but_allow_never_leaves_plan_mode() {
        let rule = |rule| {
            [SavedToolRule {
                tool: "commands".into(),
                rule,
            }]
        };
        assert_eq!(
            under(Permission::FullAccess, false, &rule(ToolRule::Block)),
            Verdict::Refuse
        );
        assert!(matches!(
            under(Permission::FullAccess, false, &rule(ToolRule::Ask)),
            Verdict::Ask(AskReason::ToolRule { .. })
        ));
        assert_eq!(
            under(Permission::AskMe, false, &rule(ToolRule::Allow)),
            Verdict::Allow
        );
        assert!(matches!(
            under(Permission::AskMe, true, &rule(ToolRule::Allow)),
            Verdict::Ask(_)
        ));
    }
}
