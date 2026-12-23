use kratos_crews::contract::{Contract, OtherChange, Weakening};
use kratos_crews::run::{self, DecisionEvent, PhaseEvent, Refused, RunEvent};
use kratos_protocol::crews::{
    AgentState, ContractAnswer, ContractAnswerRequest, CrewFeedKind, CrewRole, CrewRun, CrewRunId,
    CrewWork, DecisionQuestion, Phase, ProposalId, RunState,
};
use kratos_store::{ContractWrite, CrewMemberRecord, ProviderThread, StoredCrewRun};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::crews::restart::{feed_entry, members_ready_to_continue};
use crate::crews::runner::{CrewRunContext, CrewRunnerError, StepResult, transition};
use crate::crews::steps::{CrewStep, DecideStep, StepStart, saved_step};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ContractProposal {
    pub id: ProposalId,
    pub contract: Contract,
    pub reason: String,
    pub weakenings: Vec<Weakening>,
    pub other_changes: Vec<OtherChange>,
}

impl ContractProposal {
    pub(super) fn question(&self) -> String {
        let also = if self.other_changes.is_empty() {
            String::new()
        } else {
            format!(" It also changes this: {}.", listed(&self.other_changes))
        };
        format!(
            "The Orchestrator asks to loosen what this crew must pass: {}.{also} Reason: {}",
            listed(&self.weakenings),
            self.reason
        )
    }
}

pub(super) fn listed(changes: &[impl ToString]) -> String {
    let changes: Vec<String> = changes.iter().map(ToString::to_string).collect();
    changes.join("; ")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ContractQuestion {
    pub(super) proposal: ContractProposal,
    pub(super) decision: DecideStep,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ContractChange {
    #[default]
    NotAsked,
    Approved,
    KeptAsItIs,
}

impl ContractChange {
    pub(super) fn round_prompt(self, prompt: String) -> String {
        let note = match self {
            ContractChange::NotAsked => return prompt,
            ContractChange::Approved => {
                "The user approved your contract change. It applies from the next Auto-check."
            }
            ContractChange::KeptAsItIs => {
                "The user kept the contract as it is. Do not propose the same change again."
            }
        };
        format!("{note}\n\n{prompt}")
    }
}

pub(super) async fn members_ready_for_answer(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
) -> Result<Vec<(CrewMemberRecord, ProviderThread)>, CrewRunnerError> {
    let lookup = run_id.clone();
    let stored = ctx.store.call(move |store| store.crew_run(&lookup)).await?;
    if is_paused_by_restart(&stored.run) {
        return Err(CrewRunnerError::ResumeFirst);
    }
    if ctx.crew_tools.is_driving(run_id) {
        return Err(CrewRunnerError::AgentBusy(CrewRole::Orchestrator));
    }
    members_ready_to_continue(ctx, run_id).await
}

pub(super) async fn save_answer(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
    request: ContractAnswerRequest,
) -> Result<StoredCrewRun, CrewRunnerError> {
    let members = members_ready_for_answer(ctx, run_id).await?;
    let (step, _) = saved_step(ctx, run_id, StepStart::Fresh).await?;
    let CrewStep::AskAboutContract(question) = step else {
        return Err(CrewRunnerError::QuestionClosed);
    };
    let ContractQuestion { proposal, decision } = *question;
    let (saved, contract_change, test_command, summary) = match request.answer {
        ContractAnswer::Approve => (
            ContractWrite::NewVersion(json!(proposal.contract)),
            ContractChange::Approved,
            proposal.contract.test_command,
            "You approved the change to what this crew must pass.",
        ),
        ContractAnswer::KeepAsItIs => (
            ContractWrite::NoNewVersion,
            ContractChange::KeptAsItIs,
            decision.test_command.clone(),
            "You kept what this crew must pass as it is.",
        ),
    };
    let next = json!(CrewStep::Decide(DecideStep {
        test_command,
        contract_change,
        ..decision
    }));
    let entry = feed_entry(
        &members,
        CrewRole::Orchestrator,
        CrewFeedKind::QuestionResolved,
        summary,
    );
    let run_id = run_id.clone();
    ctx.store
        .call(move |store| {
            store.change_crew_contract(&run_id, &next, &saved, &entry, |current| {
                if !is_asking(current, &request.proposal_id) {
                    return Err(Refused::InvalidTransition);
                }
                run::apply(
                    current,
                    RunEvent::Phase(PhaseEvent::Decision(DecisionEvent::AnswerQuestion)),
                )
            })
        })
        .await?
        .map_err(|_| CrewRunnerError::QuestionClosed)
}

fn is_paused_by_restart(run: &CrewRun) -> bool {
    matches!(
        run.state,
        RunState::NoPrYet(CrewWork::PausedByRestart { .. })
            | RunState::PrOpen {
                work: CrewWork::PausedByRestart { .. },
                ..
            }
    )
}

pub(super) fn is_asking(run: &CrewRun, proposal_id: &ProposalId) -> bool {
    let (RunState::NoPrYet(CrewWork::InPhase(phase))
    | RunState::PrOpen {
        work: CrewWork::InPhase(phase),
        ..
    }) = &run.state
    else {
        return false;
    };
    matches!(
        phase,
        Phase::DecidingAfterReview {
            decider: AgentState::NeedsYou(DecisionQuestion::WeakenContract(asked)),
            ..
        } if asked == proposal_id
    )
}

pub(super) async fn wait_for_contract_answer(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
    proposal_id: ProposalId,
) -> Result<StepResult<()>, CrewRunnerError> {
    let lookup = run_id.clone();
    let stored = ctx.store.call(move |store| store.crew_run(&lookup)).await?;
    if is_asking(&stored.run, &proposal_id) {
        return Ok(StepResult::Stopped(Box::new(stored)));
    }
    let question = DecisionEvent::AskQuestion(DecisionQuestion::WeakenContract(proposal_id));
    let asking = RunEvent::Phase(PhaseEvent::Decision(question));
    let waiting = transition(ctx, run_id, asking).await?;
    Ok(StepResult::Stopped(Box::new(waiting)))
}
