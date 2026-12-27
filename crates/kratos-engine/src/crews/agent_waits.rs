use kratos_crews::run::{
    AgentWaitEvent, DecisionEvent, PartEvent, PhaseEvent, PlanEvent, ReviewEvent, RunEvent,
};
use kratos_protocol::crews::{
    AgentState, CrewRun, CrewWork, NonEmpty, PartId, PartRun, PartState, Phase, RunState,
    UsageLimitResume, UserRequestId,
};

use crate::crews::runner::CrewRunnerError;
use crate::crews::turns::{TurnContext, TurnPhase};

pub(super) const SINGLE_PART_ID: &str = "part-1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ActiveAgentWait {
    Running,
    PausedForUsageLimit(UsageLimitResume),
    WaitingForUser(NonEmpty<UserRequestId>),
}

pub(super) fn wait_event(phase: TurnPhase, wait: AgentWaitEvent) -> RunEvent {
    RunEvent::Phase(match phase {
        TurnPhase::Plan => PhaseEvent::Plan(PlanEvent::Wait(wait)),
        TurnPhase::Builder => PhaseEvent::Part {
            part_id: PartId::new(SINGLE_PART_ID.to_owned()),
            event: PartEvent::Wait(wait),
        },
        TurnPhase::Review => PhaseEvent::Review(ReviewEvent::Wait(wait)),
        TurnPhase::Decision => PhaseEvent::Decision(DecisionEvent::Wait(wait)),
    })
}

pub(super) fn requests_waiting_on_user(run: &CrewRun) -> Vec<UserRequestId> {
    [
        TurnPhase::Plan,
        TurnPhase::Builder,
        TurnPhase::Review,
        TurnPhase::Decision,
    ]
    .into_iter()
    .flat_map(|phase| match active_agent_wait(run, phase) {
        ActiveAgentWait::WaitingForUser(pending) => pending.into_vec(),
        ActiveAgentWait::Running | ActiveAgentWait::PausedForUsageLimit(_) => Vec::new(),
    })
    .collect()
}

pub(super) fn active_agent_wait(run: &CrewRun, phase: TurnPhase) -> ActiveAgentWait {
    let (RunState::NoPrYet(CrewWork::InPhase(active))
    | RunState::PrOpen {
        work: CrewWork::InPhase(active),
        ..
    }) = &run.state
    else {
        return ActiveAgentWait::Running;
    };
    match (phase, active) {
        (TurnPhase::Plan, Phase::WritingPlan(agent)) => agent_wait(agent),
        (TurnPhase::Builder, Phase::Building { parts, .. }) => building_part_wait(parts),
        (TurnPhase::Review, Phase::Reviewing { reviewer, .. }) => agent_wait(reviewer),
        (TurnPhase::Decision, Phase::DecidingAfterReview { decider, .. }) => agent_wait(decider),
        (
            TurnPhase::Plan | TurnPhase::Builder | TurnPhase::Review | TurnPhase::Decision,
            Phase::WritingPlan(_)
            | Phase::CheckingBaseBranch(_)
            | Phase::Building { .. }
            | Phase::AutoCheck { .. }
            | Phase::Reviewing { .. }
            | Phase::DecidingAfterReview { .. }
            | Phase::Landing(_),
        ) => ActiveAgentWait::Running,
    }
}

fn building_part_wait(parts: &NonEmpty<PartRun>) -> ActiveAgentWait {
    parts
        .iter()
        .find(|part| part.part_id.as_str() == SINGLE_PART_ID)
        .map_or(ActiveAgentWait::Running, |part| match &part.state {
            PartState::BuilderWorking(agent) | PartState::FixingMergeConflict(agent) => {
                agent_wait(agent)
            }
            PartState::WaitingForParts(_)
            | PartState::WaitingForFreeBuilder
            | PartState::CheckingBeforeMerge
            | PartState::MergedIntoCrewBranch => ActiveAgentWait::Running,
        })
}

fn agent_wait<Q>(state: &AgentState<Q>) -> ActiveAgentWait {
    match state {
        AgentState::Running | AgentState::NeedsYou(_) => ActiveAgentWait::Running,
        AgentState::PausedForUsageLimit { resume } => {
            ActiveAgentWait::PausedForUsageLimit(resume.clone())
        }
        AgentState::WaitingForUser(pending) => ActiveAgentWait::WaitingForUser(pending.clone()),
    }
}

pub(super) async fn current_agent_wait(
    turn: &TurnContext<'_>,
) -> Result<ActiveAgentWait, CrewRunnerError> {
    let run_id = turn.run_id.clone();
    let stored = turn
        .ctx
        .store
        .call(move |store| store.crew_run(&run_id))
        .await?;
    Ok(active_agent_wait(&stored.run, turn.phase))
}

pub(super) fn has_pending_request(wait: &ActiveAgentWait, request: &UserRequestId) -> bool {
    matches!(wait, ActiveAgentWait::WaitingForUser(pending) if pending.contains(request))
}
