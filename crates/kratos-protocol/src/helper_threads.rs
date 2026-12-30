use serde::{Deserialize, Serialize};

use crate::{Effort, Provider, RequiredText, ThreadId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HelperKind {
    Reader,
    Builder,
    Reviewer,
    Advisor,
}

pub fn after_note(text: &str) -> &str {
    match text.split_once("]\n\n") {
        Some((note, words)) if note.starts_with('[') => words,
        _ => text,
    }
}

impl HelperKind {
    pub const ALL: [HelperKind; 4] = [
        HelperKind::Reader,
        HelperKind::Builder,
        HelperKind::Reviewer,
        HelperKind::Advisor,
    ];
    pub const STARTED_BY_AGENTS: [HelperKind; 2] = [HelperKind::Reader, HelperKind::Builder];

    pub fn only_reads(self) -> bool {
        match self {
            HelperKind::Reader | HelperKind::Reviewer | HelperKind::Advisor => true,
            HelperKind::Builder => false,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            HelperKind::Reader => "reader",
            HelperKind::Builder => "builder",
            HelperKind::Reviewer => "reviewer",
            HelperKind::Advisor => "advisor",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChosenModel {
    pub provider: Provider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<RequiredText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "use", rename_all = "camelCase")]
pub enum HelperModel {
    #[default]
    SameAsChat,
    Chosen(ChosenModel),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CodeWriter {
    #[default]
    LeadDecides,
    Builders,
}

impl CodeWriter {
    pub const ALL: [CodeWriter; 2] = [CodeWriter::LeadDecides, CodeWriter::Builders];

    pub fn as_str(self) -> &'static str {
        match self {
            CodeWriter::LeadDecides => "leadDecides",
            CodeWriter::Builders => "builders",
        }
    }

    pub fn lead_line(self) -> &'static str {
        match self {
            CodeWriter::LeadDecides => {
                "Lead decides. Outside plan mode, handle small or coupled edits yourself and give substantial independent changes to Mori builders."
            }
            CodeWriter::Builders => {
                "Builders. Outside plan mode, automatically delegate coding work over ~30 lines to configured Mori builders, one per independent scope. Keep small edits and ordinary chat direct."
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetCodeWriter {
    pub code_writer: CodeWriter,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelperModels {
    pub reader: HelperModel,
    pub builder: HelperModel,
    #[serde(default)]
    pub reviewer: HelperModel,
    #[serde(default)]
    pub advisor: HelperModel,
    #[serde(default)]
    pub code_writer: CodeWriter,
}

impl HelperModels {
    pub fn of(&self, kind: HelperKind) -> &HelperModel {
        match kind {
            HelperKind::Reader => &self.reader,
            HelperKind::Builder => &self.builder,
            HelperKind::Reviewer => &self.reviewer,
            HelperKind::Advisor => &self.advisor,
        }
    }

    pub fn of_mut(&mut self, kind: HelperKind) -> &mut HelperModel {
        match kind {
            HelperKind::Reader => &mut self.reader,
            HelperKind::Builder => &mut self.builder,
            HelperKind::Reviewer => &mut self.reviewer,
            HelperKind::Advisor => &mut self.advisor,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetHelperModel {
    pub kind: HelperKind,
    pub model: HelperModel,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartHelper {
    pub kind: HelperKind,
    pub name: RequiredText,
    pub task: RequiredText,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<RequiredText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelperOf {
    pub parent: ThreadId,
    pub kind: HelperKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfferedModel {
    pub id: String,
    pub name: String,
    pub efforts: Vec<Effort>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum ProviderModels {
    Listed { models: Vec<OfferedModel> },
    Unavailable { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderOffer {
    pub provider: Provider,
    #[serde(flatten)]
    pub models: ProviderModels,
}

#[test]
fn older_helper_models_default_to_lead_decides_and_writers_use_camel_case() {
    let mut old = serde_json::to_value(HelperModels::default()).expect("helper models");
    old.as_object_mut().expect("object").remove("codeWriter");
    let models: HelperModels = serde_json::from_value(old).expect("older settings");
    assert_eq!(models.code_writer, CodeWriter::LeadDecides);
    for code_writer in CodeWriter::ALL {
        let request = SetCodeWriter { code_writer };
        let json = serde_json::json!({"codeWriter": code_writer.as_str()});
        assert_eq!(serde_json::to_value(request).expect("writer"), json);
        assert_eq!(
            serde_json::from_value::<SetCodeWriter>(json).expect("writer"),
            request
        );
    }
}
