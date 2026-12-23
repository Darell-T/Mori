use std::path::PathBuf;
use std::sync::Arc;

use kratos_crews::findings::Findings;
use kratos_crews::run;
use kratos_crews::run::{EndEvent, LandingEvent, PhaseEvent, Refused, RunEvent};
use kratos_protocol::crews::{
    CrewFeedKind, CrewRole, CrewRules, CrewRun, CrewRunId, CrewWork, PhaseSnapshot, RosterSlotId,
    RunState,
};
use kratos_protocol::{Effort, Permission, Provider, ThreadId, WorkspaceId};
use kratos_store::{NewFeedEntry, StoreError, StoredCrewRun};

use crate::crews::build_step::{run_base_step, run_build_step, run_check_step, run_commit_step};
use crate::crews::contract_change::wait_for_contract_answer;
use crate::crews::decide_step::run_decide_step;
use crate::crews::folders::{BuilderWorktree, CrewFolderError, CrewFolders, RunFolder};
use crate::crews::plan_step::run_plan_step;
use crate::crews::prompts::{RepoRules, RosterMemberSummary};
use crate::crews::review_step::run_review_step;
use crate::crews::setup::prepare_run;
use crate::crews::steps::{CrewStep, StepStart, saved_step};
use crate::crews::tools::{CrewToolRouter, RunToolReceiver, saved_findings};
use crate::crews::turns::RoleSession;
use crate::hub::{FollowError, Hub};
use crate::providers::{ProviderError, Providers};
use crate::store_thread::StoreThread;
use crate::worktrees::{PlaceError, Worktrees};

pub(crate) const CODEX_MCP_WARNING: &str = "Kratos turned off the extra tool servers from your Codex config for this role, though tools added in other Codex settings could still load.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleAssignment {
    pub slot_id: RosterSlotId,
    pub role: CrewRole,
    pub provider: Provider,
    pub model: String,
    pub effort: Effort,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrewLaunchConfig {
    pub workspace_id: WorkspaceId,
    pub project: PathBuf,
    pub title: String,
    pub prompt: String,
    pub crew_branch: String,
    pub permission: Permission,
    pub rules: CrewRules,
    pub orchestrator: RoleAssignment,
    pub builder: RoleAssignment,
    pub reviewer: RoleAssignment,
}

