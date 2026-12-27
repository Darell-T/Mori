use kratos_claude_client::{HookCallback, HookMatcher, IncomingControl, Initialize};
use kratos_protocol::{
    AgentItem, CommandPurpose, ItemStatus, LiveUpdate, ReportFormat, ThreadEventBody, ThreadId,
    TurnId,
};
use std::path::{Component, Path};

use serde_json::{Value, json};

use super::actor::Actor;
use super::permissions::edit_path;
use super::shell::{Shell, command_text};
use super::{edits, wire};
use crate::providers::changes::{kept_output, tests_in};
use crate::providers::paths::resolve_destination;

const PRE: &str = "kratos-pre";
const POST: &str = "kratos-post";
const FAILED: &str = "kratos-failed";
const HELPER_STOPPED: &str = "kratos-helper-stopped";
const COMPACTED: &str = "kratos-compacted";

pub(super) fn initialize(report_format: Option<ReportFormat>) -> Initialize {
    Initialize {
        json_schema: report_format.map(|format| Value::Object(format.schema().clone())),
        hooks: [
            ("PreToolUse", PRE),
            ("PostToolUse", POST),
            ("PostToolUseFailure", FAILED),
            ("PostCompact", COMPACTED),
            ("SubagentStop", HELPER_STOPPED),
        ]
        .map(|(event, id)| {
            (
                event.to_owned(),
                vec![HookMatcher {
                    hook_callback_ids: vec![id.into()],
                    ..HookMatcher::default()
                }],
            )
        })
        .into(),
        ..Initialize::default()
    }
}

fn pre_tool(hook: &HookCallback, home: Option<&Path>) -> Value {
    if home.is_some_and(|home| edits_in_plan_directory(hook, home)) {
        return json!({ "continue": true });
    }
    json!({
        "continue": true,
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "ask",
            "permissionDecisionReason": "Kratos decides this tool",
        },
    })
}

