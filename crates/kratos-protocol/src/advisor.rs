use serde::{Deserialize, Serialize};

use crate::{Provider, RequiredText, Timestamp};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AdvisorLooks {
    #[default]
    AfterEveryStep,
    WhenTaskEnds,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AdvisorWatches {
    #[default]
    Chat,
    Builders,
    ChatAndBuilders,
}

impl AdvisorWatches {
    pub fn includes_chat(self) -> bool {
        self != AdvisorWatches::Builders
    }

    pub fn includes_builders(self) -> bool {
        self != AdvisorWatches::Chat
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdvisorSettings {
    pub is_on: bool,
    pub looks: AdvisorLooks,
    pub watches: AdvisorWatches,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AdviceWeight {
    Note,
    Concern,
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum AdvisorStatus {
    Watching {
        provider: Provider,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<RequiredText>,
    },
    CannotWatch {
        provider: Provider,
        why: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<Timestamp>,
    },
    Away,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetChatAdvisor {
    pub is_on: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatAdvisor {
    pub is_on: bool,
    pub status: AdvisorStatus,
}