#[derive(Clone)]
pub struct CrewRunContext {
    pub kratos_home: PathBuf,
    pub store: StoreThread,
    pub hub: Hub,
    pub providers: Providers,
    pub worktrees: Arc<Worktrees>,
    pub crew_tools: Arc<CrewToolRouter>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrewRunResult {
    pub run: StoredCrewRun,
    pub builder_worktree: BuilderWorktree,
    pub orchestrator_thread: ThreadId,
    pub builder_thread: ThreadId,
    pub reviewer_thread: ThreadId,
}

#[derive(Debug, thiserror::Error)]
pub enum CrewRunnerError {
    #[error(transparent)]
    Folder(#[from] CrewFolderError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Provider(#[from] ProviderError),
    #[error(transparent)]
    Follow(#[from] FollowError),
    #[error("{0}")]
    Git(String),
    #[error("{0}")]
    Unavailable(String),
    #[error("crew run transition refused: {0}")]
    Refused(#[from] Refused),
    #[error("{0}")]
    Protocol(String),
    #[error("turn failed: {0}")]
    TurnFailed(String),
    #[error("resume the crew first, then answer its question")]
    ResumeFirst,
    #[error("this question is no longer open")]
    QuestionClosed,
    #[error("the crew's {} is still working; stop it first", .0.as_str())]
    AgentBusy(CrewRole),
}

impl From<PlaceError> for CrewRunnerError {
    fn from(error: PlaceError) -> CrewRunnerError {
        CrewRunnerError::Git(error.to_string())
    }
}

pub(super) struct CrewMembersRuntime {
    pub(super) orchestrator: RoleSession,
    pub(super) builder: RoleSession,
    pub(super) reviewer: RoleSession,
}

pub(super) enum SavedPlan {
    Unsaved,
    Saved(String),
}

pub(super) struct CrewSetup {
    pub(super) run_id: CrewRunId,
    pub(super) run_folder: RunFolder,
    pub(super) last_saved_plan: SavedPlan,
    pub(super) base_commit: String,
    pub(super) builder_worktree: BuilderWorktree,
    pub(super) folders: CrewFolders,
    pub(super) rules: RepoRules,
    pub(super) roster: Vec<RosterMemberSummary>,
    pub(super) members: CrewMembersRuntime,
}

pub struct CrewRunner;

impl CrewRunner {
    pub async fn start_and_run(
        ctx: &CrewRunContext,
        config: CrewLaunchConfig,
    ) -> Result<CrewRunResult, CrewRunnerError> {
        let setup = prepare_run(ctx, &config).await?;
        drive(ctx, &config, setup, StepStart::Fresh).await
    }
}

pub(super) async fn drive(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    mut setup: CrewSetup,
    start: StepStart,
) -> Result<CrewRunResult, CrewRunnerError> {
    let mut tool_events = ctx.crew_tools.register_run(setup.run_id.clone());
    let outcome = run_steps(ctx, config, &mut setup, &mut tool_events, start).await;
    ctx.crew_tools.evict_threads(&[
        setup.members.orchestrator.thread_id.clone(),
        setup.members.builder.thread_id.clone(),
        setup.members.reviewer.thread_id.clone(),
    ]);
    let final_run = match outcome {
        Ok(run) => run,
        Err(error) => {
            let _ = stop_stored_run_on_error(ctx, config, &setup.run_id, &error.to_string()).await;
            return Err(error);
        }
    };
    Ok(CrewRunResult {
        run: final_run,
        builder_worktree: setup.builder_worktree,
        orchestrator_thread: setup.members.orchestrator.thread_id,
        builder_thread: setup.members.builder.thread_id,
        reviewer_thread: setup.members.reviewer.thread_id,
    })
}

async fn run_steps(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &mut CrewSetup,
    tool_events: &mut RunToolReceiver,
    mut start: StepStart,
) -> Result<StoredCrewRun, CrewRunnerError> {
    loop {
        match run_step(ctx, config, setup, tool_events, start).await? {
            StepResult::Ok(()) => start = StepStart::Fresh,
            StepResult::Stopped(run) => return Ok(*run),
        }
    }
}

async fn run_step(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &mut CrewSetup,
    tool_events: &mut RunToolReceiver,
    start: StepStart,
) -> Result<StepResult<()>, CrewRunnerError> {
    let (step, place) = saved_step(ctx, &setup.run_id, start).await?;
    match step {
        CrewStep::WritePlan => run_plan_step(ctx, config, setup, place, tool_events).await,
        CrewStep::CheckBase(step) => run_base_step(ctx, config, setup, step).await,
        CrewStep::Build(step) => run_build_step(ctx, config, setup, place, step, tool_events).await,
        CrewStep::Commit(step) => run_commit_step(ctx, config, setup, place.round, step).await,
        CrewStep::Check(step) => run_check_step(ctx, config, setup, place, step).await,
        CrewStep::Review(step) => {
            run_review_step(ctx, config, setup, place, step, tool_events).await
        }
        CrewStep::Decide(step) => {
            run_decide_step(ctx, config, setup, place, step, tool_events).await
        }
        CrewStep::AskAboutContract(question) => {
            wait_for_contract_answer(ctx, &setup.run_id, question.proposal.id).await
        }
        CrewStep::Land => finish_run(ctx, &setup.run_id).await,
    }
}

pub(super) enum StepResult<T> {
    Ok(T),
    Stopped(Box<StoredCrewRun>),
}

pub(super) fn role_for_error(run: &CrewRun) -> CrewRole {
    let snapshot = match &run.state {
        RunState::NoPrYet(work) | RunState::PrOpen { work, .. } => match work {
            CrewWork::InPhase(phase) => phase.snapshot(),
            CrewWork::PausedByRestart { phase } => phase.snapshot(),
            CrewWork::PausedByBreaker { paused_in, .. } => *paused_in,
            CrewWork::Finished => return CrewRole::Orchestrator,
        },
        RunState::WaitingForOtherCrewPr { .. }
        | RunState::PrMerged { .. }
        | RunState::Ended { .. } => return CrewRole::Orchestrator,
    };
    match snapshot {
        PhaseSnapshot::Building(_) => CrewRole::Builder,
        PhaseSnapshot::Reviewing(_) => CrewRole::Reviewer,
        PhaseSnapshot::WritingPlan
        | PhaseSnapshot::CheckingBaseBranch
        | PhaseSnapshot::AutoCheck(_)
        | PhaseSnapshot::DecidingAfterReview(_)
        | PhaseSnapshot::Landing => CrewRole::Orchestrator,
    }
}

async fn stop_stored_run_on_error(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    run_id: &CrewRunId,
    reason: &str,
) -> Result<StoredCrewRun, CrewRunnerError> {
    let lookup = run_id.clone();
    let stored = ctx.store.call(move |store| store.crew_run(&lookup)).await?;
    let role = role_for_error(&stored.run);
    let slot_id = match role {
        CrewRole::Orchestrator => &config.orchestrator.slot_id,
        CrewRole::Builder => &config.builder.slot_id,
        CrewRole::Reviewer => &config.reviewer.slot_id,
    };
    stop_run_on_error(ctx, run_id, slot_id, role, reason).await
}

pub(super) async fn stop_run_on_error(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
    slot_id: &RosterSlotId,
    role: CrewRole,
    reason: &str,
) -> Result<StoredCrewRun, CrewRunnerError> {
    let entry = NewFeedEntry {
        slot_id: slot_id.clone(),
        role,
        kind: CrewFeedKind::RunStopped,
        summary: reason.to_owned(),
    };
    let stop = RunEvent::End(EndEvent::StopOnError);
    transition_with_feed(ctx, run_id, stop, entry).await
}

async fn finish_run(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
) -> Result<StepResult<()>, CrewRunnerError> {
    let finished = transition(
        ctx,
        run_id,
        RunEvent::Phase(PhaseEvent::Landing(LandingEvent::MainUpdateReady)),
    )
    .await?;
    Ok(StepResult::Stopped(Box::new(finished)))
}

pub(super) async fn append_feed_entry(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
    slot_id: &RosterSlotId,
    role: CrewRole,
    kind: CrewFeedKind,
    summary: String,
) -> Result<(), CrewRunnerError> {
    let run_id = run_id.clone();
    let entry = NewFeedEntry {
        slot_id: slot_id.clone(),
        role,
        kind,
        summary,
    };
    ctx.store
        .call(move |store| store.append_crew_feed(&run_id, &entry).map(drop))
        .await?;
    Ok(())
}

pub(super) async fn transition(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
    event: RunEvent,
) -> Result<StoredCrewRun, CrewRunnerError> {
    let run_id = run_id.clone();
    let result = ctx
        .store
        .call(move |store| store.transition_crew_run(&run_id, |run| run::apply(run, event.clone())))
        .await?;
    result.map_err(CrewRunnerError::Refused)
}

pub(super) async fn transition_with_feed(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
    event: RunEvent,
    entry: NewFeedEntry,
) -> Result<StoredCrewRun, CrewRunnerError> {
    let run_id = run_id.clone();
    ctx.store
        .call(move |store| {
            store.transition_crew_run_with_feed(&run_id, &entry, |run| {
                run::apply(run, event.clone())
            })
        })
        .await?
        .map_err(CrewRunnerError::Refused)
}

pub(super) async fn load_findings(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
) -> Result<Findings, StoreError> {
    let lookup = run_id.clone();
    ctx.store
        .call(move |store| saved_findings(store, &lookup))
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::num::NonZeroU8;

    use kratos_crews::run::{BaseBranchEvent, PartEvent, PlanEvent};
    use kratos_protocol::crews::{
        AgentState, BreakerTrip, CrewMembers, PartId, PartState, Phase, Round,
    };

    use crate::crews::agent_waits::SINGLE_PART_ID;
    use crate::crews::build_step::single_part;
    use crate::crews::test_support::{sample_config, seed_run, test_context};

    #[tokio::test]
    async fn stop_stored_run_on_error_credits_orchestrator_during_auto_check() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, worker) = test_context(dir.path());
        let path = dir.path().to_path_buf();
        let (ws_id, run_id) = ctx
            .store
            .call(move |store| seed_run(store, "run-auto-check-err", &path))
            .await;
        let config = sample_config(ws_id, dir.path().to_path_buf(), Provider::Claude);
        let part_id = PartId::new(SINGLE_PART_ID.to_owned());
        transition(
            &ctx,
            &run_id,
            RunEvent::Phase(PhaseEvent::Plan(PlanEvent::Ready)),
        )
        .await
        .unwrap();
        transition(
            &ctx,
            &run_id,
            RunEvent::Phase(PhaseEvent::BaseBranch(BaseBranchEvent::Passed {
                parts: single_part(&config.builder.slot_id, PartState::WaitingForFreeBuilder),
            })),
        )
        .await
        .unwrap();
        transition(
            &ctx,
            &run_id,
            RunEvent::Phase(PhaseEvent::Part {
                part_id: part_id.clone(),
                event: PartEvent::Started,
            }),
        )
        .await
        .unwrap();
        transition(
            &ctx,
            &run_id,
            RunEvent::Phase(PhaseEvent::Part {
                part_id: part_id.clone(),
                event: PartEvent::ReadyForMergeCheck,
            }),
        )
        .await
        .unwrap();
        transition(
            &ctx,
            &run_id,
            RunEvent::Phase(PhaseEvent::Part {
                part_id,
                event: PartEvent::Merged,
            }),
        )
        .await
        .unwrap();

        let stopped =
            stop_stored_run_on_error(&ctx, &config, &run_id, "auto-check failed to start")
                .await
                .unwrap();
        assert_eq!(
            stopped.run.state,
            RunState::Ended {
                ended_in: PhaseSnapshot::AutoCheck(Round::FIRST),
                reason: kratos_protocol::crews::EndReason::StoppedOnError,
            }
        );

        let lookup = run_id.clone();
        let feed = ctx
            .store
            .call(move |store| store.crew_feed(&lookup))
            .await
            .unwrap();
        assert_eq!(feed.len(), 1);
        assert_eq!(feed[0].kind, CrewFeedKind::RunStopped);
        assert_eq!(feed[0].role, CrewRole::Orchestrator);
        assert_eq!(feed[0].slot_id, config.orchestrator.slot_id);
        assert_eq!(feed[0].summary, "auto-check failed to start");

        drop(ctx);
        worker.join().unwrap();
    }

    #[test]
    fn role_for_error_maps_all_phases_and_breaker_snapshots() {
        use kratos_protocol::crews::{BaseBranchCheck, LandingStep};
        let builder_slot = RosterSlotId::new("builder".to_owned());
        let cases = [
            (
                RunState::NoPrYet(CrewWork::InPhase(Phase::WritingPlan(AgentState::Running))),
                CrewRole::Orchestrator,
            ),
            (
                RunState::NoPrYet(CrewWork::InPhase(Phase::CheckingBaseBranch(
                    BaseBranchCheck::TestsRunning,
                ))),
                CrewRole::Orchestrator,
            ),
            (
                RunState::NoPrYet(CrewWork::InPhase(Phase::Building {
                    round: Round::FIRST,
                    parts: single_part(&builder_slot, PartState::WaitingForFreeBuilder),
                })),
                CrewRole::Builder,
            ),
            (
                RunState::NoPrYet(CrewWork::InPhase(Phase::AutoCheck {
                    round: Round::FIRST,
                })),
                CrewRole::Orchestrator,
            ),
            (
                RunState::NoPrYet(CrewWork::InPhase(Phase::Reviewing {
                    round: Round::FIRST,
                    reviewer: AgentState::Running,
                })),
                CrewRole::Reviewer,
            ),
            (
                RunState::NoPrYet(CrewWork::InPhase(Phase::DecidingAfterReview {
                    round: Round::FIRST,
                    decider: AgentState::Running,
                })),
                CrewRole::Orchestrator,
            ),
            (
                RunState::NoPrYet(CrewWork::InPhase(Phase::Landing(
                    LandingStep::UpdatingFromMain,
                ))),
                CrewRole::Orchestrator,
            ),
            (
                RunState::NoPrYet(CrewWork::PausedByBreaker {
                    paused_in: PhaseSnapshot::Reviewing(Round::FIRST),
                    trip: BreakerTrip::RoundLimitReached,
                }),
                CrewRole::Reviewer,
            ),
        ];
        for (state, expected) in cases {
            let mut run =
                CrewRun::start(CrewMembers::OrchestratorBuilderAndReviewer, NonZeroU8::MIN);
            run.state = state;
            assert_eq!(role_for_error(&run), expected);
        }
    }
}
