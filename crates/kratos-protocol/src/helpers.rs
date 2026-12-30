use serde::{Deserialize, Serialize};

use crate::{QuestionId, RequiredText, Seq, ThreadId};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ClaimHelperDelivery {
    RunEnd { settled_seq: Seq },
    Question { question_id: QuestionId },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelperDeliveryClaim {
    pub helper: ThreadId,
    #[serde(flatten)]
    pub delivery: ClaimHelperDelivery,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClaimHelperDeliveries {
    pub claims: Vec<HelperDeliveryClaim>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeliveryOutcome {
    Claimed,
    AlreadyClaimedByWait,
    AlreadyDeliveredByFollow,
    NoSuchRun,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimHelperDeliveriesReply {
    pub outcomes: Vec<DeliveryOutcome>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum HelperRunState {
    #[default]
    None,
    Working {
        run_id: HelperRunId,
        started_after: Seq,
    },
    Ended {
        run_id: HelperRunId,
        started_after: Seq,
    },
}

impl HelperRunState {
    pub fn is_working(&self) -> bool {
        matches!(self, HelperRunState::Working { .. })
    }

    pub fn run_id(&self) -> Option<&HelperRunId> {
        match self {
            HelperRunState::None => None,
            HelperRunState::Working { run_id, .. } | HelperRunState::Ended { run_id, .. } => {
                Some(run_id)
            }
        }
    }

    pub fn started_after(&self) -> Option<Seq> {
        match self {
            HelperRunState::None => None,
            HelperRunState::Working { started_after, .. }
            | HelperRunState::Ended { started_after, .. } => Some(*started_after),
        }
    }
}

string_id! {
    #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
    HelperId
}

string_id! {
    #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
    HelperRunId
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Helper {
    pub id: HelperId,
    pub name: RequiredText,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launched_by: Option<HelperId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HelperMessageDirection {
    ToHelper,
    FromHelper,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "camelCase")]
pub enum HelperEnd {
    Done,
    Failed { why: String },
    Stopped,
}
