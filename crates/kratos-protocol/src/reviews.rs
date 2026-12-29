use serde::{Deserialize, Serialize};

use crate::{RequiredText, ThreadId, WorkspaceId};

string_id! {
    #[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
    ReviewId
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReviewWhen {
    #[default]
    Never,
    Asked,
    FilesChanged,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AfterReview {
    #[default]
    ShowFirst,
    FixAutomatically,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct MostRounds(u8);

impl MostRounds {
    pub const ALLOWED: std::ops::RangeInclusive<u8> = 1..=9;

    pub fn get(self) -> u8 {
        self.0
    }
}

impl Default for MostRounds {
    fn default() -> MostRounds {
        MostRounds(2)
    }
}

impl TryFrom<u8> for MostRounds {
    type Error = &'static str;

    fn try_from(rounds: u8) -> Result<MostRounds, &'static str> {
        if MostRounds::ALLOWED.contains(&rounds) {
            Ok(MostRounds(rounds))
        } else {
            Err("must be 1 to 9 rounds")
        }
    }
}

impl From<MostRounds> for u8 {
    fn from(rounds: MostRounds) -> u8 {
        rounds.0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReviewSettings {
    pub when: ReviewWhen,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<RequiredText>,
    pub after: AfterReview,
    pub most_rounds: MostRounds,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectReviewFile {
    pub workspace_id: WorkspaceId,
    pub file: RequiredText,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetProjectReviewFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<RequiredText>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewOverview {
    pub settings: ReviewSettings,
    pub project_files: Vec<ProjectReviewFile>,
    pub instructions: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatReviewChoice {
    #[default]
    On,
    SkipNext,
    Off,
}

impl ChatReviewChoice {
    pub const ALL: [ChatReviewChoice; 3] = [
        ChatReviewChoice::On,
        ChatReviewChoice::SkipNext,
        ChatReviewChoice::Off,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ChatReviewChoice::On => "on",
            ChatReviewChoice::SkipNext => "skipNext",
            ChatReviewChoice::Off => "off",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetChatReviewChoice {
    pub choice: ChatReviewChoice,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatReviews {
    pub choice: ChatReviewChoice,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<Review>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub id: ReviewId,
    pub work_of: ThreadId,
    pub round: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<RequiredText>,
    #[serde(flatten)]
    pub step: ReviewStep,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "step",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ReviewStep {
    StartsAfterTurn,
    FileMissing {
        file: RequiredText,
    },
    Reviewing {
        reviewer: ThreadId,
    },
    CouldNotStart {
        why: String,
    },
    Reviewed {
        reviewer: ThreadId,
        result: ReviewResult,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ReviewResult {
    NothingFound,
    Found {
        problems: Vec<Problem>,
        next: AfterFinding,
    },
    Failed {
        why: String,
    },
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Problem {
    pub what: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<ProblemPlace>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProblemPlace {
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum AfterFinding {
    UserDecides,
    AgentFixes,
    RoundsRanOut,
    SentToAgent { picked: Vec<usize> },
    LeftAsIs,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AskForReview {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<RequiredText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper: Option<ThreadId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ReviewDecision {
    FixProblems { picked: Vec<usize> },
    LeaveAsIs,
    ReviewWithoutFile,
    UseFile { file: RequiredText },
}
