use kratos_crews::run::{self, Refused, RunEvent};
use kratos_protocol::Seq;
use kratos_protocol::crews::{CrewFeedKind, CrewRun, CrewRunId, Round};
use kratos_store::{CrewFeedEntry, NewFeedEntry, StoredCrewRun};
use serde::{Deserialize, Serialize};

use crate::crews::contract_change::{ContractChange, ContractQuestion};
use crate::crews::prompts::CheckReceipt;
use crate::crews::runner::{CrewRunContext, CrewRunnerError};
use crate::crews::tools::{CrewToolAction, current_round};

const RESTART_NOTE: &str = "Kratos restarted while this step was in progress. Check what is already done, then finish the step.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub(super) enum CrewStep {
    WritePlan,
    CheckBase(BaseStep),
    Build(BuildStep),
    Commit(CommitStep),
    Check(CheckStep),
    Review(ReviewStep),
    Decide(DecideStep),
    AskAboutContract(Box<ContractQuestion>),
    Land,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct BaseStep {
    pub test_command: String,
    pub instructions: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct BuildStep {
    pub test_command: String,
    pub instructions: String,
    pub failed_checks: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CommitStep {
    pub test_command: String,
    pub summary: String,
    pub failed_checks: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CheckStep {
    pub test_command: String,
    pub failed_checks: u8,
    #[serde(default)]
    pub put_back: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ReviewStep {
    pub test_command: String,
    pub receipt: CheckReceipt,
    #[serde(default)]
    pub purpose: ReviewPurpose,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ReviewPurpose {
    #[default]
    NewWork,
    AnswerDisputes,
}

impl ReviewPurpose {
    pub(super) fn nudge(self) -> &'static str {
        match self {
            ReviewPurpose::NewWork => {
                "Call `submit_review` now with your findings, any resolved finding IDs, and an answer for each disputed blocker."
            }
            ReviewPurpose::AnswerDisputes => {
                "Call `submit_review` now with only an answer for each disputed blocker."
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct DecideStep {
    pub test_command: String,
    pub receipt: CheckReceipt,
    pub review_summary: String,
    #[serde(default)]
    pub contract_change: ContractChange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StepStart {
    Fresh,
    AfterRestart,
}

impl StepStart {
    pub(super) fn round_prompt(self, prompt: String) -> String {
        match self {
            StepStart::Fresh => prompt,
            StepStart::AfterRestart => format!("{RESTART_NOTE}\n\n{prompt}"),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct StepPlace {
    pub round: Round,
    pub starts_after: Seq,
    pub start: StepStart,
}

pub(super) async fn saved_step(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
    start: StepStart,
) -> Result<(CrewStep, StepPlace), CrewRunnerError> {
    let lookup = run_id.clone();
    let (stored, saved) = ctx
        .store
        .call(move |store| {
            Ok::<_, kratos_store::StoreError>((store.crew_run(&lookup)?, store.crew_step(&lookup)?))
        })
        .await?;
    let step = serde_json::from_value(saved.step).map_err(|error| {
        CrewRunnerError::Protocol(format!("the crew's saved step cannot be read: {error}"))
    })?;
    let place = StepPlace {
        round: current_round(&stored.run),
        starts_after: saved.starts_after,
        start,
    };
    Ok((step, place))
}

pub(super) async fn advance<const N: usize>(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
    events: [RunEvent; N],
    next: CrewStep,
) -> Result<StoredCrewRun, CrewRunnerError> {
    advance_with_feed(ctx, run_id, events, next, |_| None).await
}

pub(super) async fn advance_with_feed<const N: usize>(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
    events: [RunEvent; N],
    next: CrewStep,
    entry_for: impl FnOnce(&CrewRun) -> Option<NewFeedEntry> + Send + 'static,
) -> Result<StoredCrewRun, CrewRunnerError> {
    let run_id = run_id.clone();
    let step = serde_json::to_value(next).map_err(|error| {
        CrewRunnerError::Protocol(format!("the crew's next step cannot be saved: {error}"))
    })?;
    ctx.store
        .call(move |store| {
            let transition = |current: &CrewRun| {
                events.iter().try_fold(current.clone(), |run, event| {
                    run::apply(&run, event.clone())
                })
            };
            store.advance_crew_run(&run_id, &step, transition, entry_for)
        })
        .await?
        .map_err(|refused: Refused| CrewRunnerError::Refused(refused))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RoleReport {
    ContractSet,
    BuilderInstructions(String),
    Ready(String),
    Review(String),
    SendBack(String),
    ContractChangeAsked,
    Disputed,
    Done,
}

impl RoleReport {
    pub(super) fn from_action(action: CrewToolAction) -> Option<RoleReport> {
        match action {
            CrewToolAction::SetContract { .. } => Some(RoleReport::ContractSet),
            CrewToolAction::DispatchBuilder { instructions } => {
                Some(RoleReport::BuilderInstructions(instructions))
            }
            CrewToolAction::Ready { summary } => Some(RoleReport::Ready(summary)),
            CrewToolAction::SubmitReview { summary, .. } => Some(RoleReport::Review(summary)),
            CrewToolAction::SendBack { feedback } => Some(RoleReport::SendBack(feedback)),
            CrewToolAction::AskContractChange => Some(RoleReport::ContractChangeAsked),
            CrewToolAction::DisputeFinding { .. } => Some(RoleReport::Disputed),
            CrewToolAction::DeclareDone { .. } => Some(RoleReport::Done),
            CrewToolAction::MalformedFailed { .. } => None,
        }
    }

    pub(super) fn from_feed(entry: CrewFeedEntry) -> Option<RoleReport> {
        match entry.kind {
            CrewFeedKind::SetContract => Some(RoleReport::ContractSet),
            CrewFeedKind::DispatchBuilder => Some(RoleReport::BuilderInstructions(entry.summary)),
            CrewFeedKind::Ready => Some(RoleReport::Ready(entry.summary)),
            CrewFeedKind::SubmitReview => Some(RoleReport::Review(entry.summary)),
            CrewFeedKind::SendBack => Some(RoleReport::SendBack(entry.summary)),
            CrewFeedKind::DisputeFinding => Some(RoleReport::Disputed),
            CrewFeedKind::DeclareDone => Some(RoleReport::Done),
            CrewFeedKind::RunStopped
            | CrewFeedKind::BreakerTripped
            | CrewFeedKind::ApprovalRequested
            | CrewFeedKind::ApprovalResolved
            | CrewFeedKind::QuestionAsked
            | CrewFeedKind::QuestionResolved
            | CrewFeedKind::UsageLimitWaiting
            | CrewFeedKind::UsageLimitCancelled
            | CrewFeedKind::McpIsolationWarning
            | CrewFeedKind::ToolFailed
            | CrewFeedKind::PausedByRestart
            | CrewFeedKind::ResumedByUser
            | CrewFeedKind::TestFilesPutBack
            | CrewFeedKind::OldTestsNotCompared => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::crews::prompts::CheckOutcome;

    #[test]
    fn a_decide_step_saved_before_contract_changes_existed_still_loads() {
        let step = CrewStep::Decide(DecideStep {
            test_command: "cargo test".to_owned(),
            receipt: CheckReceipt {
                command: "cargo test".to_owned(),
                outcome: CheckOutcome::Passed,
                output: String::new(),
                put_back: Vec::new(),
            },
            review_summary: "Looks right".to_owned(),
            contract_change: ContractChange::NotAsked,
        });
        let mut saved = json!(step);
        let removed = saved["data"]
            .as_object_mut()
            .and_then(|data| data.remove("contract_change"));
        assert_eq!(removed, Some(json!("not_asked")));
        assert_eq!(serde_json::from_value::<CrewStep>(saved).unwrap(), step);
    }
}
