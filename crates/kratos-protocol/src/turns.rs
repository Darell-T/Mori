use serde::{Deserialize, Serialize};

use crate::TestReport;

string_id! {
    #[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
    TurnId
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "outcome",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum TurnOutcome {
    Completed,
    Interrupted,
    Failed { error: String },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditActivity {
    #[default]
    None,
    EditedOnly,
    RanCommand,
    EditedAfterCommand,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "TurnChangesWire", into = "TurnChangesWire")]
pub struct TurnChanges {
    pub files: Vec<String>,
    pub activity: EditActivity,
}

impl TurnChanges {
    pub fn ran_command(&self) -> bool {
        matches!(
            self.activity,
            EditActivity::RanCommand | EditActivity::EditedAfterCommand
        )
    }

    pub fn edited_since_command(&self) -> bool {
        matches!(
            self.activity,
            EditActivity::EditedOnly | EditActivity::EditedAfterCommand
        )
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "wire JSON format keeps separate editedSinceCommand and ranCommand flags"
)]
struct TurnChangesWire {
    files: Vec<String>,
    edited_since_command: bool,
    ran_command: bool,
}

impl From<TurnChangesWire> for TurnChanges {
    fn from(wire: TurnChangesWire) -> TurnChanges {
        let activity = match (wire.ran_command, wire.edited_since_command) {
            (false, false) => EditActivity::None,
            (false, true) => EditActivity::EditedOnly,
            (true, false) => EditActivity::RanCommand,
            (true, true) => EditActivity::EditedAfterCommand,
        };
        TurnChanges {
            files: wire.files,
            activity,
        }
    }
}

impl From<TurnChanges> for TurnChangesWire {
    fn from(changes: TurnChanges) -> TurnChangesWire {
        TurnChangesWire {
            edited_since_command: changes.edited_since_command(),
            ran_command: changes.ran_command(),
            files: changes.files,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CappedText {
    pub text: String,
    pub omitted_bytes: u64,
}

impl CappedText {
    pub fn new(text: &str, max_bytes: usize) -> CappedText {
        let mut end = text.len().min(max_bytes);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        CappedText {
            text: text[..end].to_owned(),
            omitted_bytes: (text.len() - end) as u64,
        }
    }

    pub fn keeping_both_ends(text: &str, max_bytes: usize) -> CappedText {
        if text.len() <= max_bytes {
            return CappedText::new(text, max_bytes);
        }
        let start = CappedText::new(text, max_bytes / 4).text;
        let mut tail_at = text.len() - (max_bytes - max_bytes / 4);
        while !text.is_char_boundary(tail_at) {
            tail_at += 1;
        }
        let omitted = tail_at - start.len();
        CappedText {
            text: format!("{start}\n[{omitted} bytes left out]\n{}", &text[tail_at..]),
            omitted_bytes: omitted as u64,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ItemStatus {
    InProgress,
    Completed,
    Failed,
    Declined,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum FileChangeKind {
    Add,
    Delete,
    Update { move_path: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChange {
    pub path: String,
    #[serde(flatten)]
    pub kind: FileChangeKind,
    pub diff: CappedText,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AgentItem {
    Message {
        id: String,
        text: String,
    },
    Plan {
        id: String,
        text: String,
    },
    Report {
        id: String,
        report: serde_json::Value,
    },
    Command {
        id: String,
        command: String,
        #[serde(default, skip_serializing_if = "CommandPurpose::is_run")]
        purpose: CommandPurpose,
        cwd: Option<String>,
        status: ItemStatus,
        exit_code: Option<i32>,
        output: CappedText,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tests: Option<TestReport>,
    },
    FileChanges {
        id: String,
        status: ItemStatus,
        changes: Vec<FileChange>,
    },
    Other {
        id: String,
        provider_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CommandPurpose {
    #[default]
    Run,
    Read {
        path: String,
    },
    Search {
        query: String,
    },
}

impl CommandPurpose {
    pub fn is_run(&self) -> bool {
        *self == Self::Run
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsage {
    pub input_tokens: i64,
    pub cached_input_tokens: i64,
    pub output_tokens: i64,
    pub reasoning_output_tokens: i64,
    pub total_tokens: i64,
    pub context_window: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CommandResult {
    Exited {
        exit_code: i32,
        stdout: String,
        stderr: String,
    },
    TimedOut {
        output: String,
    },
    Refused {
        error: String,
    },
}
