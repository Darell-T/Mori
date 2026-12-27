use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CompactStart {
    Asked,
    Automatic,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "size",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CompactedSize {
    #[default]
    Unreported,
    Before {
        before_tokens: i64,
    },
    BeforeAndAfter {
        before_tokens: i64,
        after_tokens: i64,
    },
}

impl CompactedSize {
    pub fn of(before: Option<i64>, after: Option<i64>) -> CompactedSize {
        match (before, after) {
            (Some(before_tokens), Some(after_tokens)) if after_tokens < before_tokens => {
                CompactedSize::BeforeAndAfter {
                    before_tokens,
                    after_tokens,
                }
            }
            (Some(before_tokens), _) => CompactedSize::Before { before_tokens },
            (None, _) => CompactedSize::Unreported,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Compaction {
    pub started: CompactStart,
    #[serde(flatten)]
    pub size: CompactedSize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextItem {
    pub name: String,
    pub tokens: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextPart {
    pub name: String,
    pub tokens: i64,
    pub items: Vec<ContextItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ContextReport {
    NotReported,
    Reported {
        used_tokens: i64,
        window_tokens: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compacts_at_tokens: Option<i64>,
        parts: Vec<ContextPart>,
    },
}
