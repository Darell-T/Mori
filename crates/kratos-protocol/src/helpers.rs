use serde::{Deserialize, Serialize};

use crate::RequiredText;

string_id! {
    #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
    HelperId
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
