use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CompactTrigger {
    Manual,
    Auto,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub struct CompactBoundary {
    pub trigger: CompactTrigger,
    pub pre_tokens: i64,
    pub post_tokens: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompactProgress {
    Began,
    Compacted(CompactBoundary),
    Failed { error: String },
}

const NO_REASON: &str = "Claude gave no reason";

impl CompactProgress {
    pub(crate) fn of(raw: &Value) -> Option<CompactProgress> {
        match raw["subtype"].as_str()? {
            "compact_boundary" => serde_json::from_value(raw["compact_metadata"].clone())
                .ok()
                .map(CompactProgress::Compacted),
            "status" if raw["compact_result"] == "failed" => Some(CompactProgress::Failed {
                error: raw["compact_error"]
                    .as_str()
                    .filter(|error| !error.trim().is_empty())
                    .unwrap_or(NO_REASON)
                    .to_owned(),
            }),
            "status" if raw["status"] == "compacting" => Some(CompactProgress::Began),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ContextRead {
    pub total_tokens: f64,
    pub max_tokens: f64,
    pub auto_compact_threshold: Option<f64>,
    pub is_auto_compact_enabled: bool,
    pub categories: Vec<ContextCategory>,
    pub memory_files: Vec<MemoryFile>,
    pub mcp_tools: Vec<ContextTool>,
    pub system_tools: Vec<ContextTool>,
    pub system_prompt_sections: Vec<ContextTool>,
    pub agents: Vec<ContextAgent>,
    pub skills: ContextSkills,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct ContextCategory {
    pub id: String,
    pub name: String,
    pub tokens: f64,
    pub kind: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct MemoryFile {
    pub path: String,
    pub tokens: f64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct ContextTool {
    pub name: String,
    pub tokens: f64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ContextAgent {
    pub agent_type: String,
    pub tokens: f64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ContextSkills {
    pub skill_frontmatter: Vec<ContextTool>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_boundary_keeps_the_size_after_only_when_claude_sends_it() {
        let boundary = |metadata: Value| {
            CompactProgress::of(&json!({ "type": "system", "subtype": "compact_boundary",
                                         "compact_metadata": metadata }))
        };
        assert_eq!(
            boundary(json!({ "trigger": "auto", "pre_tokens": 212_000 })),
            Some(CompactProgress::Compacted(CompactBoundary {
                trigger: CompactTrigger::Auto,
                pre_tokens: 212_000,
                post_tokens: None,
            }))
        );
        assert_eq!(
            boundary(json!({ "trigger": "manual", "pre_tokens": 212_000, "post_tokens": 54_000 })),
            Some(CompactProgress::Compacted(CompactBoundary {
                trigger: CompactTrigger::Manual,
                pre_tokens: 212_000,
                post_tokens: Some(54_000),
            }))
        );
        assert_eq!(boundary(json!({ "trigger": "auto" })), None);
    }

    #[test]
    fn a_status_says_when_compacting_began_and_why_it_failed() {
        let status = |mut fields: Value| {
            fields["subtype"] = json!("status");
            CompactProgress::of(&fields)
        };
        assert_eq!(
            status(json!({ "status": "compacting" })),
            Some(CompactProgress::Began)
        );
        assert_eq!(
            status(json!({ "status": null, "compact_result": "success" })),
            None
        );
        assert_eq!(
            status(json!({ "status": null, "compact_result": "failed",
                           "compact_error": "The summary was empty" })),
            Some(CompactProgress::Failed {
                error: "The summary was empty".to_owned()
            })
        );
        assert_eq!(
            status(json!({ "status": null, "compact_result": "failed" })),
            Some(CompactProgress::Failed {
                error: NO_REASON.to_owned()
            })
        );
    }
}
