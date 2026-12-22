use std::collections::BTreeSet;
use std::num::NonZeroU8;

pub use kratos_protocol::crews::*;
use thiserror::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoCheckStatus {
    Passed,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockerStatus {
    NoneOpen,
    Open(NonEmpty<FindingId>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanAnswer {
    Approve,
    Revise,
    ProceedWithoutTest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanEvent {
    UsageLimitHit { resume: UsageLimitResume },
    UsageLimitResumed,
    UserInputRequested { request: UserRequestId },
    UserInputResolved { request: UserRequestId },
    AskQuestion(PlanQuestion),
    AnswerQuestion(PlanAnswer),
    Ready,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BaseBranchEvent {
    Passed { parts: NonEmpty<PartRun> },
    FailedInScope,
    FinishLineTestError,
    ProceedDespiteFailure { parts: NonEmpty<PartRun> },
    ReturnToPlan,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PartEvent {
    Started,
    UsageLimitHit { resume: UsageLimitResume },
    UsageLimitResumed,
    UserInputRequested { request: UserRequestId },
    UserInputResolved { request: UserRequestId },
    AskQuestion(BuilderQuestion),
    AnswerQuestion,
    ReadyForMergeCheck,
    MergeConflict,
    CheckFailed,
    Merged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoCheckEvent {
    Passed,
    Failed { parts: NonEmpty<PartRun> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewEvent {
    UsageLimitHit { resume: UsageLimitResume },
    UsageLimitResumed,
    UserInputRequested { request: UserRequestId },
    UserInputResolved { request: UserRequestId },
    Submitted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecisionEvent {
    UsageLimitHit {
        resume: UsageLimitResume,
    },
    UsageLimitResumed,
    UserInputRequested {
        request: UserRequestId,
    },
    UserInputResolved {
        request: UserRequestId,
    },
    AskQuestion(DecisionQuestion),
    AnswerQuestion,
    AskReviewer,
    DeclareDone {
        auto_check: AutoCheckStatus,
        blockers: BlockerStatus,
    },
    SendBack {
        parts: NonEmpty<PartRun>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LandingEvent {
    MainUpdateConflict,
    MainUpdateNeedsKeepTestAnswer,
    MainUpdateReady,
    UsageLimitHit { resume: UsageLimitResume },
    UsageLimitResumed,
    UserInputRequested { request: UserRequestId },
    UserInputResolved { request: UserRequestId },
    AskQuestion(BuilderQuestion),
    AnswerQuestion,
    ConflictResolved,
    KeepFinishLineTest,
    DropFinishLineTest,
    FinishLineTestFitted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PhaseEvent {
    Plan(PlanEvent),
    BaseBranch(BaseBranchEvent),
    Part { part_id: PartId, event: PartEvent },
    AutoCheck(AutoCheckEvent),
    Review(ReviewEvent),
    Decision(DecisionEvent),
    Landing(LandingEvent),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndEvent {
    StopRun,
    KeepWorkAfterBreaker,
    DiscardRun,
    StopOnError,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartEvent {
    EngineRestarted,
    UserResumed,
    ResumeFailed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunEvent {
    Phase(PhaseEvent),
    BreakerTripped(BreakerTrip),
    OneMoreRound { parts: NonEmpty<PartRun> },
    StartFollowUp,
    WaitForOtherCrewPr { other_crew_pr: PrNumber },
    OtherCrewPrMerged,
    OpenPr { pr: PrNumber },
    PrMerged,
    Restart(RestartEvent),
    End(EndEvent),
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum Refused {
    #[error("declare_done is accepted only in DecidingAfterReview")]
    NotInDecidingAfterReview,
    #[error("declare_done is refused while Auto-check fails")]
    AutoCheckFailed,
    #[error("declare_done is refused while a blocker is open")]
    OpenBlockers,
    #[error("this question is allowed only in a two-member crew")]
    OnlyInTwoMemberCrew,
    #[error("the answer does not match the pending question")]
    MismatchedAnswer,
    #[error("duplicate part id `{0}`")]
    DuplicatePartId(PartId),
    #[error("unknown part id `{0}`")]
    UnknownPartId(PartId),
    #[error("more parts are BuilderWorking than max_parallel_builders allows")]
    ParallelBuilderLimitExceeded,
    #[error("another part is already CheckingBeforeMerge")]
    MergeCheckAlreadyRunning,
    #[error("part dependency `{0}` must refer to another unmerged part")]
    InvalidPartDependency(PartId),
    #[error("round limit cannot grow past 255")]
    RoundLimitOverflow,
    #[error("event is not allowed in the current run state")]
    InvalidTransition,
}

pub fn apply(run: &CrewRun, event: RunEvent) -> Result<CrewRun, Refused> {
    match event {
        RunEvent::Phase(phase_event) => apply_phase(run, phase_event),
        RunEvent::BreakerTripped(trip) => apply_breaker_tripped(run, trip),
        RunEvent::OneMoreRound { parts } => apply_one_more_round(run, parts),
        RunEvent::StartFollowUp => apply_start_follow_up(run),
        RunEvent::WaitForOtherCrewPr { other_crew_pr } => {
            apply_wait_for_other_pr(run, other_crew_pr)
        }
        RunEvent::OtherCrewPrMerged => apply_other_pr_merged(run),
        RunEvent::OpenPr { pr } => apply_open_pr(run, pr),
        RunEvent::PrMerged => apply_pr_merged(run),
        RunEvent::Restart(restart) => apply_restart(run, restart),
        RunEvent::End(end) => apply_end(run, end),
    }
}

fn with_work(
    run: &CrewRun,
    on_wrong_state: Refused,
    update: impl FnOnce(&CrewWork) -> Result<(RoundLimit, CrewWork), Refused>,
) -> Result<CrewRun, Refused> {
    let (round_limit, state) = match &run.state {
        RunState::NoPrYet(work) => {
            let (round_limit, work) = update(work)?;
            (round_limit, RunState::NoPrYet(work))
        }
        RunState::PrOpen { pr, work } => {
            let (round_limit, work) = update(work)?;
            (round_limit, RunState::PrOpen { pr: *pr, work })
        }
        RunState::WaitingForOtherCrewPr { .. }
        | RunState::PrMerged { .. }
        | RunState::Ended { .. } => return Err(on_wrong_state),
    };
    Ok(CrewRun {
        members: run.members,
        rules: run.rules.clone(),
        round_limit,
        max_parallel_builders: run.max_parallel_builders,
        state,
    })
}

fn is_declare_done(event: &PhaseEvent) -> bool {
    matches!(
        event,
        PhaseEvent::Decision(DecisionEvent::DeclareDone { .. })
    )
}

fn apply_end(run: &CrewRun, end: EndEvent) -> Result<CrewRun, Refused> {
    match end {
        EndEvent::StopRun => apply_stop_with_reason(run, EndReason::StoppedByYou),
        EndEvent::KeepWorkAfterBreaker => apply_keep_work(run),
        EndEvent::DiscardRun => apply_discard(run),
        EndEvent::StopOnError => apply_stop_with_reason(run, EndReason::StoppedOnError),
    }
}

fn end_run(run: &CrewRun, ended_in: PhaseSnapshot, reason: EndReason) -> CrewRun {
    CrewRun {
        members: run.members,
        rules: run.rules.clone(),
        round_limit: run.round_limit,
        max_parallel_builders: run.max_parallel_builders,
        state: RunState::Ended { ended_in, reason },
    }
}

fn stop_snapshot(work: &CrewWork) -> Result<PhaseSnapshot, Refused> {
    match work {
        CrewWork::InPhase(phase) | CrewWork::PausedByRestart { phase } => Ok(phase.snapshot()),
        CrewWork::PausedByBreaker { paused_in, .. } => Ok(*paused_in),
        CrewWork::Finished => Err(Refused::InvalidTransition),
    }
}

fn apply_stop_with_reason(run: &CrewRun, reason: EndReason) -> Result<CrewRun, Refused> {
    let ended_in = match &run.state {
        RunState::NoPrYet(work) | RunState::PrOpen { work, .. } => stop_snapshot(work)?,
        RunState::WaitingForOtherCrewPr { .. } => PhaseSnapshot::Landing,
        RunState::PrMerged { .. } | RunState::Ended { .. } => {
            return Err(Refused::InvalidTransition);
        }
    };
    Ok(end_run(run, ended_in, reason))
}

fn apply_keep_work(run: &CrewRun) -> Result<CrewRun, Refused> {
    match &run.state {
        RunState::NoPrYet(CrewWork::PausedByBreaker { paused_in, .. })
        | RunState::PrOpen {
            work: CrewWork::PausedByBreaker { paused_in, .. },
            ..
        } => Ok(end_run(run, *paused_in, EndReason::KeptWorkAfterBreaker)),
        RunState::NoPrYet(_)
        | RunState::WaitingForOtherCrewPr { .. }
        | RunState::PrOpen { .. }
        | RunState::PrMerged { .. }
        | RunState::Ended { .. } => Err(Refused::InvalidTransition),
    }
}

fn discard_snapshot(work: &CrewWork) -> PhaseSnapshot {
    match work {
        CrewWork::InPhase(phase) | CrewWork::PausedByRestart { phase } => phase.snapshot(),
        CrewWork::PausedByBreaker { paused_in, .. } => *paused_in,
        CrewWork::Finished => PhaseSnapshot::Landing,
    }
}

fn apply_discard(run: &CrewRun) -> Result<CrewRun, Refused> {
    let ended_in = match &run.state {
        RunState::NoPrYet(work) | RunState::PrOpen { work, .. } => discard_snapshot(work),
        RunState::WaitingForOtherCrewPr { .. } => PhaseSnapshot::Landing,
        RunState::PrMerged { .. } | RunState::Ended { .. } => {
            return Err(Refused::InvalidTransition);
        }
    };
    Ok(end_run(run, ended_in, EndReason::DiscardedByYou))
}

fn apply_open_pr(run: &CrewRun, pr: PrNumber) -> Result<CrewRun, Refused> {
    match &run.state {
        RunState::NoPrYet(CrewWork::Finished) => Ok(CrewRun {
            members: run.members,
            rules: run.rules.clone(),
            round_limit: run.round_limit,
            max_parallel_builders: run.max_parallel_builders,
            state: RunState::PrOpen {
                pr,
                work: CrewWork::Finished,
            },
        }),
        RunState::NoPrYet(_)
        | RunState::WaitingForOtherCrewPr { .. }
        | RunState::PrOpen { .. }
        | RunState::PrMerged { .. }
        | RunState::Ended { .. } => Err(Refused::InvalidTransition),
    }
}

fn apply_pr_merged(run: &CrewRun) -> Result<CrewRun, Refused> {
    match &run.state {
        RunState::PrOpen {
            pr,
            work: CrewWork::Finished,
        } => Ok(CrewRun {
            members: run.members,
            rules: run.rules.clone(),
            round_limit: run.round_limit,
            max_parallel_builders: run.max_parallel_builders,
            state: RunState::PrMerged { pr: *pr },
        }),
        RunState::NoPrYet(_)
        | RunState::WaitingForOtherCrewPr { .. }
        | RunState::PrOpen { .. }
        | RunState::PrMerged { .. }
        | RunState::Ended { .. } => Err(Refused::InvalidTransition),
    }
}

fn apply_wait_for_other_pr(run: &CrewRun, other_crew_pr: PrNumber) -> Result<CrewRun, Refused> {
    match &run.state {
        RunState::NoPrYet(CrewWork::Finished) => Ok(CrewRun {
            members: run.members,
            rules: run.rules.clone(),
            round_limit: run.round_limit,
            max_parallel_builders: run.max_parallel_builders,
            state: RunState::WaitingForOtherCrewPr { other_crew_pr },
        }),
        RunState::NoPrYet(_)
        | RunState::WaitingForOtherCrewPr { .. }
        | RunState::PrOpen { .. }
        | RunState::PrMerged { .. }
        | RunState::Ended { .. } => Err(Refused::InvalidTransition),
    }
}

fn apply_other_pr_merged(run: &CrewRun) -> Result<CrewRun, Refused> {
    match &run.state {
        RunState::WaitingForOtherCrewPr { .. } => Ok(CrewRun {
            members: run.members,
            rules: run.rules.clone(),
            round_limit: run.round_limit,
            max_parallel_builders: run.max_parallel_builders,
            state: RunState::NoPrYet(CrewWork::InPhase(Phase::Landing(
                LandingStep::UpdatingFromMain,
            ))),
        }),
        RunState::NoPrYet(_)
        | RunState::PrOpen { .. }
        | RunState::PrMerged { .. }
        | RunState::Ended { .. } => Err(Refused::InvalidTransition),
    }
}

fn apply_start_follow_up(run: &CrewRun) -> Result<CrewRun, Refused> {
    with_work(run, Refused::InvalidTransition, |work| match work {
        CrewWork::Finished => Ok((
            run.rules.rounds_before_asking,
            CrewWork::InPhase(Phase::WritingPlan(AgentState::Running)),
        )),
        CrewWork::InPhase(_)
        | CrewWork::PausedByBreaker { .. }
        | CrewWork::PausedByRestart { .. } => Err(Refused::InvalidTransition),
    })
}

fn apply_breaker_tripped(run: &CrewRun, trip: BreakerTrip) -> Result<CrewRun, Refused> {
    with_work(run, Refused::InvalidTransition, |work| match work {
        CrewWork::InPhase(phase)
            if matches!(
                phase,
                Phase::Building { .. }
                    | Phase::AutoCheck { .. }
                    | Phase::Reviewing { .. }
                    | Phase::DecidingAfterReview { .. }
            ) =>
        {
            Ok((
                run.round_limit,
                CrewWork::PausedByBreaker {
                    paused_in: phase.snapshot(),
                    trip,
                },
            ))
        }
        CrewWork::InPhase(_)
        | CrewWork::Finished
        | CrewWork::PausedByBreaker { .. }
        | CrewWork::PausedByRestart { .. } => Err(Refused::InvalidTransition),
    })
}

fn apply_restart(run: &CrewRun, event: RestartEvent) -> Result<CrewRun, Refused> {
    match event {
        RestartEvent::EngineRestarted | RestartEvent::ResumeFailed => pause_for_restart(run),
        RestartEvent::UserResumed => apply_user_resumed(run),
    }
}

fn pause_for_restart(run: &CrewRun) -> Result<CrewRun, Refused> {
    with_work(run, Refused::InvalidTransition, |work| match work {
        CrewWork::InPhase(phase) => Ok((
            run.round_limit,
            CrewWork::PausedByRestart {
                phase: phase_after_restart(phase),
            },
        )),
        CrewWork::Finished
        | CrewWork::PausedByBreaker { .. }
        | CrewWork::PausedByRestart { .. } => Err(Refused::InvalidTransition),
    })
}

fn apply_user_resumed(run: &CrewRun) -> Result<CrewRun, Refused> {
    with_work(run, Refused::InvalidTransition, |work| match work {
        CrewWork::PausedByRestart { phase } => {
            Ok((run.round_limit, CrewWork::InPhase(phase.clone())))
        }
        CrewWork::InPhase(_) | CrewWork::Finished | CrewWork::PausedByBreaker { .. } => {
            Err(Refused::InvalidTransition)
        }
    })
}

fn phase_after_restart(phase: &Phase) -> Phase {
    match phase {
        Phase::WritingPlan(agent) => Phase::WritingPlan(agent_after_restart(agent)),
        Phase::CheckingBaseBranch(check) => Phase::CheckingBaseBranch(*check),
        Phase::Building { round, parts } => {
            let mut parts = parts.clone();
            for part in parts.iter_mut() {
                part.state = part_after_restart(&part.state);
            }
            Phase::Building {
                round: *round,
                parts,
            }
        }
        Phase::AutoCheck { round } => Phase::AutoCheck { round: *round },
        Phase::Reviewing { round, reviewer } => Phase::Reviewing {
            round: *round,
            reviewer: agent_after_restart(reviewer),
        },
        Phase::DecidingAfterReview { round, decider } => Phase::DecidingAfterReview {
            round: *round,
            decider: agent_after_restart(decider),
        },
        Phase::Landing(step) => Phase::Landing(landing_after_restart(step)),
    }
}

fn agent_after_restart<Q: Clone>(agent: &AgentState<Q>) -> AgentState<Q> {
    match agent {
        AgentState::Running
        | AgentState::PausedForUsageLimit { .. }
        | AgentState::WaitingForUser(_) => AgentState::Running,
        AgentState::NeedsYou(question) => AgentState::NeedsYou(question.clone()),
    }
}

fn part_after_restart(state: &PartState) -> PartState {
    match state {
        PartState::BuilderWorking(agent) => PartState::BuilderWorking(agent_after_restart(agent)),
        PartState::FixingMergeConflict(agent) => {
            PartState::FixingMergeConflict(agent_after_restart(agent))
        }
        PartState::WaitingForParts(_)
        | PartState::WaitingForFreeBuilder
        | PartState::CheckingBeforeMerge
        | PartState::MergedIntoCrewBranch => state.clone(),
    }
}

fn landing_after_restart(step: &LandingStep) -> LandingStep {
    match step {
        LandingStep::FixingConflictWithMain(agent) => {
            LandingStep::FixingConflictWithMain(agent_after_restart(agent))
        }
        LandingStep::FittingFinishLineTestIntoSuite(agent) => {
            LandingStep::FittingFinishLineTestIntoSuite(agent_after_restart(agent))
        }
        LandingStep::UpdatingFromMain | LandingStep::AskingWhetherToKeepFinishLineTest => {
            step.clone()
        }
    }
}

fn next_round_from_snapshot(snapshot: PhaseSnapshot) -> Result<Round, Refused> {
    match snapshot {
        PhaseSnapshot::WritingPlan | PhaseSnapshot::CheckingBaseBranch | PhaseSnapshot::Landing => {
            Ok(Round::FIRST)
        }
        PhaseSnapshot::Building(round)
        | PhaseSnapshot::AutoCheck(round)
        | PhaseSnapshot::Reviewing(round)
        | PhaseSnapshot::DecidingAfterReview(round) => {
            round.next().ok_or(Refused::RoundLimitOverflow)
        }
    }
}

fn apply_one_more_round(run: &CrewRun, parts: NonEmpty<PartRun>) -> Result<CrewRun, Refused> {
    with_work(run, Refused::InvalidTransition, |work| match work {
        CrewWork::PausedByBreaker { paused_in, .. } => {
            validate_parts(run.max_parallel_builders, &parts)?;
            let round_limit = run
                .round_limit
                .increment()
                .ok_or(Refused::RoundLimitOverflow)?;
            let round = next_round_from_snapshot(*paused_in)?;
            if round.get() > round_limit.get() {
                return Err(Refused::InvalidTransition);
            }
            Ok((
                round_limit,
                CrewWork::InPhase(Phase::Building { round, parts }),
            ))
        }
        CrewWork::InPhase(_) | CrewWork::Finished | CrewWork::PausedByRestart { .. } => {
            Err(Refused::InvalidTransition)
        }
    })
}

fn apply_phase(run: &CrewRun, event: PhaseEvent) -> Result<CrewRun, Refused> {
    let wrong_state = if is_declare_done(&event) {
        Refused::NotInDecidingAfterReview
    } else {
        Refused::InvalidTransition
    };
    with_work(run, wrong_state.clone(), |work| match work {
        CrewWork::InPhase(phase) => {
            let next_work = dispatch_phase(run, phase, event)?;
            Ok((run.round_limit, next_work))
        }
        CrewWork::Finished
        | CrewWork::PausedByBreaker { .. }
        | CrewWork::PausedByRestart { .. } => Err(wrong_state),
    })
}

fn dispatch_phase(run: &CrewRun, phase: &Phase, event: PhaseEvent) -> Result<CrewWork, Refused> {
    if is_declare_done(&event) && !matches!(phase, Phase::DecidingAfterReview { .. }) {
        return Err(Refused::NotInDecidingAfterReview);
    }
    match (phase, event) {
        (Phase::WritingPlan(agent), PhaseEvent::Plan(plan_event)) => {
            apply_writing_plan(run.members, agent, plan_event)
        }
        (Phase::CheckingBaseBranch(check), PhaseEvent::BaseBranch(base_event)) => {
            apply_base_branch(run.max_parallel_builders, *check, base_event)
        }
        (Phase::Building { round, parts }, PhaseEvent::Part { part_id, event }) => {
            apply_building(run.max_parallel_builders, *round, parts, &part_id, event)
        }
        (Phase::AutoCheck { round }, PhaseEvent::AutoCheck(auto_event)) => {
            apply_auto_check(run.max_parallel_builders, *round, auto_event)
        }
        (Phase::Reviewing { round, reviewer }, PhaseEvent::Review(review_event)) => {
            apply_reviewing(*round, reviewer, review_event)
        }
        (Phase::DecidingAfterReview { round, decider }, PhaseEvent::Decision(decision_event)) => {
            apply_deciding(run, *round, decider, decision_event)
        }
        (Phase::Landing(step), PhaseEvent::Landing(landing_event)) => {
            apply_landing(step, landing_event)
        }
        (
            Phase::WritingPlan(_)
            | Phase::CheckingBaseBranch(_)
            | Phase::Building { .. }
            | Phase::AutoCheck { .. }
            | Phase::Reviewing { .. }
            | Phase::DecidingAfterReview { .. }
            | Phase::Landing(_),
            PhaseEvent::Plan(_)
            | PhaseEvent::BaseBranch(_)
            | PhaseEvent::Part { .. }
            | PhaseEvent::AutoCheck(_)
            | PhaseEvent::Review(_)
            | PhaseEvent::Decision(_)
            | PhaseEvent::Landing(_),
        ) => Err(Refused::InvalidTransition),
    }
}

fn apply_writing_plan(
    members: CrewMembers,
    agent: &AgentState<PlanQuestion>,
    event: PlanEvent,
) -> Result<CrewWork, Refused> {
    let phase = match event {
        PlanEvent::UsageLimitHit { resume } => Phase::WritingPlan(pause_agent(agent, resume)?),
        PlanEvent::UsageLimitResumed => Phase::WritingPlan(resume_agent(agent)?),
        PlanEvent::UserInputRequested { request } => {
            Phase::WritingPlan(wait_for_user(agent, request)?)
        }
        PlanEvent::UserInputResolved { request } => {
            Phase::WritingPlan(resolve_user_input(agent, &request)?)
        }
        other @ (PlanEvent::AskQuestion(_) | PlanEvent::AnswerQuestion(_) | PlanEvent::Ready) => {
            apply_plan_step(members, agent, other)?
        }
    };
    Ok(CrewWork::InPhase(phase))
}

fn apply_plan_step(
    members: CrewMembers,
    agent: &AgentState<PlanQuestion>,
    event: PlanEvent,
) -> Result<Phase, Refused> {
    match event {
        PlanEvent::AskQuestion(question) => apply_plan_question(members, agent, question),
        PlanEvent::AnswerQuestion(answer) => apply_plan_answer(agent, answer),
        PlanEvent::Ready => apply_plan_ready(members, agent),
        PlanEvent::UsageLimitHit { .. }
        | PlanEvent::UsageLimitResumed
        | PlanEvent::UserInputRequested { .. }
        | PlanEvent::UserInputResolved { .. } => Err(Refused::InvalidTransition),
    }
}

fn apply_plan_question(
    members: CrewMembers,
    agent: &AgentState<PlanQuestion>,
    question: PlanQuestion,
) -> Result<Phase, Refused> {
    if question == PlanQuestion::ApprovePlan
        && matches!(members, CrewMembers::OrchestratorBuilderAndReviewer)
    {
        return Err(Refused::OnlyInTwoMemberCrew);
    }
    match agent {
        AgentState::Running => Ok(Phase::WritingPlan(AgentState::NeedsYou(question))),
        AgentState::PausedForUsageLimit { .. }
        | AgentState::WaitingForUser(_)
        | AgentState::NeedsYou(_) => Err(Refused::InvalidTransition),
    }
}

fn apply_plan_answer(
    agent: &AgentState<PlanQuestion>,
    answer: PlanAnswer,
) -> Result<Phase, Refused> {
    let AgentState::NeedsYou(question) = agent else {
        return Err(Refused::InvalidTransition);
    };
    match (question, answer) {
        (PlanQuestion::ApprovePlan, PlanAnswer::Approve)
        | (PlanQuestion::NoTestCoversChangedCode, PlanAnswer::ProceedWithoutTest) => {
            Ok(Phase::CheckingBaseBranch(BaseBranchCheck::TestsRunning))
        }
        (PlanQuestion::ApprovePlan, PlanAnswer::Revise) => {
            Ok(Phase::WritingPlan(AgentState::Running))
        }
        (PlanQuestion::ApprovePlan, PlanAnswer::ProceedWithoutTest)
        | (PlanQuestion::NoTestCoversChangedCode, PlanAnswer::Approve | PlanAnswer::Revise) => {
            Err(Refused::MismatchedAnswer)
        }
    }
}

fn apply_plan_ready(
    members: CrewMembers,
    agent: &AgentState<PlanQuestion>,
) -> Result<Phase, Refused> {
    if !matches!(agent, AgentState::Running) {
        return Err(Refused::InvalidTransition);
    }
    match members {
        CrewMembers::OrchestratorBuilderAndReviewer => {
            Ok(Phase::CheckingBaseBranch(BaseBranchCheck::TestsRunning))
        }
        CrewMembers::BuilderAndReviewer => Ok(Phase::WritingPlan(AgentState::NeedsYou(
            PlanQuestion::ApprovePlan,
        ))),
    }
}

fn apply_base_branch(
    max_parallel_builders: NonZeroU8,
    check: BaseBranchCheck,
    event: BaseBranchEvent,
) -> Result<CrewWork, Refused> {
    let phase = match (check, event) {
        (BaseBranchCheck::TestsRunning, BaseBranchEvent::Passed { parts })
        | (
            BaseBranchCheck::BaseFailsWherePlanChanges,
            BaseBranchEvent::ProceedDespiteFailure { parts },
        ) => {
            validate_parts(max_parallel_builders, &parts)?;
            Phase::Building {
                round: Round::FIRST,
                parts,
            }
        }
        (BaseBranchCheck::TestsRunning, BaseBranchEvent::FailedInScope) => {
            Phase::CheckingBaseBranch(BaseBranchCheck::BaseFailsWherePlanChanges)
        }
        (BaseBranchCheck::TestsRunning, BaseBranchEvent::FinishLineTestError)
        | (BaseBranchCheck::BaseFailsWherePlanChanges, BaseBranchEvent::ReturnToPlan) => {
            Phase::WritingPlan(AgentState::Running)
        }
        (
            BaseBranchCheck::TestsRunning | BaseBranchCheck::BaseFailsWherePlanChanges,
            BaseBranchEvent::Passed { .. }
            | BaseBranchEvent::FailedInScope
            | BaseBranchEvent::FinishLineTestError
            | BaseBranchEvent::ProceedDespiteFailure { .. }
            | BaseBranchEvent::ReturnToPlan,
        ) => return Err(Refused::InvalidTransition),
    };
    Ok(CrewWork::InPhase(phase))
}

fn apply_building(
    max_parallel_builders: NonZeroU8,
    round: Round,
    parts: &NonEmpty<PartRun>,
    part_id: &PartId,
    event: PartEvent,
) -> Result<CrewWork, Refused> {
    let is_merged = matches!(event, PartEvent::Merged);
    let mut updated = parts.clone();
    let target = updated
        .iter_mut()
        .find(|part| &part.part_id == part_id)
        .ok_or_else(|| Refused::UnknownPartId(part_id.clone()))?;
    target.state = apply_part_state(&target.state, event)?;
    if is_merged {
        unlock_dependents(&mut updated, part_id);
    }
    validate_parts(max_parallel_builders, &updated)?;
    let all_merged = updated
        .iter()
        .all(|part| matches!(part.state, PartState::MergedIntoCrewBranch));
    let phase = if all_merged {
        Phase::AutoCheck { round }
    } else {
        Phase::Building {
            round,
            parts: updated,
        }
    };
    Ok(CrewWork::InPhase(phase))
}

fn apply_part_state(state: &PartState, event: PartEvent) -> Result<PartState, Refused> {
    match (state, event) {
        (PartState::WaitingForFreeBuilder, PartEvent::Started)
        | (PartState::CheckingBeforeMerge, PartEvent::CheckFailed) => {
            Ok(PartState::BuilderWorking(AgentState::Running))
        }
        (PartState::BuilderWorking(AgentState::Running), PartEvent::ReadyForMergeCheck)
        | (PartState::FixingMergeConflict(AgentState::Running), PartEvent::ReadyForMergeCheck) => {
            Ok(PartState::CheckingBeforeMerge)
        }
        (PartState::CheckingBeforeMerge, PartEvent::MergeConflict) => {
            Ok(PartState::FixingMergeConflict(AgentState::Running))
        }
        (PartState::CheckingBeforeMerge, PartEvent::Merged) => Ok(PartState::MergedIntoCrewBranch),
        (PartState::BuilderWorking(agent), other) => {
            apply_builder_agent_part(agent, other).map(PartState::BuilderWorking)
        }
        (PartState::FixingMergeConflict(agent), other) => {
            apply_builder_agent_part(agent, other).map(PartState::FixingMergeConflict)
        }
        (
            PartState::WaitingForParts(_)
            | PartState::WaitingForFreeBuilder
            | PartState::CheckingBeforeMerge
            | PartState::MergedIntoCrewBranch,
            PartEvent::Started
            | PartEvent::UsageLimitHit { .. }
            | PartEvent::UsageLimitResumed
            | PartEvent::UserInputRequested { .. }
            | PartEvent::UserInputResolved { .. }
            | PartEvent::AskQuestion(_)
            | PartEvent::AnswerQuestion
            | PartEvent::ReadyForMergeCheck
            | PartEvent::MergeConflict
            | PartEvent::CheckFailed
            | PartEvent::Merged,
        ) => Err(Refused::InvalidTransition),
    }
}

fn apply_builder_agent_part(
    agent: &AgentState<BuilderQuestion>,
    event: PartEvent,
) -> Result<AgentState<BuilderQuestion>, Refused> {
    match event {
        PartEvent::UsageLimitHit { resume } => pause_agent(agent, resume),
        PartEvent::UsageLimitResumed => resume_agent(agent),
        PartEvent::UserInputRequested { request } => wait_for_user(agent, request),
        PartEvent::UserInputResolved { request } => resolve_user_input(agent, &request),
        PartEvent::AskQuestion(question) => ask_agent(agent, question),
        PartEvent::AnswerQuestion => answer_agent(agent),
        PartEvent::Started
        | PartEvent::ReadyForMergeCheck
        | PartEvent::MergeConflict
        | PartEvent::CheckFailed
        | PartEvent::Merged => Err(Refused::InvalidTransition),
    }
}

fn unlock_dependents(parts: &mut NonEmpty<PartRun>, merged_id: &PartId) {
    for part in parts.iter_mut() {
        let PartState::WaitingForParts(deps) = &part.state else {
            continue;
        };
        let remaining: Vec<PartId> = deps
            .iter()
            .filter(|dep| *dep != merged_id)
            .cloned()
            .collect();
        part.state = match NonEmpty::from_vec(remaining) {
            Some(rest) => PartState::WaitingForParts(rest),
            None => PartState::WaitingForFreeBuilder,
        };
    }
}

fn validate_parts(
    max_parallel_builders: NonZeroU8,
    parts: &NonEmpty<PartRun>,
) -> Result<(), Refused> {
    let mut seen = BTreeSet::new();
    let mut unmerged = BTreeSet::new();
    let mut working: usize = 0;
    let mut checking: usize = 0;
    for part in parts.iter() {
        if !seen.insert(&part.part_id) {
            return Err(Refused::DuplicatePartId(part.part_id.clone()));
        }
        match &part.state {
            PartState::MergedIntoCrewBranch => {}
            PartState::BuilderWorking(_) => {
                working += 1;
                unmerged.insert(&part.part_id);
            }
            PartState::CheckingBeforeMerge => {
                checking += 1;
                unmerged.insert(&part.part_id);
            }
            PartState::WaitingForParts(_)
            | PartState::WaitingForFreeBuilder
            | PartState::FixingMergeConflict(_) => {
                unmerged.insert(&part.part_id);
            }
        }
    }
    if working > usize::from(max_parallel_builders.get()) {
        return Err(Refused::ParallelBuilderLimitExceeded);
    }
    if checking > 1 {
        return Err(Refused::MergeCheckAlreadyRunning);
    }
    validate_dependencies(parts, &unmerged)
}

fn validate_dependencies(
    parts: &NonEmpty<PartRun>,
    unmerged: &BTreeSet<&PartId>,
) -> Result<(), Refused> {
    for part in parts.iter() {
        let PartState::WaitingForParts(deps) = &part.state else {
            continue;
        };
        for dep in deps.iter() {
            if dep == &part.part_id || !unmerged.contains(dep) {
                return Err(Refused::InvalidPartDependency(dep.clone()));
            }
        }
    }
    Ok(())
}

fn apply_auto_check(
    max_parallel_builders: NonZeroU8,
    round: Round,
    event: AutoCheckEvent,
) -> Result<CrewWork, Refused> {
    let phase = match event {
        AutoCheckEvent::Passed => Phase::Reviewing {
            round,
            reviewer: AgentState::Running,
        },
        AutoCheckEvent::Failed { parts } => {
            validate_parts(max_parallel_builders, &parts)?;
            Phase::Building { round, parts }
        }
    };
    Ok(CrewWork::InPhase(phase))
}

fn apply_reviewing(
    round: Round,
    reviewer: &AgentState<ReviewerNeverAsks>,
    event: ReviewEvent,
) -> Result<CrewWork, Refused> {
    let phase = match event {
        ReviewEvent::Submitted if matches!(reviewer, AgentState::Running) => {
            Phase::DecidingAfterReview {
                round,
                decider: AgentState::Running,
            }
        }
        ReviewEvent::Submitted => return Err(Refused::InvalidTransition),
        other @ (ReviewEvent::UsageLimitHit { .. }
        | ReviewEvent::UsageLimitResumed
        | ReviewEvent::UserInputRequested { .. }
        | ReviewEvent::UserInputResolved { .. }) => Phase::Reviewing {
            round,
            reviewer: apply_reviewer_wait(reviewer, other)?,
        },
    };
    Ok(CrewWork::InPhase(phase))
}

fn apply_reviewer_wait(
    reviewer: &AgentState<ReviewerNeverAsks>,
    event: ReviewEvent,
) -> Result<AgentState<ReviewerNeverAsks>, Refused> {
    match event {
        ReviewEvent::UsageLimitHit { resume } => pause_agent(reviewer, resume),
        ReviewEvent::UsageLimitResumed => resume_agent(reviewer),
        ReviewEvent::UserInputRequested { request } => wait_for_user(reviewer, request),
        ReviewEvent::UserInputResolved { request } => resolve_user_input(reviewer, &request),
        ReviewEvent::Submitted => Err(Refused::InvalidTransition),
    }
}

fn apply_deciding(
    run: &CrewRun,
    round: Round,
    decider: &AgentState<DecisionQuestion>,
    event: DecisionEvent,
) -> Result<CrewWork, Refused> {
    match event {
        DecisionEvent::DeclareDone {
            auto_check,
            blockers,
        } => apply_declare_done(decider, auto_check, blockers),
        DecisionEvent::SendBack { parts } => apply_send_back(run, round, decider, parts),
        DecisionEvent::AskQuestion(question) => {
            apply_decision_question(run.members, round, decider, question)
        }
        DecisionEvent::AskReviewer if can_decide(decider) => {
            Ok(CrewWork::InPhase(Phase::Reviewing {
                round,
                reviewer: AgentState::Running,
            }))
        }
        other @ (DecisionEvent::UsageLimitHit { .. }
        | DecisionEvent::UsageLimitResumed
        | DecisionEvent::UserInputRequested { .. }
        | DecisionEvent::UserInputResolved { .. }
        | DecisionEvent::AskReviewer
        | DecisionEvent::AnswerQuestion) => Ok(CrewWork::InPhase(Phase::DecidingAfterReview {
            round,
            decider: apply_decision_agent(decider, other)?,
        })),
    }
}

fn apply_decision_agent(
    decider: &AgentState<DecisionQuestion>,
    event: DecisionEvent,
) -> Result<AgentState<DecisionQuestion>, Refused> {
    match event {
        DecisionEvent::UsageLimitHit { resume } => pause_agent(decider, resume),
        DecisionEvent::UsageLimitResumed => resume_agent(decider),
        DecisionEvent::UserInputRequested { request } => wait_for_user(decider, request),
        DecisionEvent::UserInputResolved { request } => resolve_user_input(decider, &request),
        DecisionEvent::AnswerQuestion => answer_agent(decider),
        DecisionEvent::AskQuestion(_)
        | DecisionEvent::AskReviewer
        | DecisionEvent::DeclareDone { .. }
        | DecisionEvent::SendBack { .. } => Err(Refused::InvalidTransition),
    }
}

fn apply_decision_question(
    members: CrewMembers,
    round: Round,
    decider: &AgentState<DecisionQuestion>,
    question: DecisionQuestion,
) -> Result<CrewWork, Refused> {
    if matches!(question, DecisionQuestion::DeclareDone)
        && matches!(members, CrewMembers::OrchestratorBuilderAndReviewer)
    {
        return Err(Refused::OnlyInTwoMemberCrew);
    }
    Ok(CrewWork::InPhase(Phase::DecidingAfterReview {
        round,
        decider: ask_agent(decider, question)?,
    }))
}

fn can_decide(decider: &AgentState<DecisionQuestion>) -> bool {
    matches!(
        decider,
        AgentState::Running | AgentState::NeedsYou(DecisionQuestion::DeclareDone)
    )
}

fn apply_declare_done(
    decider: &AgentState<DecisionQuestion>,
    auto_check: AutoCheckStatus,
    blockers: BlockerStatus,
) -> Result<CrewWork, Refused> {
    if !can_decide(decider) {
        return Err(Refused::InvalidTransition);
    }
    if matches!(auto_check, AutoCheckStatus::Failed) {
        return Err(Refused::AutoCheckFailed);
    }
    if matches!(blockers, BlockerStatus::Open(_)) {
        return Err(Refused::OpenBlockers);
    }
    Ok(CrewWork::InPhase(Phase::Landing(
        LandingStep::UpdatingFromMain,
    )))
}

fn apply_send_back(
    run: &CrewRun,
    round: Round,
    decider: &AgentState<DecisionQuestion>,
    parts: NonEmpty<PartRun>,
) -> Result<CrewWork, Refused> {
    if !can_decide(decider) {
        return Err(Refused::InvalidTransition);
    }
    validate_parts(run.max_parallel_builders, &parts)?;
    match round.next() {
        Some(next_round) if next_round.get() <= run.round_limit.get() => {
            Ok(CrewWork::InPhase(Phase::Building {
                round: next_round,
                parts,
            }))
        }
        _ => Ok(CrewWork::PausedByBreaker {
            paused_in: PhaseSnapshot::DecidingAfterReview(round),
            trip: BreakerTrip::RoundLimitReached,
        }),
    }
}

fn apply_landing(step: &LandingStep, event: LandingEvent) -> Result<CrewWork, Refused> {
    match step {
        LandingStep::UpdatingFromMain => apply_updating_from_main(event),
        LandingStep::FixingConflictWithMain(agent) => apply_fixing_conflict(agent, event),
        LandingStep::AskingWhetherToKeepFinishLineTest => apply_keep_test_answer(event),
        LandingStep::FittingFinishLineTestIntoSuite(agent) => apply_fitting_test(agent, event),
    }
}

fn apply_updating_from_main(event: LandingEvent) -> Result<CrewWork, Refused> {
    match event {
        LandingEvent::MainUpdateConflict => Ok(CrewWork::InPhase(Phase::Landing(
            LandingStep::FixingConflictWithMain(AgentState::Running),
        ))),
        LandingEvent::MainUpdateNeedsKeepTestAnswer => Ok(CrewWork::InPhase(Phase::Landing(
            LandingStep::AskingWhetherToKeepFinishLineTest,
        ))),
        LandingEvent::MainUpdateReady => Ok(CrewWork::Finished),
        LandingEvent::UsageLimitHit { .. }
        | LandingEvent::UsageLimitResumed
        | LandingEvent::UserInputRequested { .. }
        | LandingEvent::UserInputResolved { .. }
        | LandingEvent::AskQuestion(_)
        | LandingEvent::AnswerQuestion
        | LandingEvent::ConflictResolved
        | LandingEvent::KeepFinishLineTest
        | LandingEvent::DropFinishLineTest
        | LandingEvent::FinishLineTestFitted => Err(Refused::InvalidTransition),
    }
}

fn apply_fixing_conflict(
    agent: &AgentState<BuilderQuestion>,
    event: LandingEvent,
) -> Result<CrewWork, Refused> {
    let step = match event {
        LandingEvent::ConflictResolved if matches!(agent, AgentState::Running) => {
            LandingStep::UpdatingFromMain
        }
        other @ (LandingEvent::MainUpdateConflict
        | LandingEvent::MainUpdateNeedsKeepTestAnswer
        | LandingEvent::MainUpdateReady
        | LandingEvent::UsageLimitHit { .. }
        | LandingEvent::UsageLimitResumed
        | LandingEvent::UserInputRequested { .. }
        | LandingEvent::UserInputResolved { .. }
        | LandingEvent::AskQuestion(_)
        | LandingEvent::AnswerQuestion
        | LandingEvent::ConflictResolved
        | LandingEvent::KeepFinishLineTest
        | LandingEvent::DropFinishLineTest
        | LandingEvent::FinishLineTestFitted) => {
            LandingStep::FixingConflictWithMain(apply_builder_agent_landing(agent, other)?)
        }
    };
    Ok(CrewWork::InPhase(Phase::Landing(step)))
}

fn apply_keep_test_answer(event: LandingEvent) -> Result<CrewWork, Refused> {
    match event {
        LandingEvent::KeepFinishLineTest => Ok(CrewWork::InPhase(Phase::Landing(
            LandingStep::FittingFinishLineTestIntoSuite(AgentState::Running),
        ))),
        LandingEvent::DropFinishLineTest => Ok(CrewWork::Finished),
        LandingEvent::MainUpdateConflict
        | LandingEvent::MainUpdateNeedsKeepTestAnswer
        | LandingEvent::MainUpdateReady
        | LandingEvent::UsageLimitHit { .. }
        | LandingEvent::UsageLimitResumed
        | LandingEvent::UserInputRequested { .. }
        | LandingEvent::UserInputResolved { .. }
        | LandingEvent::AskQuestion(_)
        | LandingEvent::AnswerQuestion
        | LandingEvent::ConflictResolved
        | LandingEvent::FinishLineTestFitted => Err(Refused::InvalidTransition),
    }
}

fn apply_fitting_test(
    agent: &AgentState<BuilderQuestion>,
    event: LandingEvent,
) -> Result<CrewWork, Refused> {
    match event {
        LandingEvent::FinishLineTestFitted if matches!(agent, AgentState::Running) => {
            Ok(CrewWork::Finished)
        }
        other @ (LandingEvent::MainUpdateConflict
        | LandingEvent::MainUpdateNeedsKeepTestAnswer
        | LandingEvent::MainUpdateReady
        | LandingEvent::UsageLimitHit { .. }
        | LandingEvent::UsageLimitResumed
        | LandingEvent::UserInputRequested { .. }
        | LandingEvent::UserInputResolved { .. }
        | LandingEvent::AskQuestion(_)
        | LandingEvent::AnswerQuestion
        | LandingEvent::ConflictResolved
        | LandingEvent::KeepFinishLineTest
        | LandingEvent::DropFinishLineTest
        | LandingEvent::FinishLineTestFitted) => Ok(CrewWork::InPhase(Phase::Landing(
            LandingStep::FittingFinishLineTestIntoSuite(apply_builder_agent_landing(agent, other)?),
        ))),
    }
}

fn apply_builder_agent_landing(
    agent: &AgentState<BuilderQuestion>,
    event: LandingEvent,
) -> Result<AgentState<BuilderQuestion>, Refused> {
    match event {
        LandingEvent::UsageLimitHit { resume } => pause_agent(agent, resume),
        LandingEvent::UsageLimitResumed => resume_agent(agent),
        LandingEvent::UserInputRequested { request } => wait_for_user(agent, request),
        LandingEvent::UserInputResolved { request } => resolve_user_input(agent, &request),
        LandingEvent::AskQuestion(question) => ask_agent(agent, question),
        LandingEvent::AnswerQuestion => answer_agent(agent),
        LandingEvent::MainUpdateConflict
        | LandingEvent::MainUpdateNeedsKeepTestAnswer
        | LandingEvent::MainUpdateReady
        | LandingEvent::ConflictResolved
        | LandingEvent::KeepFinishLineTest
        | LandingEvent::DropFinishLineTest
        | LandingEvent::FinishLineTestFitted => Err(Refused::InvalidTransition),
    }
}

fn pause_agent<Q: Clone>(
    agent: &AgentState<Q>,
    resume: UsageLimitResume,
) -> Result<AgentState<Q>, Refused> {
    match agent {
        AgentState::Running | AgentState::PausedForUsageLimit { .. } => {
            Ok(AgentState::PausedForUsageLimit { resume })
        }
        AgentState::WaitingForUser(_) | AgentState::NeedsYou(_) => Err(Refused::InvalidTransition),
    }
}

fn resume_agent<Q: Clone>(agent: &AgentState<Q>) -> Result<AgentState<Q>, Refused> {
    match agent {
        AgentState::PausedForUsageLimit { .. } => Ok(AgentState::Running),
        AgentState::Running | AgentState::WaitingForUser(_) | AgentState::NeedsYou(_) => {
            Err(Refused::InvalidTransition)
        }
    }
}

fn wait_for_user<Q>(
    agent: &AgentState<Q>,
    request: UserRequestId,
) -> Result<AgentState<Q>, Refused> {
    match agent {
        AgentState::Running => Ok(AgentState::WaitingForUser(NonEmpty::singleton(request))),
        AgentState::WaitingForUser(pending) => {
            let mut next = pending.clone();
            if !next.contains(&request) {
                next.push(request);
            }
            Ok(AgentState::WaitingForUser(next))
        }
        AgentState::PausedForUsageLimit { .. } | AgentState::NeedsYou(_) => {
            Err(Refused::InvalidTransition)
        }
    }
}

fn resolve_user_input<Q>(
    agent: &AgentState<Q>,
    request: &UserRequestId,
) -> Result<AgentState<Q>, Refused> {
    let AgentState::WaitingForUser(pending) = agent else {
        return Err(Refused::InvalidTransition);
    };
    if !pending.contains(request) {
        return Err(Refused::InvalidTransition);
    }
    let remaining: Vec<UserRequestId> = pending
        .iter()
        .filter(|existing| *existing != request)
        .cloned()
        .collect();
    match NonEmpty::from_vec(remaining) {
        Some(rest) => Ok(AgentState::WaitingForUser(rest)),
        None => Ok(AgentState::Running),
    }
}

fn ask_agent<Q>(agent: &AgentState<Q>, question: Q) -> Result<AgentState<Q>, Refused> {
    match agent {
        AgentState::Running => Ok(AgentState::NeedsYou(question)),
        AgentState::PausedForUsageLimit { .. }
        | AgentState::WaitingForUser(_)
        | AgentState::NeedsYou(_) => Err(Refused::InvalidTransition),
    }
}

fn answer_agent<Q>(agent: &AgentState<Q>) -> Result<AgentState<Q>, Refused> {
    match agent {
        AgentState::NeedsYou(_) => Ok(AgentState::Running),
        AgentState::Running
        | AgentState::PausedForUsageLimit { .. }
        | AgentState::WaitingForUser(_) => Err(Refused::InvalidTransition),
    }
}
