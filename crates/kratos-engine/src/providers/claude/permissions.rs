use std::path::{Path, PathBuf};

use kratos_claude_client::{CanUseTool, ControlRequest, IncomingControl};
use kratos_protocol::{
    ApprovalRequest, CappedText, ExtraAccess, Question, QuestionId, QuestionItem, QuestionOption,
    ThreadEventBody, ThreadId, ToolKind, TurnId,
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::super::paths::ProtectedFolders;
use super::actor::Actor;
use super::edits;
use super::hooks::{Ended, tool_item};
use super::paths;
use super::policy::{self, Action, Decision};
use super::requests::{PendingApproval, PendingQuestion, QuestionAsker};
use super::shell::{self, Shell};
use super::wire;
use crate::providers::plans::{PLAN_RECEIVED, proposed_plan};
use crate::providers::tool_rules::rule_for;
use crate::providers::writes;

const REFUSED: &str =
    "Kratos denied a protected read or an unknown, unreadable, disabled, or plan-exit tool request";

pub(super) fn startup(control: IncomingControl) {
    let queued = match &control.request {
        ControlRequest::HookCallback(_) => control.answer(
            json!({ "continue": false, "stopReason": "No tool hook may run before a turn" }),
        ),
        _ => control.fail("No tool may run before a Claude turn starts"),
    };
    if !queued {
        eprintln!("claude: the request was withdrawn before Kratos refused it");
    }
}

fn is_clean_text(text: &str) -> bool {
    !text.trim().is_empty() && !text.contains('\0')
}

pub(super) fn edit_path<'a>(tool: &str, input: &'a Value) -> Option<&'a str> {
    let key = match tool {
        "Write" | "Edit" | "MultiEdit" => "file_path",
        "NotebookEdit" => "notebook_path",
        _ => return None,
    };
    input[key].as_str().filter(|path| is_clean_text(path))
}

fn tool_kind(tool: &str) -> Option<ToolKind> {
    match tool {
        "Bash" | "PowerShell" => Some(ToolKind::Commands),
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => Some(ToolKind::Edits),
        "Read" | "Glob" | "Grep" => Some(ToolKind::Reads),
        "WebFetch" | "WebSearch" => Some(ToolKind::Web),
        _ => None,
    }
}

fn action(tool: &CanUseTool, folder: &str, protected: &ProtectedFolders) -> Action {
    if !tool.input.is_object() {
        return Action::Invalid;
    }
    if let Some(shell) = Shell::of(&tool.tool_name) {
        return shell::action(shell, &tool.input);
    }
    match tool.tool_name.as_str() {
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => file_action(tool, folder, protected),
        "Read" | "Glob" | "Grep" => local_read_action(tool, folder, protected),
        _ => simple_tool_action(tool),
    }
}

fn simple_tool_action(tool: &CanUseTool) -> Action {
    match tool.tool_name.as_str() {
        "AskUserQuestion" => {
            let validation = kratos_protocol::TurnId::new("validation".into());
            if question(&tool.input, validation).is_some() {
                Action::Question
            } else {
                Action::Invalid
            }
        }
        "ExitPlanMode" => Action::ExitPlan,
        "TodoWrite" | "EnterPlanMode" => planning_action(tool),
        "WebFetch" | "WebSearch" => web_action(tool),
        "ToolSearch" | "Skill" => Action::Free,
        _ if is_kratos_mcp_tool(tool) => Action::Free,
        _ => Action::Unchecked,
    }
}

fn is_kratos_mcp_tool(tool: &CanUseTool) -> bool {
    let Some(name) = tool.tool_name.strip_prefix("mcp__kratos__") else {
        return false;
    };
    let spoofed = tool
        .mcp_server
        .as_ref()
        .is_some_and(|server| server.name != "kratos" || server.source == "sdk");
    !spoofed && crate::mcp::is_kratos_tool(name)
}

fn planning_action(tool: &CanUseTool) -> Action {
    let readable = tool.tool_name == "EnterPlanMode" || tool.input["todos"].is_array();
    if readable {
        Action::Read
    } else {
        Action::Invalid
    }
}

fn web_action(tool: &CanUseTool) -> Action {
    let key = if tool.tool_name == "WebFetch" {
        "url"
    } else {
        "query"
    };
    if tool.input[key]
        .as_str()
        .is_some_and(|value| !value.trim().is_empty())
    {
        Action::Fetch
    } else {
        Action::Invalid
    }
}

fn read_scope(tool: &CanUseTool, folder: &str, home: Option<&Path>) -> Option<PathBuf> {
    let base = Path::new(folder);
    let raw = if tool.tool_name == "Read" {
        tool.input["file_path"].as_str()?
    } else {
        tool.input["pattern"]
            .as_str()
            .filter(|pattern| is_clean_text(pattern))?;
        match tool.input.get("path") {
            Some(path) => path.as_str()?,
            None => return Some(base.to_path_buf()),
        }
    };
    paths::expand(Some(raw).filter(|text| is_clean_text(text))?, base, home)
}

