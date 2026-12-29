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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelperModels {
    pub reader: HelperModel,
    pub builder: HelperModel,
    #[serde(default)]
    pub reviewer: HelperModel,
    #[serde(default)]
    pub advisor: HelperModel,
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
