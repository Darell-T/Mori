use serde::{Deserialize, Serialize};

use crate::RequiredText;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolRule {
    Allow,
    Ask,
    Block,
}

impl ToolRule {
    pub const ALL: [ToolRule; 3] = [ToolRule::Allow, ToolRule::Ask, ToolRule::Block];

    pub fn as_str(self) -> &'static str {
        match self {
            ToolRule::Allow => "allow",
            ToolRule::Ask => "ask",
            ToolRule::Block => "block",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKind {
    Commands,
    Edits,
    Reads,
    Web,
}

impl ToolKind {
    pub const ALL: [ToolKind; 4] = [
        ToolKind::Commands,
        ToolKind::Edits,
        ToolKind::Reads,
        ToolKind::Web,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ToolKind::Commands => "commands",
            ToolKind::Edits => "edits",
            ToolKind::Reads => "reads",
            ToolKind::Web => "web",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedToolRule {
    pub tool: String,
    pub rule: ToolRule,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetToolRule {
    pub tool: RequiredText,
    pub rule: Option<ToolRule>,
}