fn glob_prefix(pattern: &str) -> Option<&str> {
    let end = pattern
        .find(['*', '?', '[', '{', '('])
        .unwrap_or(pattern.len());
    let dynamic = &pattern[end..];
    let escapes = [
        "..", ":", "~", "{/", "{\\", ",/", ",\\", "(/", "(\\", "|/", "|\\",
    ];
    (!escapes.iter().any(|part| dynamic.contains(part))).then_some(&pattern[..end])
}

fn glob_scopes(tool: &CanUseTool, scope: &Path, home: Option<&Path>) -> Option<[PathBuf; 2]> {
    let prefix = tool.input["pattern"].as_str().and_then(glob_prefix)?;
    let joined = scope.join(prefix);
    let expanded = paths::expand(prefix, scope, home)?;
    joined.is_absolute().then_some([joined, expanded])
}

fn local_read_action(tool: &CanUseTool, folder: &str, protected: &ProtectedFolders) -> Action {
    let Some(scope) = read_scope(tool, folder, protected.home()) else {
        return Action::Invalid;
    };
    let mut searched = vec![scope.clone()];
    if tool.tool_name == "Glob" {
        let Some(extra) = glob_scopes(tool, &scope, protected.home()) else {
            return Action::Invalid;
        };
        searched.extend(extra);
    }
    for path in &searched {
        match protected.overlaps(path) {
            Ok(true) => return Action::ProtectedRead,
            Ok(false) => {}
            Err(_) => return Action::Invalid,
        }
    }
    Action::Read
}

#[derive(Deserialize)]
struct Questions {
    questions: Vec<Asked>,
}
#[derive(Deserialize)]
struct Asked {
    question: String,
    header: String,
    options: Vec<QuestionOption>,
}

fn question(input: &Value, turn_id: kratos_protocol::TurnId) -> Option<Question> {
    let parsed: Questions = serde_json::from_value(input.clone()).ok()?;
    if parsed.questions.is_empty()
        || parsed
            .questions
            .iter()
            .any(|item| item.question.trim().is_empty())
    {
        return None;
    }
    Some(Question {
        id: QuestionId::new(Uuid::new_v4().to_string()),
        turn_id,
        blocking: true,
        asked_in: kratos_protocol::AskedIn::Request,
        items: parsed
            .questions
            .into_iter()
            .map(|item| QuestionItem {
                id: item.question.clone(),
                question: item.question,
                header: item.header,
                options: item.options,
                allows_other: true,
                secret: false,
            })
            .collect(),
    })
}

impl Actor {
    pub(super) async fn on_control(&mut self, thread_id: &ThreadId, control: IncomingControl) {
        if !control.is_pending() {
            return;
        }
        if self.threads[thread_id].is_stopping()
            && matches!(control.request, ControlRequest::CanUseTool(_))
        {
            let _ = control
                .answer(json!({ "behavior": "deny", "message": "The Claude turn is stopping" }));
            return;
        }
        match control.request.clone() {
            ControlRequest::CanUseTool(tool) => self.on_tool(thread_id, control, tool).await,
            ControlRequest::HookCallback(hook) => self.on_hook(thread_id, control, hook).await,
            ControlRequest::Elicitation(request) => {
                self.on_elicitation(thread_id, control, request).await
            }
            _ => {
                let _ = control.fail("Unknown Claude control or MCP server");
            }
        }
    }

    async fn on_elicitation(
        &mut self,
        thread_id: &ThreadId,
        control: IncomingControl,
        request: kratos_claude_client::Elicitation,
    ) {
        let Some(turn_id) = self.threads[thread_id].running_id().cloned() else {
            let _ = control.answer(json!({ "action": "cancel" }));
            return;
        };
        let question = Question {
            id: QuestionId::new(Uuid::new_v4().to_string()),
            turn_id,
            blocking: true,
            asked_in: kratos_protocol::AskedIn::Request,
            items: vec![QuestionItem {
                id: "response".into(),
                header: request.mcp_server_name,
                question: match request.url {
                    Some(url) => format!("{}\n{url}", request.message),
                    None => request.message,
                },
                options: Vec::new(),
                allows_other: true,
                secret: false,
            }],
        };
        let pending = PendingQuestion {
            control,
            asker: QuestionAsker::Elicitation,
        };
        self.request_question(thread_id, pending, question).await;
    }

