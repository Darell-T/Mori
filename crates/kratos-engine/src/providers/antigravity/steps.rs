use std::collections::HashMap;

use kratos_acp_client::{ToolCall, ToolKind, ToolStatus};
use kratos_protocol::{
    AgentItem, CappedText, CommandPurpose, FileChange, FileChangeKind, ItemStatus,
};
use serde_json::Value;

use crate::providers::changes::{DIFF_BYTES, kept_output, tests_in};
use crate::providers::hunks::{hunk, whole_file_hunk};

const OUTPUT_HEADING: &str = "Command output:\n";
const KRATOS_SERVER: &str = "kratos";
const MCP_TOOL: &str = "call_mcp_tool";

#[derive(Default)]
pub(super) struct Steps {
    running: HashMap<String, ToolCall>,
}

pub(super) struct Step {
    pub item: AgentItem,
    pub reason: Option<String>,
}

impl Step {
    pub(super) fn without_reason(item: AgentItem) -> Self {
        Self { item, reason: None }
    }

    fn of(call: &ToolCall, status: ItemStatus) -> Self {
        Self {
            item: item(call, status),
            reason: input(call, "toolSummary").map(str::to_owned),
        }
    }
}

pub(super) enum StepChange {
    Started(Step),
    Ended(Step),
    Unchanged,
}

impl Steps {
    pub(super) fn any_running(&self) -> bool {
        !self.running.is_empty()
    }

    pub(super) fn apply(&mut self, update: ToolCall) -> StepChange {
        let id = update.tool_call_id.clone();
        let known = self.running.remove(&id);
        let is_new = known.is_none();
        let call = match known {
            Some(known) => merge(known, update),
            None => update,
        };
        match call.status {
            Some(ToolStatus::Completed) => {
                StepChange::Ended(Step::of(&call, ItemStatus::Completed))
            }
            Some(ToolStatus::Failed) => StepChange::Ended(Step::of(&call, ItemStatus::Failed)),
            _ => {
                let started = is_new.then(|| Step::of(&call, ItemStatus::InProgress));
                self.running.insert(id, call);
                started.map_or(StepChange::Unchanged, StepChange::Started)
            }
        }
    }

    pub(super) fn completed_with(&self, asked: ToolCall) -> ToolCall {
        match self.running.get(&asked.tool_call_id) {
            Some(known) => merge(known.clone(), asked),
            None => asked,
        }
    }

    pub(super) fn end_all(&mut self) -> Vec<Step> {
        let mut left: Vec<ToolCall> = self.running.drain().map(|(_, call)| call).collect();
        left.sort_by(|a, b| a.tool_call_id.cmp(&b.tool_call_id));
        left.iter()
            .map(|call| Step::of(call, ItemStatus::Failed))
            .collect()
    }
}

fn merge(known: ToolCall, update: ToolCall) -> ToolCall {
    ToolCall {
        tool_call_id: known.tool_call_id,
        name: update.name.or(known.name),
        title: update.title.or(known.title),
        kind: update.kind.or(known.kind),
        status: update.status.or(known.status),
        content: update.content.or(known.content),
        raw_input: update.raw_input.or(known.raw_input),
        raw_output: update.raw_output.or(known.raw_output),
    }
}

fn item(call: &ToolCall, status: ItemStatus) -> AgentItem {
    let id = call.tool_call_id.clone();
    if call.kind == Some(ToolKind::Execute) {
        return AgentItem::Command {
            id,
            command: command_line(call),
            purpose: CommandPurpose::Run,
            cwd: working_folder(call),
            status,
            exit_code: exit_code(call),
            output: kept_output(output(call)),
            tests: tests_in(&command_line(call), output(call)),
        };
    }
    let changes = file_changes(call);
    if changes.is_empty() {
        return AgentItem::Other {
            id,
            provider_type: format!("tool_use:{}", tool_label(call)),
            target: target(call),
        };
    }
    AgentItem::FileChanges {
        id,
        status,
        changes,
    }
}

fn target(call: &ToolCall) -> Option<String> {
    match (call.kind, input(call, "Path")) {
        (Some(ToolKind::Read), Some(path)) => Some(without_url_slash(path).to_owned()),
        _ => call.title.clone(),
    }
}

fn without_url_slash(path: &str) -> &str {
    match path.as_bytes() {
        [b'/', drive, b':', ..] if drive.is_ascii_alphabetic() => &path[1..],
        _ => path,
    }
}

fn tool_label(call: &ToolCall) -> &str {
    match call.kind {
        Some(ToolKind::Read) => "Read",
        Some(ToolKind::Search) => "Grep",
        Some(ToolKind::Fetch) => "WebFetch",
        _ => call.name.as_deref().unwrap_or("unknown"),
    }
}

fn input<'a>(call: &'a ToolCall, name: &str) -> Option<&'a str> {
    call.raw_input.as_ref()?.get(name)?.as_str()
}

pub(super) fn command_line(call: &ToolCall) -> String {
    input(call, "CommandLine")
        .or_else(|| input(call, "command"))
        .or(call.title.as_deref())
        .unwrap_or_default()
        .to_owned()
}

pub(super) fn working_folder(call: &ToolCall) -> Option<String> {
    input(call, "Cwd")
        .or_else(|| input(call, "cwd"))
        .map(str::to_owned)
}

pub(super) fn is_kratos_tool(call: &ToolCall) -> bool {
    call.name.as_deref() == Some(MCP_TOOL)
        && input(call, "ServerName") == Some(KRATOS_SERVER)
        && input(call, "ToolName").is_some_and(crate::mcp::is_kratos_tool)
}