fn edits_in_plan_directory(hook: &HookCallback, home: &Path) -> bool {
    let Some(path) = direct_plan_edit_path(hook) else {
        return false;
    };
    let Ok(resolved_home) = resolve_destination(home) else {
        return false;
    };
    let expected_plans = resolved_home.join(".claude").join("plans");
    resolve_destination(&expected_plans).is_ok_and(|plans| plans == expected_plans)
        && resolve_destination(path)
            .is_ok_and(|resolved| resolved.parent() == Some(expected_plans.as_path()))
        && !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

fn direct_plan_edit_path(hook: &HookCallback) -> Option<&Path> {
    let name = hook.input["tool_name"].as_str()?;
    let path = Path::new(edit_path(name, &hook.input["tool_input"])?);
    let direct = path.is_absolute()
        && !path
            .components()
            .any(|part| matches!(part, Component::ParentDir));
    direct.then_some(path)
}

fn item(hook: &HookCallback) -> Option<AgentItem> {
    let ended = if hook.callback_id == FAILED {
        Ended::Failed {
            error: hook.input["error"].as_str().unwrap_or_default(),
        }
    } else {
        Ended::Finished {
            response: &hook.input["tool_response"],
        }
    };
    tool_item(
        hook.input["tool_name"].as_str()?,
        &hook.input["tool_input"],
        hook.tool_use_id.clone().unwrap_or_default(),
        ended,
    )
}

#[derive(Clone, Copy)]
pub(super) enum Ended<'a> {
    Refused,
    Failed { error: &'a str },
    Finished { response: &'a Value },
}

impl Ended<'_> {
    fn status(self) -> ItemStatus {
        match self {
            Self::Refused => ItemStatus::Declined,
            Self::Failed { .. } => ItemStatus::Failed,
            Self::Finished { .. } => ItemStatus::Completed,
        }
    }

    fn exit_code(self) -> Option<i32> {
        match self {
            Self::Refused => None,
            Self::Failed { error } => failed_exit(error)?.0.parse().ok(),
            Self::Finished { response } => {
                let is_over =
                    response["interrupted"] == false && response.get("backgroundTaskId").is_none();
                is_over.then_some(0)
            }
        }
    }

    fn has_whole_output(self) -> bool {
        match self {
            Self::Refused | Self::Failed { .. } => true,
            Self::Finished { response } => response.get("persistedOutputPath").is_none(),
        }
    }

    fn output(self) -> String {
        match self {
            Self::Refused => String::new(),
            Self::Failed { error } => failed_exit(error)
                .map_or(error, |(_, said)| said)
                .to_owned(),
            Self::Finished { response } if response["isImage"] == true => String::new(),
            Self::Finished { response } => ["stdout", "stderr"]
                .iter()
                .filter_map(|stream| response[*stream].as_str())
                .filter(|said| !said.is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }
}

fn failed_exit(error: &str) -> Option<(&str, &str)> {
    let rest = error.strip_prefix("Exit code ")?;
    Some(rest.split_once(char::is_whitespace).unwrap_or((rest, "")))
}

pub(super) fn tool_item(
    name: &str,
    input: &Value,
    id: String,
    ended: Ended<'_>,
) -> Option<AgentItem> {
    let status = ended.status();
    if Shell::of(name).is_some() {
        let command = command_text(input)?;
        let output = ended.output();
        return Some(AgentItem::Command {
            id,
            command: command.into(),
            purpose: CommandPurpose::Run,
            cwd: None,
            status,
            exit_code: ended.exit_code(),
            output: kept_output(&output),
            tests: if ended.has_whole_output() {
                tests_in(command, &output)
            } else {
                None
            },
        });
    }
    match name {
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => {
            let path = edit_path(name, input)?;
            let change = match ended {
                Ended::Finished { response } => edits::made(path, response),
                Ended::Refused | Ended::Failed { .. } => edits::unseen(path),
            };
            Some(AgentItem::FileChanges {
                id,
                status,
                changes: vec![change],
            })
        }
        _ => None,
    }
}

impl Actor {
    fn running_turn_id(&self, thread_id: &ThreadId) -> Option<TurnId> {
        self.threads.get(thread_id)?.running_id().cloned()
    }

    fn publish_todos(&mut self, thread_id: &ThreadId, hook: &HookCallback) {
        if hook.callback_id != POST {
            return;
        }
        let todos = self
            .threads
            .get_mut(thread_id)
            .and_then(super::threads::ThreadState::open_mut)
            .zip(hook.input["tool_name"].as_str())
            .and_then(|(open, tool_name)| {
                let (input, response) = (&hook.input["tool_input"], &hook.input["tool_response"]);
                open.todos.learn(tool_name, input, response)
            });
        if let Some((turn_id, todos)) = self.running_turn_id(thread_id).zip(todos) {
            self.hub
                .publish(thread_id, LiveUpdate::Todos { turn_id, todos });
        }
    }

    fn keep_compact_summary(&mut self, thread_id: &ThreadId, hook: &HookCallback) {
        let open = self
            .threads
            .get_mut(thread_id)
            .and_then(super::threads::ThreadState::open_mut);
        if let (Some(open), Some(summary)) = (open, hook.input["compact_summary"].as_str()) {
            open.work.compacting.keep_summary(summary);
        }
    }

    fn publish_thinking(&self, thread_id: &ThreadId) {
        if let Some(turn_id) = self.running_turn_id(thread_id) {
            let heading = None;
            self.hub
                .publish(thread_id, LiveUpdate::Thinking { turn_id, heading });
        }
    }

    pub(super) async fn on_hook(
        &mut self,
        thread_id: &ThreadId,
        control: IncomingControl,
        hook: HookCallback,
    ) {
        let expected = match hook.callback_id.as_str() {
            PRE => "PreToolUse",
            POST => "PostToolUse",
            FAILED => "PostToolUseFailure",
            COMPACTED => "PostCompact",
            HELPER_STOPPED => "SubagentStop",
            _ => {
                let _ = control
                    .answer(json!({ "continue": false, "stopReason": "Unknown Kratos hook" }));
                return;
            }
        };
        if hook.input["hook_event_name"] != expected {
            let _ = control
                .answer(json!({ "continue": false, "stopReason": "Unreadable Kratos hook" }));
            return;
        }
        if hook.callback_id == PRE {
            let home = self
                .threads
                .get(thread_id)
                .filter(|thread| thread.turn_settings().plan_mode)
                .and(self.settings.protected.home());
            let _ = control.answer(pre_tool(&hook, home));
            return;
        }
        let _ = control.answer(json!({ "continue": true }));
        match hook.callback_id.as_str() {
            COMPACTED => self.keep_compact_summary(thread_id, &hook),
            HELPER_STOPPED => self.on_helper_stopped_talking(thread_id, &hook).await,
            _ => self.on_tool_ended(thread_id, &hook).await,
        }
    }

    async fn on_tool_ended(&mut self, thread_id: &ThreadId, hook: &HookCallback) {
        let item = item(hook);
        if let Some(agent_id) = hook.input["agent_id"].as_str() {
            self.on_helper_used_tool(thread_id, agent_id, &hook.input, item)
                .await;
            return;
        }
        self.on_launching_call_ended(thread_id, hook).await;
        let finished = self
            .threads
            .get_mut(thread_id)
            .and_then(super::threads::ThreadState::running_turn_mut)
            .zip(item)
            .map(|(turn, item)| {
                turn.changes.record(&item);
                (turn.id().clone(), item)
            });
        self.publish_thinking(thread_id);
        self.publish_todos(thread_id, hook);
        let reason = wire::step_reason(&hook.input["tool_input"]);
        if let Some((turn_id, item)) = finished {
            let _ = self
                .write(thread_id, move |write| {
                    write.append(ThreadEventBody::ItemCompleted {
                        turn_id,
                        item,
                        reason,
                    })?;
                    Ok(())
                })
                .await;
        }
    }
}