    async fn on_tool(&mut self, thread_id: &ThreadId, control: IncomingControl, tool: CanUseTool) {
        let Ok(rules) = self.store.call(|store| store.tool_rules()).await else {
            let _ = control.answer(
                json!({ "behavior": "deny", "message": "Kratos could not read the user's tool rules" }),
            );
            return;
        };
        let thread = &self.threads[thread_id];
        let Some(turn_id) = thread.running_id().cloned() else {
            let _ = control
                .answer(json!({ "behavior": "deny", "message": "No Claude turn is running" }));
            return;
        };
        let decision = policy::decide_under_rule(
            thread.turn_settings(),
            action(&tool, &thread.folder, &self.settings.protected),
            rule_for(&rules, &tool.tool_name, tool_kind(&tool.tool_name)),
        );
        let approval = |control| PendingApproval {
            control,
            input: tool.input.clone(),
        };
        match decision {
            Decision::Allow => self.allow_pending(thread_id, approval(control)),
            Decision::Ask(why) => {
                self.request_approval(thread_id, approval(control), why)
                    .await;
            }
            Decision::Question => {
                let question = question(&tool.input, turn_id).expect("validated before deciding");
                let pending = PendingQuestion {
                    control,
                    asker: QuestionAsker::Tool(tool.input),
                };
                self.request_question(thread_id, pending, question).await;
            }
            Decision::Block { tool: blocked } => {
                self.record_refused(thread_id, &tool, turn_id).await;
                let _ = control.answer(json!({ "behavior": "deny", "message": format!("The user's rule for {blocked} blocks this tool. Do not look for another way to do the same thing.") }));
            }
            Decision::Deny if tool.tool_name == "ExitPlanMode" => {
                self.receive_plan(thread_id, control, &tool, turn_id).await;
            }
            Decision::Deny => {
                self.record_refused(thread_id, &tool, turn_id).await;
                let _ = control.answer(json!({ "behavior": "deny", "message": REFUSED }));
            }
        }
    }

    async fn record_refused(&mut self, thread_id: &ThreadId, tool: &CanUseTool, turn_id: TurnId) {
        let refused = tool_item(
            &tool.tool_name,
            &tool.input,
            tool.tool_use_id.clone(),
            Ended::Refused,
        );
        if let Some(agent_id) = tool.details.get("agent_id").and_then(Value::as_str) {
            let used = json!({ "tool_name": tool.tool_name, "tool_input": tool.input });
            self.on_helper_used_tool(thread_id, agent_id, &used, refused)
                .await;
            return;
        }
        let reason = wire::step_reason(&tool.input);
        if let Some(item) = refused {
            let _ = self
                .write(thread_id, move |write| {
                    write
                        .append(ThreadEventBody::ItemCompleted {
                            turn_id,
                            item,
                            reason,
                        })
                        .map(drop)
                })
                .await;
        }
    }

    async fn receive_plan(
        &mut self,
        thread_id: &ThreadId,
        control: IncomingControl,
        tool: &CanUseTool,
        turn_id: TurnId,
    ) {
        let Some(item) = proposed_plan(&tool.tool_use_id, &tool.input) else {
            let _ = control.answer(json!({ "behavior": "deny", "message": REFUSED }));
            return;
        };
        let recorded = self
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
        let message = match recorded {
            Ok(()) => PLAN_RECEIVED,
            Err(_) => "Kratos could not save the plan",
        };
        let _ = control.answer(json!({ "behavior": "deny", "message": message }));
    }
}

pub(super) fn asked_item(control: &IncomingControl) -> Option<String> {
    match &control.request {
        ControlRequest::CanUseTool(tool) => Some(tool.tool_use_id.clone()),
        _ => None,
    }
}

pub(super) fn shown(control: &IncomingControl, folder: &str) -> ApprovalRequest {
    let ControlRequest::CanUseTool(tool) = &control.request else {
        return ApprovalRequest::Permissions {
            reason: Some("Claude tool permission".to_owned()),
            access: ExtraAccess::default(),
        };
    };
    shell::approval(tool, folder)
        .or_else(|| edits::approval(tool, folder))
        .unwrap_or_else(|| {
            let reason = match edit_path(&tool.tool_name, &tool.input) {
                Some(path) => format!(
                    "{} {}\n{}",
                    tool.tool_name,
                    json!(path),
                    approval_text(&tool.input.to_string())
                ),
                None => approval_text(&format!("{} {}", tool.tool_name, tool.input)),
            };
            ApprovalRequest::Permissions {
                reason: Some(reason),
                access: ExtraAccess::default(),
            }
        })
}

const APPROVAL_TEXT_BYTES: usize = 16 * 1024;

fn approval_text(text: &str) -> String {
    let capped = CappedText::new(text, APPROVAL_TEXT_BYTES);
    if capped.omitted_bytes == 0 {
        return capped.text;
    }
    format!(
        "{}... ({} more bytes not shown)",
        capped.text, capped.omitted_bytes
    )
}

fn file_action(tool: &CanUseTool, folder: &str, protected: &ProtectedFolders) -> Action {
    let Some(path) = edit_path(&tool.tool_name, &tool.input) else {
        return Action::Invalid;
    };
    let Some(target) = paths::expand(path, Path::new(folder), protected.home()) else {
        return Action::Invalid;
    };
    match writes::destination(&target, Path::new(folder), protected) {
        Ok(destination) => Action::File(destination),
        Err(_) => Action::Invalid,
    }
}