fn exit_code(call: &ToolCall) -> Option<i32> {
    let code = call.raw_output.as_ref()?.get("exit_code")?.as_i64()?;
    i32::try_from(code).ok().filter(|code| *code >= 0)
}

fn output(call: &ToolCall) -> &str {
    let reported = call
        .raw_output
        .as_ref()
        .and_then(|output| output.get("output")?.as_str())
        .unwrap_or_default();
    reported
        .split_once(OUTPUT_HEADING)
        .map_or(reported, |(_, printed)| printed)
}

pub(super) fn file_changes(call: &ToolCall) -> Vec<FileChange> {
    let deletes = call.kind == Some(ToolKind::Delete);
    call.content
        .iter()
        .flatten()
        .filter_map(|part| file_change(part, deletes))
        .collect()
}

fn file_change(part: &Value, deletes: bool) -> Option<FileChange> {
    if part["type"] != "diff" {
        return None;
    }
    let path = without_url_slash(part["path"].as_str()?).to_owned();
    let new = part["newText"].as_str().unwrap_or_default();
    let (kind, text) = match part["oldText"].as_str() {
        Some(old) if deletes => (FileChangeKind::Delete, hunk(1, old, "")),
        None => (FileChangeKind::Add, new.to_owned()),
        Some(old) => (
            FileChangeKind::Update { move_path: None },
            whole_file_hunk(old, new),
        ),
    };
    Some(FileChange {
        path,
        kind,
        diff: CappedText::new(&text, DIFF_BYTES),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn call(value: Value) -> ToolCall {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_command_ends_with_its_own_output_and_exit_code() {
        let mut steps = Steps::default();
        let started = steps.apply(call(json!({
            "toolCallId": "c1", "name": "run_command", "kind": "execute", "status": "in_progress",
            "title": "ls", "rawInput": { "CommandLine": "ls /none", "Cwd": "C:/project", "toolSummary": "List the folder" },
        })));
        assert!(matches!(
            started,
            StepChange::Started(Step {
                item: AgentItem::Command {
                    status: ItemStatus::InProgress,
                    ..
                },
                ..
            })
        ));

        let ended = steps.apply(call(json!({
            "toolCallId": "c1", "status": "completed",
            "rawOutput": {
                "output": "Duration: 2s\nCommand exited with code 1.\n\nCommand output:\nno such file\n",
                "exit_code": 1,
            },
        })));
        let StepChange::Ended(Step {
            item:
                AgentItem::Command {
                    command,
                    cwd,
                    exit_code,
                    output,
                    ..
                },
            reason,
        }) = ended
        else {
            panic!("the command ended");
        };
        assert_eq!(command, "ls /none");
        assert_eq!(reason.as_deref(), Some("List the folder"));
        assert_eq!(cwd.as_deref(), Some("C:/project"));
        assert_eq!(exit_code, Some(1));
        assert_eq!(output.text, "no such file\n");
    }

    #[test]
    fn an_edit_names_its_file_and_a_step_left_running_ends_as_failed() {
        let mut steps = Steps::default();
        let edit = json!({
            "toolCallId": "e1", "kind": "edit", "status": "completed",
            "content": [{ "type": "diff", "path": "a.rs", "oldText": "one\n", "newText": "two\n" }],
        });
        let StepChange::Ended(Step {
            item: AgentItem::FileChanges { changes, .. },
            ..
        }) = steps.apply(call(edit))
        else {
            panic!("the edit ended");
        };
        assert_eq!(changes[0].path, "a.rs");
        assert!(changes[0].diff.text.contains("-one\n+two\n"));

        steps.apply(call(json!({
            "toolCallId": "c2", "kind": "execute", "status": "in_progress", "title": "sleep",
        })));
        assert!(matches!(
            steps.end_all().as_slice(),
            [Step {
                item: AgentItem::Command {
                    status: ItemStatus::Failed,
                    ..
                },
                ..
            }]
        ));
    }

    #[test]
    fn a_windows_file_loses_the_slash_agy_puts_before_its_drive() {
        let edit = call(json!({
            "toolCallId": "e", "kind": "edit",
            "content": [{ "type": "diff", "path": "/C:/project/a.rs", "newText": "one" }],
        }));
        assert_eq!(file_changes(&edit)[0].path, "C:/project/a.rs");
        assert_eq!(without_url_slash("/home/me/a.rs"), "/home/me/a.rs");
    }

    #[test]
    fn a_read_is_named_by_its_file_and_a_search_by_its_title() {
        let named = |kind: &str| {
            target(&call(json!({
                "toolCallId": "r", "kind": kind, "title": "File /C:/project/a.rs",
                "rawInput": { "Path": "C:\\project\\a.rs" },
            })))
        };
        assert_eq!(named("read").as_deref(), Some("C:\\project\\a.rs"));
        assert_eq!(named("search").as_deref(), Some("File /C:/project/a.rs"));
    }

    #[test]
    fn only_a_known_tool_of_the_kratos_server_counts_as_a_kratos_tool() {
        let tool = |server: &str, name: &str| {
            call(json!({
                "toolCallId": "m", "name": "call_mcp_tool",
                "rawInput": { "ServerName": server, "ToolName": name },
            }))
        };
        assert!(is_kratos_tool(&tool("kratos", "whoami")));
        assert!(!is_kratos_tool(&tool("other", "whoami")));
        assert!(!is_kratos_tool(&tool("kratos", "delete_everything")));
    }
}
