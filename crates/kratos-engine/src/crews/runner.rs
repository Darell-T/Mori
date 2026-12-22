use std::collections::VecDeque;
use std::num::NonZeroU8;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use kratos_crews::breaker::{RoundFindings, breaker};
use kratos_crews::diff::Diff;
use kratos_crews::findings::Findings;
use kratos_crews::run::{
    self, AutoCheckEvent, AutoCheckStatus, BaseBranchEvent, BlockerStatus, DecisionEvent, EndEvent,
    LandingEvent, PartEvent, PhaseEvent, PlanEvent, Refused, ReviewEvent, RunEvent,
};
use kratos_crews::security_triggers::Changes;
use kratos_process::OwnedChild;
use kratos_protocol::crews::{
    AgentState, BreakerTrip, CrewFeedKind, CrewMembers, CrewRole, CrewRules, CrewRun, CrewRunId,
    CrewWork, DecisionQuestion, NonEmpty, PartId, PartRun, PartState, Phase, PhaseSnapshot,
    ProposalId, RosterSlotId, Round, RoundLimit, RunState, UsageLimitResume, UserRequestId,
};
use kratos_protocol::{
    Approval, ApprovalId, ApprovalRequest, Continuation, ContinuationState, CreateThread, Effort,
    MessageId, MessageInput, MessageOrigin, PauseReason, Permission, Provider, Question,
    QuestionId, RequiredText, Seq, ThreadEventBody, ThreadId, ThreadSettings, Timestamp,
    TurnOutcome, WorkspaceId,
};
use kratos_store::{
    NewCrewCommit, NewCrewMember, NewCrewRun, NewFeedEntry, NewPlace, StoreError, StoredCrewRun,
};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::crews::contract_change::{ContractChange, is_asking};
use crate::crews::disputes::{Disagreement, ask_user_about_deadlock};
use crate::crews::folders::{
    BuilderWorktree, CrewFolderError, CrewFolders, RunFolder, copies_root, validate_segment,
};
use crate::crews::prompts::{self, CheckOutcome, CheckReceipt, RepoRules, RosterMemberSummary};
use crate::crews::steps::{
    BuildStep, CheckStep, CommitStep, CrewStep, DecideStep, ReviewPurpose, ReviewStep, RoleReport,
    StepPlace, StepStart, advance, advance_with_feed, saved_step,
};
use crate::crews::tools::{CrewToolAction, CrewToolRouter, RunToolReceiver, saved_findings};
use crate::hub::{FollowError, Hub};
use crate::providers::{ProviderError, Providers};
use crate::store_thread::StoreThread;
use crate::worktrees::{PlaceError, Worktrees};

const SINGLE_PART_ID: &str = "part-1";
const AUTO_CHECK_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_CHECK_PIPE_BYTES: usize = 64 * 1024;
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

#[derive(Clone, Copy)]
pub(super) enum RoleStarted {
    FirstTurn,
    Active,
}

pub(super) struct RoleSession {
    pub(super) thread_id: ThreadId,
    pub(super) assignment: RoleAssignment,
    pub(super) last_seq: Seq,
    pub(super) started: RoleStarted,
    pub(super) seen_ended_sessions: u32,
}

impl RoleSession {
    pub(super) fn new(thread_id: ThreadId, assignment: RoleAssignment) -> RoleSession {
        RoleSession {
            thread_id,
            assignment,
            last_seq: Seq::BEFORE_FIRST,
            started: RoleStarted::FirstTurn,
            seen_ended_sessions: 0,
        }
    }

    fn mark_active(&mut self) -> RoleStarted {
        let previous = self.started;
        self.started = RoleStarted::Active;
        previous
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ActiveAgentWait {
    Running,
    PausedForUsageLimit(UsageLimitResume),
    WaitingForUser(NonEmpty<UserRequestId>),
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

fn active_agent_wait(run: &CrewRun, phase: TurnPhase) -> ActiveAgentWait {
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

async fn current_agent_wait(turn: &TurnContext<'_>) -> Result<ActiveAgentWait, CrewRunnerError> {
    let run_id = turn.run_id.clone();
    let stored = turn
        .ctx
        .store
        .call(move |store| store.crew_run(&run_id))
        .await?;
    Ok(active_agent_wait(&stored.run, turn.phase))
}

struct ResumeContext<'a> {
    user_prompt: &'a str,
    rules: &'a RepoRules,
    plan_path: &'a Path,
    roster: &'a [RosterMemberSummary],
    round_prompt: &'a str,
}

struct TurnContext<'a> {
    ctx: &'a CrewRunContext,
    run_id: &'a CrewRunId,
    crew_thread_id: &'a ThreadId,
    phase: TurnPhase,
    step_starts_after: Seq,
    resume: ResumeContext<'a>,
}

#[derive(Clone, Copy)]
enum TurnPhase {
    Plan,
    Builder,
    Review,
    Decision,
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

enum StepResult<T> {
    Ok(T),
    Stopped(Box<StoredCrewRun>),
}

struct NudgePlan<'a> {
    prompt: String,
    nudge: &'static str,
    missing_reason: &'a str,
}

async fn run_turn_with_nudge<T>(
    turn: &TurnContext<'_>,
    session: &mut RoleSession,
    plan: NudgePlan<'_>,
    tool_events: &mut RunToolReceiver,
    extract: impl Fn(&[RoleReport]) -> Option<T>,
) -> Result<StepResult<T>, CrewRunnerError> {
    let mut reports = reports_since_step_start(turn, session).await?;
    if let Some(value) = extract(&reports) {
        return Ok(StepResult::Ok(value));
    }
    for text in [plan.prompt, plan.nudge.to_owned()] {
        let actions = run_role_turn(turn, session, text, tool_events).await?;
        reports.extend(actions.into_iter().filter_map(RoleReport::from_action));
        if let Some(value) = extract(&reports) {
            return Ok(StepResult::Ok(value));
        }
    }
    let stopped = stop_run_on_error(
        turn.ctx,
        turn.run_id,
        &session.assignment.slot_id,
        session.assignment.role,
        plan.missing_reason,
    )
    .await?;
    Ok(StepResult::Stopped(Box::new(stopped)))
}

async fn reports_since_step_start(
    turn: &TurnContext<'_>,
    session: &RoleSession,
) -> Result<Vec<RoleReport>, CrewRunnerError> {
    let run_id = turn.run_id.clone();
    let feed = turn
        .ctx
        .store
        .call(move |store| store.crew_feed(&run_id))
        .await?;
    Ok(feed
        .into_iter()
        .filter(|entry| {
            entry.seq > turn.step_starts_after && entry.slot_id == session.assignment.slot_id
        })
        .filter_map(RoleReport::from_feed)
        .collect())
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

async fn stop_run_on_error(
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

fn validate_launch_config(config: &CrewLaunchConfig) -> Result<(), CrewRunnerError> {
    if RequiredText::new(&config.title).is_none() {
        return Err(CrewRunnerError::Protocol(
            "crew title must not be blank".to_owned(),
        ));
    }
    if RequiredText::new(&config.prompt).is_none() {
        return Err(CrewRunnerError::Protocol(
            "crew prompt must not be blank".to_owned(),
        ));
    }
    if RequiredText::new(&config.crew_branch).is_none() {
        return Err(CrewRunnerError::Protocol(
            "crew branch must not be blank".to_owned(),
        ));
    }
    let roles = [&config.orchestrator, &config.builder, &config.reviewer];
    for role in roles {
        validate_segment("slot id", role.slot_id.as_str())?;
        if RequiredText::new(&role.model).is_none() {
            return Err(CrewRunnerError::Protocol(
                "role model must not be blank".to_owned(),
            ));
        }
    }
    let [orch, builder, reviewer] = roles;
    if orch.slot_id == builder.slot_id
        || orch.slot_id == reviewer.slot_id
        || builder.slot_id == reviewer.slot_id
    {
        return Err(CrewRunnerError::Protocol(
            "crew role slot ids must be distinct".to_owned(),
        ));
    }
    Ok(())
}

struct CreatedWorktree {
    id: kratos_protocol::WorktreeId,
    branch: String,
}

#[derive(Default)]
struct PartialSetup {
    worktree: Option<CreatedWorktree>,
    member_threads: Vec<ThreadId>,
}

async fn cleanup_partial_setup(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
    run_dir: &Path,
    project: &Path,
    base_commit: &str,
    partial: PartialSetup,
) {
    let delete_id = run_id.clone();
    let _ = ctx
        .store
        .call(move |store| store.delete_crew_run(&delete_id))
        .await;
    for thread_id in partial.member_threads {
        let _ = ctx.hub.write(thread_id, |write| write.archive()).await;
    }
    if let Some(created) = partial.worktree {
        ctx.worktrees.clean_up_unused(&ctx.store, created.id).await;
        let _ = ctx
            .worktrees
            .delete_unmoved_branch(project, &created.branch, base_commit)
            .await;
    }
    for role in [CrewRole::Orchestrator, CrewRole::Reviewer] {
        let copy = crate::crews::role_copy_dir(&ctx.kratos_home, run_id, role);
        let _ = ctx.worktrees.remove_detached_copy(project, &copy).await;
    }
    let _ = std::fs::remove_dir_all(run_dir);
    let _ = std::fs::remove_dir_all(copies_root(&ctx.kratos_home, run_id));
}

async fn prepare_run(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
) -> Result<CrewSetup, CrewRunnerError> {
    validate_launch_config(config)?;
    ctx.worktrees
        .ensure_branch_free(&config.project, &config.crew_branch)
        .await?;
    let base_commit = ctx.worktrees.head_commit(&config.project).await?;
    let repository = ctx.worktrees.shared_dir(&config.project).await?;
    let run_id = CrewRunId::new(uuid::Uuid::new_v4().to_string());
    let folders = CrewFolders::new(
        ctx.kratos_home.clone(),
        run_id.clone(),
        config.project.clone(),
    )?;
    let run_folder = folders.ensure_run_folder()?;
    let stored_run =
        match create_run_record(ctx, config, run_id, &base_commit, run_folder.dir()).await {
            Ok(stored) => stored,
            Err(error) => {
                let _ = std::fs::remove_dir_all(run_folder.dir());
                return Err(error);
            }
        };
    let (builder_worktree, members) = populate_run_resources(
        ctx,
        config,
        &stored_run.id,
        &folders,
        &repository,
        &base_commit,
        run_folder.dir(),
    )
    .await?;
    let roster = vec![
        roster_summary(&config.orchestrator),
        roster_summary(&config.builder),
        roster_summary(&config.reviewer),
    ];
    Ok(CrewSetup {
        run_id: stored_run.id,
        run_folder,
        last_saved_plan: SavedPlan::Unsaved,
        base_commit,
        builder_worktree,
        folders,
        rules: RepoRules::load(&config.project),
        roster,
        members,
    })
}

async fn populate_run_resources(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    run_id: &CrewRunId,
    folders: &CrewFolders,
    repository: &str,
    base_commit: &str,
    run_dir: &Path,
) -> Result<(BuilderWorktree, CrewMembersRuntime), CrewRunnerError> {
    let mut partial = PartialSetup::default();
    let result = populate_run_resources_inner(
        ctx,
        config,
        run_id,
        folders,
        repository,
        base_commit,
        &mut partial,
    )
    .await;
    if result.is_err() {
        cleanup_partial_setup(ctx, run_id, run_dir, &config.project, base_commit, partial).await;
    }
    result
}

async fn populate_run_resources_inner(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    run_id: &CrewRunId,
    folders: &CrewFolders,
    repository: &str,
    base_commit: &str,
    partial: &mut PartialSetup,
) -> Result<(BuilderWorktree, CrewMembersRuntime), CrewRunnerError> {
    let (builder_worktree, orch_path, rev_path) =
        prepare_copies(ctx, config, folders, base_commit, partial).await?;
    let members = create_all_members(
        ctx,
        config,
        run_id,
        repository,
        &orch_path,
        &builder_worktree.worktree_id,
        &rev_path,
        partial,
    )
    .await?;
    record_codex_warning_if_needed(&ctx.store, run_id, config).await?;
    Ok((builder_worktree, members))
}

async fn prepare_copies(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    folders: &CrewFolders,
    base_commit: &str,
    partial: &mut PartialSetup,
) -> Result<(BuilderWorktree, PathBuf, PathBuf), CrewRunnerError> {
    let mut builder_worktree = folders
        .prepare_builder(
            &ctx.worktrees,
            &ctx.store,
            &config.builder.slot_id,
            &config.crew_branch,
        )
        .await?;
    let created = partial.worktree.insert(CreatedWorktree {
        id: builder_worktree.worktree_id.clone(),
        branch: builder_worktree.branch.clone(),
    });
    if builder_worktree.branch != config.crew_branch {
        ctx.worktrees
            .rename_branch(&builder_worktree.path, &config.crew_branch)
            .await?;
        created.branch.clone_from(&config.crew_branch);
        let wt_id = builder_worktree.worktree_id.clone();
        let branch = config.crew_branch.clone();
        ctx.store
            .call(move |store| store.update_worktree_branch(&wt_id, &branch))
            .await?;
        builder_worktree.branch = config.crew_branch.clone();
    }
    let orch_copy = folders
        .sync_orchestrator_copy(&ctx.worktrees, &config.crew_branch)
        .await?;
    let rev_copy = folders
        .sync_reviewer_copy(&ctx.worktrees, base_commit)
        .await?;
    Ok((builder_worktree, orch_copy.path, rev_copy.path))
}

#[expect(
    clippy::too_many_arguments,
    reason = "member setup threads run context, copy paths, and partial cleanup tracker"
)]
async fn create_all_members(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    run_id: &CrewRunId,
    repository: &str,
    orch_path: &Path,
    builder_worktree_id: &kratos_protocol::WorktreeId,
    rev_path: &Path,
    partial: &mut PartialSetup,
) -> Result<CrewMembersRuntime, CrewRunnerError> {
    let orch_thread = create_member_thread(
        ctx,
        config,
        run_id,
        &config.orchestrator,
        NewPlace::Borrowed(kratos_store::Checkout {
            path: path_text(orch_path),
            branch: None,
            repository: repository.to_owned(),
        }),
        partial,
    )
    .await?;
    let builder_thread = create_member_thread(
        ctx,
        config,
        run_id,
        &config.builder,
        NewPlace::Created(builder_worktree_id.clone()),
        partial,
    )
    .await?;
    let rev_thread = create_member_thread(
        ctx,
        config,
        run_id,
        &config.reviewer,
        NewPlace::Borrowed(kratos_store::Checkout {
            path: path_text(rev_path),
            branch: None,
            repository: repository.to_owned(),
        }),
        partial,
    )
    .await?;
    Ok(CrewMembersRuntime {
        orchestrator: RoleSession::new(orch_thread, config.orchestrator.clone()),
        builder: RoleSession::new(builder_thread, config.builder.clone()),
        reviewer: RoleSession::new(rev_thread, config.reviewer.clone()),
    })
}

async fn create_run_record(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    run_id: CrewRunId,
    base_commit: &str,
    run_dir: &Path,
) -> Result<StoredCrewRun, CrewRunnerError> {
    let new_run = NewCrewRun {
        id: run_id,
        workspace_id: config.workspace_id.clone(),
        title: config.title.clone(),
        prompt: config.prompt.clone(),
        crew_branch: config.crew_branch.clone(),
        base_commit: base_commit.to_owned(),
        run_dir: path_text(run_dir),
        run: CrewRun::start_with_rules(
            CrewMembers::OrchestratorBuilderAndReviewer,
            NonZeroU8::MIN,
            config.rules.clone(),
        ),
    };
    Ok(ctx
        .store
        .call(move |store| store.create_crew_run(&new_run))
        .await?)
}

async fn create_member_thread(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    run_id: &CrewRunId,
    assignment: &RoleAssignment,
    place: NewPlace,
    partial: &mut PartialSetup,
) -> Result<ThreadId, CrewRunnerError> {
    let title = RequiredText::new(&format!("{} ({})", config.title, assignment.role.as_str()))
        .ok_or_else(|| {
            CrewRunnerError::Protocol("crew thread title must not be blank".to_owned())
        })?;
    let model = RequiredText::new(&assignment.model)
        .ok_or_else(|| CrewRunnerError::Protocol("role model must not be blank".to_owned()))?;
    let request = CreateThread {
        workspace_id: config.workspace_id.clone(),
        title,
        provider: assignment.provider,
        settings: Some(ThreadSettings {
            model: Some(model),
            permission: config.permission,
            plan_mode: false,
            effort: Some(assignment.effort),
            ..ThreadSettings::default()
        }),
        place: None,
    };
    let thread = ctx
        .store
        .call(move |store| store.create_thread(&request, &place))
        .await?;
    partial.member_threads.push(thread.id.clone());
    let member = NewCrewMember {
        slot_id: assignment.slot_id.clone(),
        role: assignment.role,
        thread_id: thread.id.clone(),
    };
    let run_id = run_id.clone();
    ctx.store
        .call(move |store| store.add_crew_member(&run_id, &member).map(drop))
        .await?;
    Ok(thread.id)
}

async fn record_codex_warning_if_needed(
    store: &StoreThread,
    run_id: &CrewRunId,
    config: &CrewLaunchConfig,
) -> Result<(), CrewRunnerError> {
    let entries: Vec<NewFeedEntry> = [&config.orchestrator, &config.builder, &config.reviewer]
        .into_iter()
        .filter(|assignment| assignment.provider == Provider::Codex)
        .map(|assignment| NewFeedEntry {
            slot_id: assignment.slot_id.clone(),
            role: assignment.role,
            kind: CrewFeedKind::McpIsolationWarning,
            summary: CODEX_MCP_WARNING.to_owned(),
        })
        .collect();
    if entries.is_empty() {
        return Ok(());
    }
    let run_id = run_id.clone();
    store
        .call(move |store| {
            for entry in &entries {
                store.append_crew_feed(&run_id, entry)?;
            }
            Ok::<_, StoreError>(())
        })
        .await?;
    Ok(())
}

async fn run_plan_step(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &mut CrewSetup,
    place: StepPlace,
    tool_events: &mut RunToolReceiver,
) -> Result<StepResult<()>, CrewRunnerError> {
    let plan_path = setup.run_folder.plan_path();
    let round_prompt = place
        .start
        .round_prompt("Begin by writing the plan.".to_owned());
    let prompt = role_turn_text(
        &mut setup.members.orchestrator,
        CrewRole::Orchestrator,
        &config.prompt,
        &setup.rules,
        &plan_path,
        &setup.roster,
        round_prompt.clone(),
    );
    let crew_thread_id = setup.members.orchestrator.thread_id.clone();
    let turn = TurnContext {
        ctx,
        run_id: &setup.run_id,
        crew_thread_id: &crew_thread_id,
        phase: TurnPhase::Plan,
        step_starts_after: place.starts_after,
        resume: ResumeContext {
            user_prompt: &config.prompt,
            rules: &setup.rules,
            plan_path: &plan_path,
            roster: &setup.roster,
            round_prompt: &round_prompt,
        },
    };
    let plan = NudgePlan {
        prompt,
        nudge: "Call `set_contract` (if not already called) and `dispatch_builder` now.",
        missing_reason: "Orchestrator finished without calling set_contract and dispatch_builder.",
    };
    let (test_command, instructions) = match run_turn_with_nudge(
        &turn,
        &mut setup.members.orchestrator,
        plan,
        tool_events,
        extract_plan_reports,
    )
    .await?
    {
        StepResult::Ok(pair) => pair,
        StepResult::Stopped(run) => return Ok(StepResult::Stopped(run)),
    };
    save_plan_if_changed(ctx, setup).await?;
    advance(
        ctx,
        &setup.run_id,
        [
            RunEvent::Phase(PhaseEvent::Plan(PlanEvent::Ready)),
            RunEvent::Phase(PhaseEvent::BaseBranch(BaseBranchEvent::Passed {
                parts: single_part(&config.builder.slot_id, PartState::WaitingForFreeBuilder),
            })),
        ],
        CrewStep::Build(BuildStep {
            test_command,
            instructions,
            failed_checks: 0,
        }),
    )
    .await?;
    Ok(StepResult::Ok(()))
}

fn extract_plan_reports(reports: &[RoleReport]) -> Option<(String, String)> {
    let test_command = reports.iter().rev().find_map(|report| match report {
        RoleReport::TestCommand(command) => Some(command.clone()),
        RoleReport::BuilderInstructions(_)
        | RoleReport::Ready(_)
        | RoleReport::Review(_)
        | RoleReport::SendBack(_)
        | RoleReport::Disputed
        | RoleReport::Done
        | RoleReport::ContractChangeAsked => None,
    })?;
    let instructions = reports.iter().rev().find_map(|report| match report {
        RoleReport::BuilderInstructions(instructions) => Some(instructions.clone()),
        RoleReport::TestCommand(_)
        | RoleReport::ContractChangeAsked
        | RoleReport::Ready(_)
        | RoleReport::Review(_)
        | RoleReport::SendBack(_)
        | RoleReport::Disputed
        | RoleReport::Done => None,
    })?;
    Some((test_command, instructions))
}

async fn run_check_step(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    place: StepPlace,
    step: CheckStep,
) -> Result<StepResult<()>, CrewRunnerError> {
    let round = place.round;
    if place.start == StepStart::AfterRestart {
        let message = format!(
            "round {}: changes made while the crew was paused",
            round.get()
        );
        commit_round(ctx, config, setup, round, &message).await?;
    }
    let receipt = run_auto_check(&setup.builder_worktree, &step.test_command).await?;
    match receipt.outcome {
        CheckOutcome::Passed => {
            advance(
                ctx,
                &setup.run_id,
                [RunEvent::Phase(PhaseEvent::AutoCheck(
                    AutoCheckEvent::Passed,
                ))],
                CrewStep::Review(ReviewStep {
                    test_command: step.test_command,
                    receipt,
                    purpose: ReviewPurpose::NewWork,
                }),
            )
            .await?;
            Ok(StepResult::Ok(()))
        }
        CheckOutcome::Failed { .. } | CheckOutcome::TimedOut => {
            handle_auto_check_failure(ctx, config, setup, round, step, &receipt).await
        }
    }
}

async fn handle_auto_check_failure(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    round: Round,
    step: CheckStep,
    receipt: &CheckReceipt,
) -> Result<StepResult<()>, CrewRunnerError> {
    let failed_checks = step.failed_checks.saturating_add(1);
    if failed_checks >= config.rules.failed_checks_before_asking.get() {
        let builder_said = last_ready_summary(ctx, &setup.run_id).await?;
        let entry = NewFeedEntry {
            slot_id: config.builder.slot_id.clone(),
            role: CrewRole::Builder,
            kind: CrewFeedKind::BreakerTripped,
            summary: format!(
                "Stopped at round {} after {failed_checks} failed auto-checks. The Builder's last report: {builder_said}",
                round.get(),
            ),
        };
        let paused = transition_with_feed(
            ctx,
            &setup.run_id,
            RunEvent::BreakerTripped(BreakerTrip::TooManyCheckFailures),
            entry,
        )
        .await?;
        return Ok(StepResult::Stopped(Box::new(paused)));
    }
    advance(
        ctx,
        &setup.run_id,
        [RunEvent::Phase(PhaseEvent::AutoCheck(
            AutoCheckEvent::Failed {
                parts: single_part(&config.builder.slot_id, PartState::WaitingForFreeBuilder),
            },
        ))],
        CrewStep::Build(BuildStep {
            test_command: step.test_command,
            instructions: prompts::failed_check_instructions(receipt),
            failed_checks,
        }),
    )
    .await?;
    Ok(StepResult::Ok(()))
}

async fn start_waiting_builder(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
) -> Result<(), CrewRunnerError> {
    let lookup = run_id.clone();
    let stored = ctx.store.call(move |store| store.crew_run(&lookup)).await?;
    if is_builder_waiting(&stored.run) {
        transition(
            ctx,
            run_id,
            RunEvent::Phase(PhaseEvent::Part {
                part_id: PartId::new(SINGLE_PART_ID.to_owned()),
                event: PartEvent::Started,
            }),
        )
        .await?;
    }
    Ok(())
}

fn is_builder_waiting(run: &CrewRun) -> bool {
    let (RunState::NoPrYet(CrewWork::InPhase(Phase::Building { parts, .. }))
    | RunState::PrOpen {
        work: CrewWork::InPhase(Phase::Building { parts, .. }),
        ..
    }) = &run.state
    else {
        return false;
    };
    parts
        .iter()
        .any(|part| matches!(part.state, PartState::WaitingForFreeBuilder))
}

async fn run_build_step(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &mut CrewSetup,
    place: StepPlace,
    step: BuildStep,
    tool_events: &mut RunToolReceiver,
) -> Result<StepResult<()>, CrewRunnerError> {
    start_waiting_builder(ctx, &setup.run_id).await?;
    sync_role_session(ctx, &mut setup.members.builder).await?;
    let plan = read_plan_or_last_saved(&setup.run_folder, &setup.last_saved_plan)?;
    let plan_path = setup.run_folder.plan_path();
    let findings = load_findings(ctx, &setup.run_id).await?;
    let round_prompt = place.start.round_prompt(prompts::builder_round_prompt(
        place.round,
        prompts::BuilderPlace {
            folder: &setup.builder_worktree.path,
            base_commit: &setup.base_commit,
        },
        &plan,
        &step.instructions,
        &findings,
    ));
    let text = role_turn_text(
        &mut setup.members.builder,
        CrewRole::Builder,
        &config.prompt,
        &setup.rules,
        &plan_path,
        &setup.roster,
        round_prompt.clone(),
    );
    let crew_thread_id = setup.members.orchestrator.thread_id.clone();
    let turn = TurnContext {
        ctx,
        run_id: &setup.run_id,
        crew_thread_id: &crew_thread_id,
        phase: TurnPhase::Builder,
        step_starts_after: place.starts_after,
        resume: ResumeContext {
            user_prompt: &config.prompt,
            rules: &setup.rules,
            plan_path: &plan_path,
            roster: &setup.roster,
            round_prompt: &round_prompt,
        },
    };
    let nudge = NudgePlan {
        prompt: text,
        nudge: "Call `ready` now with a short summary of your work.",
        missing_reason: "Builder finished without calling ready.",
    };
    let summary = match run_turn_with_nudge(
        &turn,
        &mut setup.members.builder,
        nudge,
        tool_events,
        extract_ready_summary,
    )
    .await?
    {
        StepResult::Ok(summary) => summary,
        StepResult::Stopped(run) => return Ok(StepResult::Stopped(run)),
    };
    advance(
        ctx,
        &setup.run_id,
        [RunEvent::Phase(PhaseEvent::Part {
            part_id: PartId::new(SINGLE_PART_ID.to_owned()),
            event: PartEvent::ReadyForMergeCheck,
        })],
        CrewStep::Commit(CommitStep {
            test_command: step.test_command,
            summary,
            failed_checks: step.failed_checks,
        }),
    )
    .await?;
    Ok(StepResult::Ok(()))
}

fn extract_ready_summary(reports: &[RoleReport]) -> Option<String> {
    reports.iter().rev().find_map(|report| match report {
        RoleReport::Ready(summary) => Some(summary.clone()),
        RoleReport::TestCommand(_)
        | RoleReport::ContractChangeAsked
        | RoleReport::BuilderInstructions(_)
        | RoleReport::Review(_)
        | RoleReport::SendBack(_)
        | RoleReport::Disputed
        | RoleReport::Done => None,
    })
}

async fn run_commit_step(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    round: Round,
    step: CommitStep,
) -> Result<StepResult<()>, CrewRunnerError> {
    let message = format!("round {}: {}", round.get(), step.summary);
    commit_round(ctx, config, setup, round, &message).await?;
    advance(
        ctx,
        &setup.run_id,
        [RunEvent::Phase(PhaseEvent::Part {
            part_id: PartId::new(SINGLE_PART_ID.to_owned()),
            event: PartEvent::Merged,
        })],
        CrewStep::Check(CheckStep {
            test_command: step.test_command,
            failed_checks: step.failed_checks,
        }),
    )
    .await?;
    Ok(StepResult::Ok(()))
}

async fn commit_round(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    round: Round,
    message: &str,
) -> Result<(), CrewRunnerError> {
    let commit_sha = ctx
        .worktrees
        .commit_all_if_dirty(&setup.builder_worktree.path, message)
        .await?;
    let run_id = setup.run_id.clone();
    let commit = NewCrewCommit {
        round,
        commit_sha,
        slot_id: config.builder.slot_id.clone(),
        role: CrewRole::Builder,
        thread_id: setup.members.builder.thread_id.clone(),
    };
    ctx.store
        .call(move |store| store.record_crew_commit(&run_id, &commit).map(drop))
        .await?;
    setup
        .folders
        .sync_orchestrator_copy(&ctx.worktrees, &config.crew_branch)
        .await?;
    Ok(())
}

async fn run_review_step(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &mut CrewSetup,
    place: StepPlace,
    step: ReviewStep,
    tool_events: &mut RunToolReceiver,
) -> Result<StepResult<()>, CrewRunnerError> {
    let plan_path = setup.run_folder.plan_path();
    let (text, round_prompt) =
        build_reviewer_prompt(ctx, config, setup, place, &step, &plan_path).await?;
    let crew_thread_id = setup.members.orchestrator.thread_id.clone();
    let turn = TurnContext {
        ctx,
        run_id: &setup.run_id,
        crew_thread_id: &crew_thread_id,
        phase: TurnPhase::Review,
        step_starts_after: place.starts_after,
        resume: ResumeContext {
            user_prompt: &config.prompt,
            rules: &setup.rules,
            plan_path: &plan_path,
            roster: &setup.roster,
            round_prompt: &round_prompt,
        },
    };
    let nudge = NudgePlan {
        prompt: text,
        nudge: "Call `submit_review` now with your findings, any resolved finding IDs, and an answer for each disputed blocker.",
        missing_reason: "Reviewer finished without calling submit_review.",
    };
    let outcome = run_turn_with_nudge(
        &turn,
        &mut setup.members.reviewer,
        nudge,
        tool_events,
        extract_review_summary,
    )
    .await?;
    let summary = match outcome {
        StepResult::Ok(summary) => summary,
        StepResult::Stopped(run) => return Ok(StepResult::Stopped(run)),
    };
    advance(
        ctx,
        &setup.run_id,
        [RunEvent::Phase(PhaseEvent::Review(ReviewEvent::Submitted))],
        CrewStep::Decide(DecideStep {
            test_command: step.test_command,
            receipt: step.receipt,
            review_summary: summary,
            contract_change: ContractChange::NotAsked,
        }),
    )
    .await?;
    Ok(StepResult::Ok(()))
}

struct RoundCommits {
    before: String,
    current: String,
}

async fn round_commits(
    ctx: &CrewRunContext,
    setup: &CrewSetup,
    round: Round,
) -> Result<RoundCommits, CrewRunnerError> {
    let lookup = setup.run_id.clone();
    let commits = ctx
        .store
        .call(move |store| store.crew_commits(&lookup))
        .await?;
    let current = commits
        .iter()
        .find(|commit| commit.round == round)
        .map(|commit| commit.commit_sha.clone())
        .ok_or_else(|| {
            CrewRunnerError::Protocol(format!("round {} has no saved commit", round.get()))
        })?;
    let before = commits
        .iter()
        .rfind(|commit| commit.round < round)
        .map_or_else(
            || setup.base_commit.clone(),
            |commit| commit.commit_sha.clone(),
        );
    Ok(RoundCommits { before, current })
}

async fn build_reviewer_prompt(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &mut CrewSetup,
    place: StepPlace,
    step: &ReviewStep,
    plan_path: &Path,
) -> Result<(String, String), CrewRunnerError> {
    let commits = round_commits(ctx, setup, place.round).await?;
    setup
        .folders
        .sync_reviewer_copy(&ctx.worktrees, &commits.current)
        .await?;
    let findings = load_findings(ctx, &setup.run_id).await?;
    let round_prompt = match step.purpose {
        ReviewPurpose::NewWork => {
            new_work_prompt(ctx, config, setup, place.round, step, (&commits, &findings)).await?
        }
        ReviewPurpose::AnswerDisputes => {
            prompts::dispute_round_prompt(place.round, &setup.base_commit, &findings)
        }
    };
    let round_prompt = place.start.round_prompt(round_prompt);
    sync_role_session(ctx, &mut setup.members.reviewer).await?;
    let full = role_turn_text(
        &mut setup.members.reviewer,
        CrewRole::Reviewer,
        &config.prompt,
        &setup.rules,
        plan_path,
        &setup.roster,
        round_prompt.clone(),
    );
    Ok((full, round_prompt))
}

async fn new_work_prompt(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    round: Round,
    step: &ReviewStep,
    (commits, findings): (&RoundCommits, &Findings),
) -> Result<String, CrewRunnerError> {
    let folder = &setup.builder_worktree.path;
    let worktrees = &ctx.worktrees;
    let diff = worktrees
        .diff_range(folder, &commits.before, &commits.current)
        .await?;
    let whole_diff = worktrees
        .diff_range(folder, &setup.base_commit, &commits.current)
        .await?;
    let plan = read_plan_or_last_saved(&setup.run_folder, &setup.last_saved_plan)?;
    let review_md = std::fs::read_to_string(config.project.join("REVIEW.md")).ok();
    let changes = Changes {
        this_round: Diff::parse(&diff),
        whole_change: Diff::parse(&whole_diff),
    };
    let look = config.rules.security_look;
    let security = prompts::security_section(look, review_md.as_deref(), &changes);
    Ok(prompts::reviewer_round_prompt(
        round,
        &config.prompt,
        &plan,
        &step.receipt,
        prompts::DiffContext {
            base_commit: &setup.base_commit,
            label: &diff_range_label(round),
            text: &diff,
        },
        findings,
        &security,
    ))
}

fn extract_review_summary(reports: &[RoleReport]) -> Option<String> {
    reports.iter().rev().find_map(|report| match report {
        RoleReport::Review(summary) => Some(summary.clone()),
        RoleReport::TestCommand(_)
        | RoleReport::ContractChangeAsked
        | RoleReport::BuilderInstructions(_)
        | RoleReport::Ready(_)
        | RoleReport::SendBack(_)
        | RoleReport::Disputed
        | RoleReport::Done => None,
    })
}

enum DecisionOutcome {
    Done,
    AskContractChange,
    AskReviewer,
    SendBack(String),
}

async fn run_decide_step(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &mut CrewSetup,
    place: StepPlace,
    step: DecideStep,
    tool_events: &mut RunToolReceiver,
) -> Result<StepResult<()>, CrewRunnerError> {
    let slot = &config.orchestrator.slot_id;
    match ask_user_about_deadlock(ctx, &setup.run_id, slot).await? {
        Disagreement::WaitsForUser(waiting) => Ok(StepResult::Stopped(waiting)),
        Disagreement::None => run_deciding_turn(ctx, config, setup, place, step, tool_events).await,
    }
}

async fn run_deciding_turn(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &mut CrewSetup,
    place: StepPlace,
    step: DecideStep,
    tool_events: &mut RunToolReceiver,
) -> Result<StepResult<()>, CrewRunnerError> {
    refresh_roster(ctx, &setup.run_id, &mut setup.roster).await?;
    sync_role_session(ctx, &mut setup.members.orchestrator).await?;
    let findings = load_findings(ctx, &setup.run_id).await?;
    let builder_report = last_ready_summary(ctx, &setup.run_id).await?;
    let round_prompt = place
        .start
        .round_prompt(prompts::orchestrator_after_review_prompt(
            place.round,
            &step.receipt,
            &builder_report,
            &step.review_summary,
            &findings,
            &setup.roster,
        ));
    let round_prompt = step.contract_change.round_prompt(round_prompt);
    let plan_path = setup.run_folder.plan_path();
    let prompt = role_turn_text(
        &mut setup.members.orchestrator,
        CrewRole::Orchestrator,
        &config.prompt,
        &setup.rules,
        &plan_path,
        &setup.roster,
        round_prompt.clone(),
    );
    let nudge_text = if findings.open_blockers().is_empty() {
        "Call `declare_done` or `send_back` now."
    } else {
        "Blockers are still open, so `declare_done` cannot be accepted. Call `send_back` now with feedback, or `dispute_finding` if a blocker is wrong."
    };
    let crew_thread_id = setup.members.orchestrator.thread_id.clone();
    let turn = TurnContext {
        ctx,
        run_id: &setup.run_id,
        crew_thread_id: &crew_thread_id,
        phase: TurnPhase::Decision,
        step_starts_after: place.starts_after,
        resume: ResumeContext {
            user_prompt: &config.prompt,
            rules: &setup.rules,
            plan_path: &plan_path,
            roster: &setup.roster,
            round_prompt: &round_prompt,
        },
    };
    let nudge = NudgePlan {
        prompt,
        nudge: nudge_text,
        missing_reason: "Orchestrator finished without calling declare_done or send_back.",
    };
    let result = run_turn_with_nudge(
        &turn,
        &mut setup.members.orchestrator,
        nudge,
        tool_events,
        extract_decision_choice,
    )
    .await?;
    save_plan_if_changed(ctx, setup).await?;
    let choice = match result {
        StepResult::Ok(choice) => choice,
        StepResult::Stopped(run) => return Ok(StepResult::Stopped(run)),
    };
    apply_decision_choice(ctx, config, setup, (place.round, step), choice).await
}

async fn save_plan_if_changed(
    ctx: &CrewRunContext,
    setup: &mut CrewSetup,
) -> Result<(), CrewRunnerError> {
    save_plan_file_if_changed(
        &ctx.store,
        &setup.run_id,
        &setup.run_folder,
        &mut setup.last_saved_plan,
    )
    .await
}

fn read_plan_or_last_saved(
    run_folder: &RunFolder,
    last_saved_plan: &SavedPlan,
) -> Result<String, CrewRunnerError> {
    match run_folder.read_plan() {
        Ok(plan) => Ok(plan),
        Err(CrewFolderError::NotPlainFile { .. }) => Ok(saved_plan_text(last_saved_plan)),
        Err(CrewFolderError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            Ok(saved_plan_text(last_saved_plan))
        }
        Err(error) => Err(CrewRunnerError::Folder(error)),
    }
}

fn saved_plan_text(last_saved_plan: &SavedPlan) -> String {
    match last_saved_plan {
        SavedPlan::Saved(text) => text.clone(),
        SavedPlan::Unsaved => String::new(),
    }
}

async fn save_plan_file_if_changed(
    store: &StoreThread,
    run_id: &CrewRunId,
    run_folder: &RunFolder,
    last_saved_plan: &mut SavedPlan,
) -> Result<(), CrewRunnerError> {
    let plan = match run_folder.read_plan() {
        Ok(plan) => plan,
        Err(CrewFolderError::NotPlainFile { .. }) => return Ok(()),
        Err(CrewFolderError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            return Ok(());
        }
        Err(error) => return Err(CrewRunnerError::Folder(error)),
    };
    if matches!(last_saved_plan, SavedPlan::Saved(previous) if previous == &plan) {
        return Ok(());
    }
    let run_id = run_id.clone();
    let markdown = plan.clone();
    store
        .call(move |store| store.record_plan_version(&run_id, &markdown).map(drop))
        .await?;
    *last_saved_plan = SavedPlan::Saved(plan);
    Ok(())
}

fn extract_decision_choice(reports: &[RoleReport]) -> Option<DecisionOutcome> {
    let asked = reports.iter().rev().find_map(|report| {
        matches!(report, RoleReport::ContractChangeAsked)
            .then_some(DecisionOutcome::AskContractChange)
    });
    let decided = asked.or_else(|| {
        reports.iter().rev().find_map(|report| match report {
            RoleReport::Done => Some(DecisionOutcome::Done),
            RoleReport::SendBack(feedback) => Some(DecisionOutcome::SendBack(feedback.clone())),
            RoleReport::TestCommand(_)
            | RoleReport::BuilderInstructions(_)
            | RoleReport::ContractChangeAsked
            | RoleReport::Ready(_)
            | RoleReport::Disputed
            | RoleReport::Review(_) => None,
        })
    });
    decided.or_else(|| {
        reports
            .contains(&RoleReport::Disputed)
            .then_some(DecisionOutcome::AskReviewer)
    })
}

async fn apply_decision_choice(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    (round, step): (Round, DecideStep),
    choice: DecisionOutcome,
) -> Result<StepResult<()>, CrewRunnerError> {
    let findings = load_findings(ctx, &setup.run_id).await?;
    let (decision, next) = match choice {
        DecisionOutcome::Done => (
            decided(DecisionEvent::DeclareDone {
                auto_check: AutoCheckStatus::Passed,
                blockers: NonEmpty::from_vec(findings.open_blockers())
                    .map_or(BlockerStatus::NoneOpen, BlockerStatus::Open),
            }),
            CrewStep::Land,
        ),
        DecisionOutcome::AskContractChange => return Ok(StepResult::Ok(())),
        DecisionOutcome::AskReviewer => (
            decided(DecisionEvent::AskReviewer),
            CrewStep::Review(ReviewStep {
                test_command: step.test_command,
                receipt: step.receipt,
                purpose: ReviewPurpose::AnswerDisputes,
            }),
        ),
        DecisionOutcome::SendBack(feedback) => (
            send_back_or_stop(config, &findings, round),
            CrewStep::Build(BuildStep {
                test_command: step.test_command,
                instructions: feedback,
                failed_checks: 0,
            }),
        ),
    };
    let slot_id = config.orchestrator.slot_id.clone();
    let stop_entry = move |run: &CrewRun| {
        breaker_trip(run).map(|trip| NewFeedEntry {
            slot_id,
            role: CrewRole::Orchestrator,
            kind: CrewFeedKind::BreakerTripped,
            summary: why_stopped(trip, run.round_limit),
        })
    };
    let advanced = advance_with_feed(ctx, &setup.run_id, [decision], next, stop_entry).await;
    let stored = match advanced {
        Err(CrewRunnerError::Refused(Refused::OpenBlockers)) => {
            let stopped = stop_run_on_error(
                ctx,
                &setup.run_id,
                &config.orchestrator.slot_id,
                CrewRole::Orchestrator,
                "Orchestrator tried to declare done while a blocker remained open.",
            )
            .await?;
            return Ok(StepResult::Stopped(Box::new(stopped)));
        }
        advanced => advanced?,
    };
    Ok(match breaker_trip(&stored.run) {
        Some(_) => StepResult::Stopped(Box::new(stored)),
        None => StepResult::Ok(()),
    })
}

fn decided(event: DecisionEvent) -> RunEvent {
    RunEvent::Phase(PhaseEvent::Decision(event))
}

fn send_back_or_stop(config: &CrewLaunchConfig, findings: &Findings, round: Round) -> RunEvent {
    let rounds = RoundFindings::history(findings, round);
    match breaker(&config.rules.stop_early_when, &rounds) {
        Some(trip) => RunEvent::BreakerTripped(trip),
        None => decided(DecisionEvent::SendBack {
            parts: single_part(&config.builder.slot_id, PartState::WaitingForFreeBuilder),
        }),
    }
}

fn why_stopped(trip: BreakerTrip, limit: RoundLimit) -> String {
    let why = match trip {
        BreakerTrip::RoundLimitReached => {
            return format!("Stopped after reaching the {}-round limit.", limit.get());
        }
        BreakerTrip::BlockersIncreased => "the last round left more blockers than before",
        BreakerTrip::BlockerSurvivedTwoRounds => {
            "a blocker is still open after two tries to fix it"
        }
        BreakerTrip::NoBlockerResolved => "the last round fixed none of the blockers",
        BreakerTrip::TooManyWatchTriggers => "the Builder needed help too often",
        BreakerTrip::TooManyCheckFailures => "the checks failed too often",
    };
    format!("Stopped because {why}.")
}

async fn wait_for_contract_answer(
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

fn breaker_trip(run: &CrewRun) -> Option<BreakerTrip> {
    match &run.state {
        RunState::NoPrYet(CrewWork::PausedByBreaker { trip, .. })
        | RunState::PrOpen {
            work: CrewWork::PausedByBreaker { trip, .. },
            ..
        } => Some(*trip),
        RunState::NoPrYet(_)
        | RunState::PrOpen { .. }
        | RunState::WaitingForOtherCrewPr { .. }
        | RunState::PrMerged { .. }
        | RunState::Ended { .. } => None,
    }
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

async fn run_auto_check(
    worktree: &BuilderWorktree,
    command: &str,
) -> Result<CheckReceipt, CrewRunnerError> {
    run_auto_check_with_timeout(worktree, command, AUTO_CHECK_TIMEOUT).await
}

async fn run_auto_check_with_timeout(
    worktree: &BuilderWorktree,
    command: &str,
    timeout: Duration,
) -> Result<CheckReceipt, CrewRunnerError> {
    let mut cmd = shell_command(command);
    cmd.current_dir(&worktree.path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in worktree.build_env() {
        cmd.env(key, value);
    }
    let mut child = OwnedChild::spawn(cmd).map_err(|error| {
        CrewRunnerError::Protocol(format!("auto-check failed to start: {error}"))
    })?;
    let stdout = child.take_stdout();
    let stderr = child.take_stderr();
    let run = async {
        let out = read_pipe(stdout);
        let err = read_pipe(stderr);
        let status = child.wait();
        tokio::join!(out, err, status)
    };
    let Ok((stdout_bytes, stderr_bytes, status_result)) = tokio::time::timeout(timeout, run).await
    else {
        let _ = child.end_tree();
        return Ok(CheckReceipt {
            command: command.to_owned(),
            outcome: CheckOutcome::TimedOut,
            output: format!("Auto-check timed out after {} seconds.", timeout.as_secs()),
        });
    };
    let status = status_result.map_err(|error| {
        CrewRunnerError::Protocol(format!("auto-check failed to complete: {error}"))
    })?;
    let mut combined = String::from_utf8_lossy(&stdout_bytes).into_owned();
    let stderr_text = String::from_utf8_lossy(&stderr_bytes);
    if !stderr_text.is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&stderr_text);
    }
    let outcome = if status.success() {
        CheckOutcome::Passed
    } else {
        CheckOutcome::Failed {
            exit_code: status.code(),
        }
    };
    Ok(CheckReceipt {
        command: command.to_owned(),
        outcome,
        output: combined,
    })
}

#[cfg(windows)]
fn shell_command(command: &str) -> Command {
    let mut c = Command::new("cmd");
    c.raw_arg("/S")
        .raw_arg("/C")
        .raw_arg(format!("\"{command}\""));
    c
}

#[cfg(not(windows))]
fn shell_command(command: &str) -> Command {
    let mut c = Command::new("sh");
    c.args(["-c", command]);
    c
}

async fn read_pipe<R: tokio::io::AsyncRead + Unpin>(pipe: Option<R>) -> Vec<u8> {
    let Some(mut pipe) = pipe else {
        return Vec::new();
    };
    let mut tail: VecDeque<u8> = VecDeque::new();
    let mut chunk = vec![0u8; 8192];
    loop {
        match pipe.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => append_bounded_tail(&mut tail, &chunk[..read], MAX_CHECK_PIPE_BYTES),
        }
    }
    tail.into_iter().collect()
}

fn append_bounded_tail(tail: &mut VecDeque<u8>, chunk: &[u8], limit: usize) {
    if chunk.len() >= limit {
        tail.clear();
        tail.extend(&chunk[chunk.len() - limit..]);
        return;
    }
    let overflow = tail.len().saturating_add(chunk.len()).saturating_sub(limit);
    tail.drain(..overflow);
    tail.extend(chunk);
}

async fn run_role_turn(
    turn: &TurnContext<'_>,
    session: &mut RoleSession,
    text: String,
    tool_events: &mut RunToolReceiver,
) -> Result<Vec<CrewToolAction>, CrewRunnerError> {
    let mut events = turn
        .ctx
        .hub
        .follow(session.thread_id.clone(), session.last_seq)
        .await?;
    send_role_message(turn.ctx, session, &text).await?;
    let mut actions = Vec::new();
    while let Some(page) = events.next().await {
        let page = page?;
        for event in page {
            session.last_seq = event.seq;
            if let Some(done) =
                handle_turn_event(turn, session, event.event, tool_events, &mut actions).await?
            {
                return Ok(done);
            }
        }
    }
    Err(CrewRunnerError::TurnFailed(format!(
        "{} event stream closed",
        session.assignment.role.as_str()
    )))
}

async fn handle_turn_event(
    turn: &TurnContext<'_>,
    session: &mut RoleSession,
    body: ThreadEventBody,
    tool_events: &mut RunToolReceiver,
    actions: &mut Vec<CrewToolAction>,
) -> Result<Option<Vec<CrewToolAction>>, CrewRunnerError> {
    drain_tool_events(tool_events, &session.thread_id, actions);
    if handle_user_input_event(turn, session, &body).await? {
        return Ok(None);
    }
    if let ThreadEventBody::TurnCompleted { outcome, .. } = body {
        drain_tool_events(tool_events, &session.thread_id, actions);
        return handle_turn_completed(turn, session, outcome, actions).await;
    }
    handle_lifecycle_event(turn, session, body).await?;
    Ok(None)
}

async fn handle_lifecycle_event(
    turn: &TurnContext<'_>,
    session: &mut RoleSession,
    body: ThreadEventBody,
) -> Result<(), CrewRunnerError> {
    match body {
        ThreadEventBody::ThreadPaused { reason } => handle_thread_paused(turn, reason).await,
        ThreadEventBody::ContinuationChanged { continuation } => {
            handle_continuation_changed(turn, session, continuation).await
        }
        ThreadEventBody::ThreadResumed => handle_thread_resumed(turn, session).await,
        ThreadEventBody::ThreadArchived => Err(CrewRunnerError::TurnFailed(format!(
            "{} thread was archived",
            session.assignment.role.as_str()
        ))),
        ThreadEventBody::TurnStarted { .. } => resume_after_limit_if_needed(turn).await,
        ThreadEventBody::HandedOff { .. } => sync_role_session(turn.ctx, session).await,
        ThreadEventBody::UserMessage { .. }
        | ThreadEventBody::MessageQueued { .. }
        | ThreadEventBody::MessageStatusChanged { .. }
        | ThreadEventBody::ItemCompleted { .. }
        | ThreadEventBody::TurnCompleted { .. }
        | ThreadEventBody::ApprovalRequested { .. }
        | ThreadEventBody::ApprovalDecided { .. }
        | ThreadEventBody::ApprovalClosed { .. }
        | ThreadEventBody::QuestionAsked { .. }
        | ThreadEventBody::QuestionAnswered { .. }
        | ThreadEventBody::QuestionClosed { .. }
        | ThreadEventBody::SettingsChanged { .. }
        | ThreadEventBody::ProviderError { .. }
        | ThreadEventBody::ProviderSession { .. }
        | ThreadEventBody::CrewApprovalRequested { .. }
        | ThreadEventBody::CrewApprovalResolved { .. }
        | ThreadEventBody::CrewQuestionAsked { .. }
        | ThreadEventBody::CrewQuestionResolved { .. }
        | ThreadEventBody::CrewContinuationChanged { .. } => Ok(()),
    }
}

async fn resume_after_limit_if_needed(turn: &TurnContext<'_>) -> Result<(), CrewRunnerError> {
    let wait = current_agent_wait(turn).await?;
    if matches!(wait, ActiveAgentWait::PausedForUsageLimit(_)) {
        transition(turn.ctx, turn.run_id, limit_resumed_event(turn.phase)).await?;
    }
    Ok(())
}

async fn handle_continuation_changed(
    turn: &TurnContext<'_>,
    session: &RoleSession,
    continuation: Continuation,
) -> Result<(), CrewRunnerError> {
    apply_continuation_state(turn, session, &continuation).await?;
    surface_continuation_on_crew(turn, session, continuation).await
}

async fn apply_continuation_state(
    turn: &TurnContext<'_>,
    session: &RoleSession,
    continuation: &Continuation,
) -> Result<(), CrewRunnerError> {
    match &continuation.state {
        ContinuationState::Scheduled => {
            transition(
                turn.ctx,
                turn.run_id,
                limit_hit_event(
                    turn.phase,
                    UsageLimitResume::from_reset_time(continuation.resets_at.clone()),
                ),
            )
            .await?;
        }
        ContinuationState::AwaitingUser { why } => {
            record_continuation_awaiting_user(turn, session, continuation.id.clone(), why).await?;
        }
        ContinuationState::Cancelled { reason } => {
            record_continuation_cancelled(turn, session, &continuation.id, reason).await?;
        }
        ContinuationState::Sent { .. } => {}
    }
    Ok(())
}

async fn record_continuation_awaiting_user(
    turn: &TurnContext<'_>,
    session: &RoleSession,
    continuation_id: kratos_protocol::ContinuationId,
    why: &str,
) -> Result<(), CrewRunnerError> {
    transition(
        turn.ctx,
        turn.run_id,
        limit_hit_event(turn.phase, UsageLimitResume::NeedsYou(continuation_id)),
    )
    .await?;
    append_feed_entry(
        turn.ctx,
        turn.run_id,
        &session.assignment.slot_id,
        session.assignment.role,
        CrewFeedKind::UsageLimitWaiting,
        format!(
            "{} usage limit needs user: {why}",
            session.assignment.role.as_str()
        ),
    )
    .await
}

async fn record_continuation_cancelled(
    turn: &TurnContext<'_>,
    session: &RoleSession,
    continuation_id: &kratos_protocol::ContinuationId,
    reason: &str,
) -> Result<(), CrewRunnerError> {
    if matches!(
        current_agent_wait(turn).await?,
        ActiveAgentWait::PausedForUsageLimit(UsageLimitResume::NeedsYou(ref id))
            if id == continuation_id
    ) {
        transition(turn.ctx, turn.run_id, limit_resumed_event(turn.phase)).await?;
    }
    append_feed_entry(
        turn.ctx,
        turn.run_id,
        &session.assignment.slot_id,
        session.assignment.role,
        CrewFeedKind::UsageLimitCancelled,
        format!(
            "{} usage limit continuation cancelled: {reason}",
            session.assignment.role.as_str()
        ),
    )
    .await
}

fn has_pending_request(wait: &ActiveAgentWait, request: &UserRequestId) -> bool {
    matches!(wait, ActiveAgentWait::WaitingForUser(pending) if pending.contains(request))
}

async fn surface_continuation_on_crew(
    turn: &TurnContext<'_>,
    session: &RoleSession,
    continuation: Continuation,
) -> Result<(), CrewRunnerError> {
    if session.thread_id == *turn.crew_thread_id {
        return Ok(());
    }
    let event = ThreadEventBody::CrewContinuationChanged {
        run_id: turn.run_id.clone(),
        role: session.assignment.role,
        slot_id: session.assignment.slot_id.clone(),
        thread_id: session.thread_id.clone(),
        continuation: Box::new(continuation),
    };
    turn.ctx
        .hub
        .append(turn.crew_thread_id.clone(), event)
        .await?;
    Ok(())
}

async fn handle_thread_resumed(
    turn: &TurnContext<'_>,
    session: &mut RoleSession,
) -> Result<(), CrewRunnerError> {
    let wait = current_agent_wait(turn).await?;
    if matches!(wait, ActiveAgentWait::WaitingForUser(_))
        || !role_needs_resume_kick(turn.ctx, &session.thread_id).await?
    {
        return Ok(());
    }
    sync_role_session(turn.ctx, session).await?;
    if matches!(wait, ActiveAgentWait::PausedForUsageLimit(_)) {
        transition(turn.ctx, turn.run_id, limit_resumed_event(turn.phase)).await?;
    }
    let text = build_resume_text(turn, session).await?;
    send_role_message(turn.ctx, session, &text).await
}

async fn role_needs_resume_kick(
    ctx: &CrewRunContext,
    thread_id: &ThreadId,
) -> Result<bool, CrewRunnerError> {
    let lookup = thread_id.clone();
    ctx.store
        .call(move |store| {
            let thread = store.provider_thread(&lookup)?;
            let pending = store.pending_messages(&lookup)?;
            Ok::<_, StoreError>(thread.lifecycle.running_turn().is_none() && pending.is_empty())
        })
        .await
        .map_err(Into::into)
}

async fn build_resume_text(
    turn: &TurnContext<'_>,
    session: &mut RoleSession,
) -> Result<String, CrewRunnerError> {
    if !matches!(session.started, RoleStarted::FirstTurn) {
        return Ok("Continue the task.".to_owned());
    }
    let mut roster = turn.resume.roster.to_vec();
    if session.assignment.role == CrewRole::Orchestrator {
        refresh_roster(turn.ctx, turn.run_id, &mut roster).await?;
    }
    Ok(role_turn_text(
        session,
        session.assignment.role,
        turn.resume.user_prompt,
        turn.resume.rules,
        turn.resume.plan_path,
        &roster,
        turn.resume.round_prompt.to_owned(),
    ))
}

async fn handle_user_input_event(
    turn: &TurnContext<'_>,
    session: &RoleSession,
    body: &ThreadEventBody,
) -> Result<bool, CrewRunnerError> {
    match body {
        ThreadEventBody::ApprovalRequested { approval } => {
            handle_approval_requested(turn, session, approval.clone()).await?;
        }
        ThreadEventBody::ApprovalDecided { approval_id, .. }
        | ThreadEventBody::ApprovalClosed { approval_id, .. } => {
            handle_approval_resolved(turn, session, approval_id.clone()).await?;
        }
        ThreadEventBody::QuestionAsked { question } => {
            handle_question_asked(turn, session, question.clone()).await?;
        }
        ThreadEventBody::QuestionAnswered { question_id }
        | ThreadEventBody::QuestionClosed { question_id, .. } => {
            handle_question_resolved(turn, session, question_id.clone()).await?;
        }
        ThreadEventBody::UserMessage { .. }
        | ThreadEventBody::MessageQueued { .. }
        | ThreadEventBody::MessageStatusChanged { .. }
        | ThreadEventBody::TurnStarted { .. }
        | ThreadEventBody::ItemCompleted { .. }
        | ThreadEventBody::TurnCompleted { .. }
        | ThreadEventBody::ThreadPaused { .. }
        | ThreadEventBody::ThreadResumed
        | ThreadEventBody::ThreadArchived
        | ThreadEventBody::SettingsChanged { .. }
        | ThreadEventBody::ProviderError { .. }
        | ThreadEventBody::ContinuationChanged { .. }
        | ThreadEventBody::ProviderSession { .. }
        | ThreadEventBody::HandedOff { .. }
        | ThreadEventBody::CrewApprovalRequested { .. }
        | ThreadEventBody::CrewApprovalResolved { .. }
        | ThreadEventBody::CrewQuestionAsked { .. }
        | ThreadEventBody::CrewQuestionResolved { .. }
        | ThreadEventBody::CrewContinuationChanged { .. } => return Ok(false),
    }
    Ok(true)
}

fn requested_action(request: &ApprovalRequest) -> String {
    match request {
        ApprovalRequest::Command { command, .. } => format!("run `{}`", first_line(command)),
        ApprovalRequest::FileChanges { changes, .. } => {
            let paths: Vec<&str> = changes.iter().map(|change| change.path.as_str()).collect();
            format!("change {}", paths.join(", "))
        }
        ApprovalRequest::Permissions {
            reason: Some(reason),
            ..
        } => format!("use {}", first_line(reason)),
        ApprovalRequest::Permissions { reason: None, .. } => "use extra access".to_owned(),
    }
}

fn first_line(text: &str) -> String {
    const SHOWN_CHARS: usize = 160;
    let line = text.lines().next().unwrap_or_default();
    let shown: String = line.chars().take(SHOWN_CHARS).collect();
    if shown.len() < text.trim_end().len() {
        format!("{shown}…")
    } else {
        shown
    }
}

async fn last_ready_summary(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
) -> Result<String, CrewRunnerError> {
    let run_id = run_id.clone();
    let feed = ctx
        .store
        .call(move |store| store.crew_feed(&run_id))
        .await?;
    Ok(feed
        .into_iter()
        .rfind(|entry| entry.kind == CrewFeedKind::Ready)
        .map(|entry| entry.summary)
        .unwrap_or_default())
}

async fn handle_approval_requested(
    turn: &TurnContext<'_>,
    session: &RoleSession,
    approval: Approval,
) -> Result<(), CrewRunnerError> {
    let approval_id = approval.id.clone();
    let request = UserRequestId::Approval(approval_id.clone());
    let summary = format!(
        "The {} asks to {}.",
        session.assignment.role.as_str(),
        requested_action(&approval.request)
    );
    let event = ThreadEventBody::CrewApprovalRequested {
        run_id: turn.run_id.clone(),
        role: session.assignment.role,
        slot_id: session.assignment.slot_id.clone(),
        thread_id: session.thread_id.clone(),
        approval: Box::new(approval),
    };
    record_user_input_requested(
        turn,
        session,
        request,
        CrewFeedKind::ApprovalRequested,
        summary,
        event,
    )
    .await
}

async fn handle_approval_resolved(
    turn: &TurnContext<'_>,
    session: &RoleSession,
    approval_id: ApprovalId,
) -> Result<(), CrewRunnerError> {
    let request = UserRequestId::Approval(approval_id.clone());
    let summary = format!(
        "The {}'s request is settled.",
        session.assignment.role.as_str()
    );
    let event = ThreadEventBody::CrewApprovalResolved {
        run_id: turn.run_id.clone(),
        role: session.assignment.role,
        slot_id: session.assignment.slot_id.clone(),
        thread_id: session.thread_id.clone(),
        approval_id,
    };
    record_user_input_resolved(
        turn,
        session,
        request,
        CrewFeedKind::ApprovalResolved,
        summary,
        event,
    )
    .await
}

async fn handle_question_asked(
    turn: &TurnContext<'_>,
    session: &RoleSession,
    question: Question,
) -> Result<(), CrewRunnerError> {
    let question_id = question.id.clone();
    let request = UserRequestId::Question(question_id.clone());
    let summary = format!(
        "The {} asks: {}",
        session.assignment.role.as_str(),
        question
            .items
            .iter()
            .map(|item| item.question.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    );
    let event = ThreadEventBody::CrewQuestionAsked {
        run_id: turn.run_id.clone(),
        role: session.assignment.role,
        slot_id: session.assignment.slot_id.clone(),
        thread_id: session.thread_id.clone(),
        question: Box::new(question),
    };
    record_user_input_requested(
        turn,
        session,
        request,
        CrewFeedKind::QuestionAsked,
        summary,
        event,
    )
    .await
}

async fn handle_question_resolved(
    turn: &TurnContext<'_>,
    session: &RoleSession,
    question_id: QuestionId,
) -> Result<(), CrewRunnerError> {
    let request = UserRequestId::Question(question_id.clone());
    let summary = format!(
        "The {}'s question is settled.",
        session.assignment.role.as_str()
    );
    let event = ThreadEventBody::CrewQuestionResolved {
        run_id: turn.run_id.clone(),
        role: session.assignment.role,
        slot_id: session.assignment.slot_id.clone(),
        thread_id: session.thread_id.clone(),
        question_id,
    };
    record_user_input_resolved(
        turn,
        session,
        request,
        CrewFeedKind::QuestionResolved,
        summary,
        event,
    )
    .await
}

async fn record_user_input_requested(
    turn: &TurnContext<'_>,
    session: &RoleSession,
    request: UserRequestId,
    kind: CrewFeedKind,
    summary: String,
    event: ThreadEventBody,
) -> Result<(), CrewRunnerError> {
    transition(
        turn.ctx,
        turn.run_id,
        user_input_requested_event(turn.phase, request),
    )
    .await?;
    append_feed_entry(
        turn.ctx,
        turn.run_id,
        &session.assignment.slot_id,
        session.assignment.role,
        kind,
        summary,
    )
    .await?;
    if session.thread_id != *turn.crew_thread_id {
        turn.ctx
            .hub
            .append(turn.crew_thread_id.clone(), event)
            .await?;
    }
    Ok(())
}

async fn record_user_input_resolved(
    turn: &TurnContext<'_>,
    session: &RoleSession,
    request: UserRequestId,
    kind: CrewFeedKind,
    summary: String,
    event: ThreadEventBody,
) -> Result<(), CrewRunnerError> {
    if has_pending_request(&current_agent_wait(turn).await?, &request) {
        transition(
            turn.ctx,
            turn.run_id,
            user_input_resolved_event(turn.phase, request),
        )
        .await?;
    }
    append_feed_entry(
        turn.ctx,
        turn.run_id,
        &session.assignment.slot_id,
        session.assignment.role,
        kind,
        summary,
    )
    .await?;
    if session.thread_id != *turn.crew_thread_id {
        turn.ctx
            .hub
            .append(turn.crew_thread_id.clone(), event)
            .await?;
    }
    Ok(())
}

async fn append_feed_entry(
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

async fn handle_thread_paused(
    turn: &TurnContext<'_>,
    reason: PauseReason,
) -> Result<(), CrewRunnerError> {
    let PauseReason::UsageLimit { resets_at, .. } = reason else {
        return Err(CrewRunnerError::TurnFailed(format!(
            "thread paused: {reason:?}"
        )));
    };
    if matches!(current_agent_wait(turn).await?, ActiveAgentWait::Running) {
        transition(
            turn.ctx,
            turn.run_id,
            limit_hit_event(turn.phase, UsageLimitResume::from_reset_time(resets_at)),
        )
        .await?;
    }
    Ok(())
}

enum LimitPause {
    None,
    UsageLimit(Option<Timestamp>),
}

async fn handle_turn_completed(
    turn: &TurnContext<'_>,
    session: &RoleSession,
    outcome: TurnOutcome,
    actions: &[CrewToolAction],
) -> Result<Option<Vec<CrewToolAction>>, CrewRunnerError> {
    match current_agent_wait(turn).await? {
        ActiveAgentWait::PausedForUsageLimit(_) => return Ok(None),
        ActiveAgentWait::WaitingForUser(pending) => {
            drain_unclosed_user_requests(turn, session, pending).await?;
        }
        ActiveAgentWait::Running => {}
    }
    if matches!(outcome, TurnOutcome::Completed) {
        return Ok(Some(actions.to_vec()));
    }
    if let LimitPause::UsageLimit(resets_at) =
        paused_for_usage_limit(turn.ctx, &session.thread_id).await?
    {
        transition(
            turn.ctx,
            turn.run_id,
            limit_hit_event(turn.phase, UsageLimitResume::from_reset_time(resets_at)),
        )
        .await?;
        return Ok(None);
    }
    Err(CrewRunnerError::TurnFailed(format!("{outcome:?}")))
}

async fn drain_unclosed_user_requests(
    turn: &TurnContext<'_>,
    session: &RoleSession,
    pending: NonEmpty<UserRequestId>,
) -> Result<(), CrewRunnerError> {
    for request in pending.into_vec() {
        transition(
            turn.ctx,
            turn.run_id,
            user_input_resolved_event(turn.phase, request.clone()),
        )
        .await?;
        emit_resolved_request_on_crew(turn, session, request).await?;
    }
    Ok(())
}

async fn emit_resolved_request_on_crew(
    turn: &TurnContext<'_>,
    session: &RoleSession,
    request: UserRequestId,
) -> Result<(), CrewRunnerError> {
    if session.thread_id == *turn.crew_thread_id {
        return Ok(());
    }
    let event = resolved_request_event(
        turn.run_id,
        session.assignment.role,
        &session.assignment.slot_id,
        &session.thread_id,
        request,
    );
    turn.ctx
        .hub
        .append(turn.crew_thread_id.clone(), event)
        .await?;
    Ok(())
}

pub(super) fn resolved_request_event(
    run_id: &CrewRunId,
    role: CrewRole,
    slot_id: &RosterSlotId,
    thread_id: &ThreadId,
    request: UserRequestId,
) -> ThreadEventBody {
    match request {
        UserRequestId::Approval(approval_id) => ThreadEventBody::CrewApprovalResolved {
            run_id: run_id.clone(),
            role,
            slot_id: slot_id.clone(),
            thread_id: thread_id.clone(),
            approval_id,
        },
        UserRequestId::Question(question_id) => ThreadEventBody::CrewQuestionResolved {
            run_id: run_id.clone(),
            role,
            slot_id: slot_id.clone(),
            thread_id: thread_id.clone(),
            question_id,
        },
    }
}

async fn paused_for_usage_limit(
    ctx: &CrewRunContext,
    thread_id: &ThreadId,
) -> Result<LimitPause, CrewRunnerError> {
    let lookup = thread_id.clone();
    let stored = ctx
        .store
        .call(move |store| store.provider_thread(&lookup))
        .await?;
    match stored.lifecycle.pause_reason() {
        Some(PauseReason::UsageLimit { resets_at, .. }) => {
            Ok(LimitPause::UsageLimit(resets_at.clone()))
        }
        Some(
            PauseReason::TurnFailed { .. }
            | PauseReason::TimedOut { .. }
            | PauseReason::Interrupted
            | PauseReason::Refused { .. }
            | PauseReason::DeliveryUncertain { .. }
            | PauseReason::Unavailable { .. },
        )
        | None => Ok(LimitPause::None),
    }
}

fn drain_tool_events(
    receiver: &mut RunToolReceiver,
    thread_id: &ThreadId,
    actions: &mut Vec<CrewToolAction>,
) {
    while let Ok(event) = receiver.try_recv() {
        if event.thread_id == *thread_id {
            actions.push(event.action);
        }
    }
}

fn limit_hit_event(phase: TurnPhase, resume: UsageLimitResume) -> RunEvent {
    let phase_event = match phase {
        TurnPhase::Plan => PhaseEvent::Plan(PlanEvent::UsageLimitHit { resume }),
        TurnPhase::Builder => PhaseEvent::Part {
            part_id: PartId::new(SINGLE_PART_ID.to_owned()),
            event: PartEvent::UsageLimitHit { resume },
        },
        TurnPhase::Review => PhaseEvent::Review(ReviewEvent::UsageLimitHit { resume }),
        TurnPhase::Decision => PhaseEvent::Decision(DecisionEvent::UsageLimitHit { resume }),
    };
    RunEvent::Phase(phase_event)
}

fn limit_resumed_event(phase: TurnPhase) -> RunEvent {
    let phase_event = match phase {
        TurnPhase::Plan => PhaseEvent::Plan(PlanEvent::UsageLimitResumed),
        TurnPhase::Builder => PhaseEvent::Part {
            part_id: PartId::new(SINGLE_PART_ID.to_owned()),
            event: PartEvent::UsageLimitResumed,
        },
        TurnPhase::Review => PhaseEvent::Review(ReviewEvent::UsageLimitResumed),
        TurnPhase::Decision => PhaseEvent::Decision(DecisionEvent::UsageLimitResumed),
    };
    RunEvent::Phase(phase_event)
}

fn user_input_requested_event(phase: TurnPhase, request: UserRequestId) -> RunEvent {
    let phase_event = match phase {
        TurnPhase::Plan => PhaseEvent::Plan(PlanEvent::UserInputRequested { request }),
        TurnPhase::Builder => PhaseEvent::Part {
            part_id: PartId::new(SINGLE_PART_ID.to_owned()),
            event: PartEvent::UserInputRequested { request },
        },
        TurnPhase::Review => PhaseEvent::Review(ReviewEvent::UserInputRequested { request }),
        TurnPhase::Decision => PhaseEvent::Decision(DecisionEvent::UserInputRequested { request }),
    };
    RunEvent::Phase(phase_event)
}

fn user_input_resolved_event(phase: TurnPhase, request: UserRequestId) -> RunEvent {
    let phase_event = match phase {
        TurnPhase::Plan => PhaseEvent::Plan(PlanEvent::UserInputResolved { request }),
        TurnPhase::Builder => PhaseEvent::Part {
            part_id: PartId::new(SINGLE_PART_ID.to_owned()),
            event: PartEvent::UserInputResolved { request },
        },
        TurnPhase::Review => PhaseEvent::Review(ReviewEvent::UserInputResolved { request }),
        TurnPhase::Decision => PhaseEvent::Decision(DecisionEvent::UserInputResolved { request }),
    };
    RunEvent::Phase(phase_event)
}

async fn transition(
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

async fn load_findings(ctx: &CrewRunContext, run_id: &CrewRunId) -> Result<Findings, StoreError> {
    let lookup = run_id.clone();
    ctx.store
        .call(move |store| saved_findings(store, &lookup))
        .await
}

fn single_part(builder_slot: &RosterSlotId, state: PartState) -> NonEmpty<PartRun> {
    NonEmpty::singleton(PartRun {
        part_id: PartId::new(SINGLE_PART_ID.to_owned()),
        builder: builder_slot.clone(),
        state,
    })
}

pub(super) fn roster_summary(assignment: &RoleAssignment) -> RosterMemberSummary {
    RosterMemberSummary {
        slot_id: assignment.slot_id.clone(),
        role: assignment.role,
        provider: assignment.provider,
        model: assignment.model.clone(),
        effort: assignment.effort,
    }
}

pub(super) fn role_runtime_from_thread(
    thread: &kratos_store::ProviderThread,
    role: CrewRole,
) -> Result<(Provider, String, Effort), CrewRunnerError> {
    let model = thread
        .settings
        .model
        .as_ref()
        .map(|model| model.as_str().to_owned())
        .ok_or_else(|| {
            CrewRunnerError::Protocol(format!("{} thread is missing a model", role.as_str()))
        })?;
    let effort = thread.settings.effort.ok_or_else(|| {
        CrewRunnerError::Protocol(format!("{} thread is missing an effort", role.as_str()))
    })?;
    Ok((thread.thread.provider, model, effort))
}

async fn sync_role_session(
    ctx: &CrewRunContext,
    session: &mut RoleSession,
) -> Result<(), CrewRunnerError> {
    let lookup = session.thread_id.clone();
    let thread = ctx
        .store
        .call(move |store| store.provider_thread(&lookup))
        .await?;
    let (provider, model, effort) = role_runtime_from_thread(&thread, session.assignment.role)?;
    if thread.ended_sessions != session.seen_ended_sessions {
        session.started = RoleStarted::FirstTurn;
        session.seen_ended_sessions = thread.ended_sessions;
    }
    session.assignment.provider = provider;
    session.assignment.model = model;
    session.assignment.effort = effort;
    Ok(())
}

async fn refresh_roster(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
    roster: &mut [RosterMemberSummary],
) -> Result<(), CrewRunnerError> {
    let lookup = run_id.clone();
    let members = ctx
        .store
        .call(move |store| {
            let members = store.crew_members(&lookup)?;
            let mut resolved = Vec::with_capacity(members.len());
            for member in members {
                let thread = store.provider_thread(&member.thread_id)?;
                resolved.push((member, thread));
            }
            Ok::<_, StoreError>(resolved)
        })
        .await?;
    for entry in roster.iter_mut() {
        if let Some((_, thread)) = members
            .iter()
            .find(|(member, _)| member.slot_id == entry.slot_id)
        {
            let (provider, model, effort) = role_runtime_from_thread(thread, entry.role)?;
            entry.provider = provider;
            entry.model = model;
            entry.effort = effort;
        }
    }
    Ok(())
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn diff_range_label(round: Round) -> String {
    if round == Round::FIRST {
        format!("base..r{}", round.get())
    } else {
        format!("r{}..r{}", round.get() - 1, round.get())
    }
}

fn role_turn_text(
    session: &mut RoleSession,
    role: CrewRole,
    prompt: &str,
    rules: &RepoRules,
    plan_path: &Path,
    roster: &[RosterMemberSummary],
    round_prompt: String,
) -> String {
    match session.mark_active() {
        RoleStarted::FirstTurn => format!(
            "{}\n\n{round_prompt}",
            prompts::opening_instructions(role, prompt, rules, plan_path, roster)
        ),
        RoleStarted::Active => round_prompt,
    }
}

async fn send_role_message(
    ctx: &CrewRunContext,
    session: &RoleSession,
    text: &str,
) -> Result<(), CrewRunnerError> {
    let message_id = MessageId::new(uuid::Uuid::new_v4().to_string());
    let required = RequiredText::new(text)
        .ok_or_else(|| CrewRunnerError::Protocol("role prompt must not be blank".to_owned()))?;
    ctx.providers
        .agent(session.assignment.provider)
        .map_err(CrewRunnerError::Unavailable)?
        .send(
            session.thread_id.clone(),
            message_id,
            vec![MessageInput::Text { text: required }],
            MessageOrigin::User,
        )
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_worktree(dir: &Path) -> BuilderWorktree {
        #[cfg(windows)]
        kratos_process::contain_current_process().unwrap();
        let build_dir = dir.join("build");
        std::fs::create_dir_all(&build_dir).unwrap();
        BuilderWorktree {
            worktree_id: kratos_protocol::WorktreeId::new("wt-1".to_owned()),
            slot_id: RosterSlotId::new("builder".to_owned()),
            path: dir.to_path_buf(),
            branch: "test-branch".to_owned(),
            build_dir,
        }
    }

    #[tokio::test]
    async fn auto_check_preserves_quoted_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let wt = temp_worktree(dir.path());
        let command = if cfg!(windows) {
            r#"echo "hello world""#
        } else {
            r#"printf '%s' "hello world""#
        };
        let receipt = run_auto_check_with_timeout(&wt, command, Duration::from_secs(10))
            .await
            .unwrap();
        assert_eq!(receipt.outcome, CheckOutcome::Passed);
        let expected = if cfg!(windows) {
            r#""hello world""#
        } else {
            "hello world"
        };
        assert_eq!(receipt.output.trim(), expected);
    }

    fn sample_role(slot: &str, role: CrewRole, provider: Provider) -> RoleAssignment {
        RoleAssignment {
            slot_id: RosterSlotId::new(slot.to_owned()),
            role,
            provider,
            model: "test-model".to_owned(),
            effort: Effort::Medium,
        }
    }

    fn sample_config(
        workspace_id: WorkspaceId,
        project: PathBuf,
        reviewer_provider: Provider,
    ) -> CrewLaunchConfig {
        CrewLaunchConfig {
            workspace_id,
            project,
            title: "Test".to_owned(),
            prompt: "Do work".to_owned(),
            crew_branch: "crew/test".to_owned(),
            permission: Permission::AskMe,
            rules: CrewRules::default(),
            orchestrator: sample_role("orch", CrewRole::Orchestrator, Provider::Claude),
            builder: sample_role("builder", CrewRole::Builder, Provider::Claude),
            reviewer: sample_role("reviewer", CrewRole::Reviewer, reviewer_provider),
        }
    }

    fn seed_run(
        store: &mut kratos_store::Store,
        id: &str,
        path: &Path,
    ) -> (WorkspaceId, CrewRunId) {
        let workspace: kratos_protocol::CreateWorkspace =
            serde_json::from_value(serde_json::json!({
                "name": "repo",
                "path": path.to_string_lossy()
            }))
            .unwrap();
        let workspace = store.create_workspace(&workspace).unwrap();
        let run_id = CrewRunId::new(id.to_owned());
        store
            .create_crew_run(&NewCrewRun {
                id: run_id.clone(),
                workspace_id: workspace.id.clone(),
                title: "Test".to_owned(),
                prompt: "Do work".to_owned(),
                crew_branch: "crew/test".to_owned(),
                base_commit: "abc123".to_owned(),
                run_dir: path.to_string_lossy().into_owned(),
                run: CrewRun::start(CrewMembers::OrchestratorBuilderAndReviewer, NonZeroU8::MIN),
            })
            .unwrap();
        (workspace.id, run_id)
    }

    #[tokio::test]
    async fn codex_warning_is_recorded_only_for_codex_roles_with_plain_wording() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = kratos_store::Store::open(dir.path()).unwrap();
        let (ws_id, claude_run) = seed_run(&mut store, "run-claude", dir.path());
        let mixed_run = CrewRunId::new("run-mixed".to_owned());
        store
            .create_crew_run(&NewCrewRun {
                id: mixed_run.clone(),
                workspace_id: ws_id.clone(),
                title: "Mixed".to_owned(),
                prompt: "Do work".to_owned(),
                crew_branch: "crew/mixed".to_owned(),
                base_commit: "abc123".to_owned(),
                run_dir: dir.path().to_string_lossy().into_owned(),
                run: CrewRun::start(CrewMembers::OrchestratorBuilderAndReviewer, NonZeroU8::MIN),
            })
            .unwrap();
        let (store_thread, jobs) = crate::store_thread::channel();
        let worker = std::thread::spawn(move || jobs.run(store));

        let claude_cfg = sample_config(ws_id.clone(), dir.path().to_path_buf(), Provider::Claude);
        record_codex_warning_if_needed(&store_thread, &claude_run, &claude_cfg)
            .await
            .unwrap();
        let mixed_cfg = sample_config(ws_id, dir.path().to_path_buf(), Provider::Codex);
        record_codex_warning_if_needed(&store_thread, &mixed_run, &mixed_cfg)
            .await
            .unwrap();

        let (claude_feed, mixed_feed) = store_thread
            .call(move |store| {
                (
                    store.crew_feed(&claude_run).unwrap(),
                    store.crew_feed(&mixed_run).unwrap(),
                )
            })
            .await;
        drop(store_thread);
        worker.join().unwrap();

        assert!(claude_feed.is_empty());
        assert_eq!(mixed_feed.len(), 1);
        assert_eq!(mixed_feed[0].slot_id.as_str(), "reviewer");
        assert_eq!(mixed_feed[0].role, CrewRole::Reviewer);
        assert_eq!(mixed_feed[0].kind, CrewFeedKind::McpIsolationWarning);
        assert_eq!(mixed_feed[0].summary, CODEX_MCP_WARNING);
        assert!(!mixed_feed[0].summary.contains("MCP"));
    }

    #[tokio::test]
    async fn auto_check_times_out_hanging_command() {
        let dir = tempfile::tempdir().unwrap();
        let wt = temp_worktree(dir.path());
        let command = if cfg!(windows) {
            "ping -n 10 127.0.0.1"
        } else {
            "sleep 10"
        };
        let receipt = run_auto_check_with_timeout(&wt, command, Duration::from_millis(200))
            .await
            .unwrap();
        assert_eq!(receipt.outcome, CheckOutcome::TimedOut);
    }

    #[tokio::test]
    async fn save_plan_if_changed_saves_nothing_before_the_first_write_and_skips_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = kratos_store::Store::open(dir.path()).unwrap();
        let (_, run_id) = seed_run(&mut store, "run-plan", dir.path());
        let run_folder = RunFolder::open(dir.path(), &run_id).unwrap();
        let (store_thread, jobs) = crate::store_thread::channel();
        let worker = std::thread::spawn(move || jobs.run(store));
        let mut last_saved = SavedPlan::Unsaved;

        save_plan_file_if_changed(&store_thread, &run_id, &run_folder, &mut last_saved)
            .await
            .unwrap();
        save_plan_file_if_changed(&store_thread, &run_id, &run_folder, &mut last_saved)
            .await
            .unwrap();
        run_folder.write_plan("# v2\n").unwrap();
        save_plan_file_if_changed(&store_thread, &run_id, &run_folder, &mut last_saved)
            .await
            .unwrap();

        let versions = store_thread
            .call(move |store| store.plan_versions(&run_id))
            .await
            .unwrap();
        drop(store_thread);
        worker.join().unwrap();

        let contents: Vec<&str> = versions.iter().map(|v| v.markdown.as_str()).collect();
        assert_eq!(contents, vec!["# v2\n"]);
    }

    #[test]
    fn an_approval_is_described_by_what_the_agent_wants_to_do() {
        let access = kratos_protocol::ExtraAccess::default();
        let command = |command: &str| ApprovalRequest::Command {
            command: command.to_owned(),
            cwd: None,
            reason: None,
            access: access.clone(),
        };
        assert_eq!(requested_action(&command("cargo test")), "run `cargo test`");
        assert_eq!(
            requested_action(&command("cat <<EOF\nlong text")),
            "run `cat <<EOF…`"
        );
        let edit = ApprovalRequest::Permissions {
            reason: Some("Edit \"app.txt\"\n{}".to_owned()),
            access,
        };
        assert_eq!(requested_action(&edit), "use Edit \"app.txt\"…");
    }

    fn test_context(dir: &Path) -> (CrewRunContext, std::thread::JoinHandle<()>) {
        let store = kratos_store::Store::open(dir).unwrap();
        let (store_thread, jobs) = crate::store_thread::channel();
        let worker = std::thread::spawn(move || jobs.run(store));
        let hub = Hub::new(store_thread.clone());
        let providers = Providers {
            codex: Err("disabled".to_owned()),
            claude: Err("disabled".to_owned()),
        };
        let worktrees = Arc::new(Worktrees::open(dir, "gh".into()).unwrap());
        let crew_tools = Arc::new(CrewToolRouter::new());
        let ctx = CrewRunContext {
            kratos_home: dir.to_path_buf(),
            store: store_thread,
            hub,
            providers,
            worktrees,
            crew_tools,
        };
        (ctx, worker)
    }

    async fn create_test_thread(
        store: &StoreThread,
        workspace_id: &WorkspaceId,
        dir: &Path,
        title: &str,
    ) -> ThreadId {
        let req = CreateThread {
            workspace_id: workspace_id.clone(),
            title: RequiredText::new(title).unwrap(),
            provider: Provider::Claude,
            settings: None,
            place: None,
        };
        let path = dir.to_string_lossy().into_owned();
        store
            .call(move |store| {
                store.create_thread(
                    &req,
                    &NewPlace::Borrowed(kratos_store::Checkout {
                        path,
                        branch: None,
                        repository: String::new(),
                    }),
                )
            })
            .await
            .unwrap()
            .id
    }

    #[tokio::test]
    async fn turn_completed_after_paused_for_usage_limit_keeps_waiting_without_error() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, worker) = test_context(dir.path());
        let path = dir.path().to_path_buf();
        let (ws_id, run_id) = ctx
            .store
            .call(move |store| seed_run(store, "run-pause-first", &path))
            .await;
        let orch_thread = create_test_thread(&ctx.store, &ws_id, dir.path(), "orch").await;
        let session = RoleSession::new(
            orch_thread.clone(),
            sample_role("orch", CrewRole::Orchestrator, Provider::Claude),
        );
        let rules = RepoRules::default();
        let plan_path = dir.path().join("plan.md");
        let turn = TurnContext {
            ctx: &ctx,
            run_id: &run_id,
            crew_thread_id: &orch_thread,
            phase: TurnPhase::Plan,
            step_starts_after: Seq::BEFORE_FIRST,
            resume: ResumeContext {
                user_prompt: "test",
                rules: &rules,
                plan_path: &plan_path,
                roster: &[],
                round_prompt: "Continue.",
            },
        };
        handle_thread_paused(
            &turn,
            PauseReason::UsageLimit {
                turn_id: kratos_protocol::TurnId::new("turn-1".to_owned()),
                resets_at: None,
            },
        )
        .await
        .unwrap();

        let result = handle_turn_completed(
            &turn,
            &session,
            TurnOutcome::Failed {
                error: "rate limited".to_owned(),
            },
            &[],
        )
        .await;
        assert!(
            matches!(result, Ok(None)),
            "TurnCompleted after ThreadPaused(UsageLimit) must keep waiting, got {result:?}"
        );
        let lookup_run = run_id.clone();
        let stored = ctx
            .store
            .call(move |store| store.crew_run(&lookup_run))
            .await
            .unwrap();
        assert_eq!(
            active_agent_wait(&stored.run, TurnPhase::Plan),
            ActiveAgentWait::PausedForUsageLimit(UsageLimitResume::ResetTimeUnknown)
        );
        drop(ctx);
        worker.join().unwrap();
    }

    #[tokio::test]
    async fn turn_completed_with_unclosed_approval_resolves_state_and_notifies_crew_thread() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, worker) = test_context(dir.path());
        let path = dir.path().to_path_buf();
        let (ws_id, run_id) = ctx
            .store
            .call(move |store| seed_run(store, "run-unclosed-approval", &path))
            .await;
        let orch_thread = create_test_thread(&ctx.store, &ws_id, dir.path(), "orch").await;
        let builder_thread = create_test_thread(&ctx.store, &ws_id, dir.path(), "builder").await;
        let builder_slot = RosterSlotId::new("builder".to_owned());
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
                parts: single_part(&builder_slot, PartState::WaitingForFreeBuilder),
            })),
        )
        .await
        .unwrap();
        transition(
            &ctx,
            &run_id,
            RunEvent::Phase(PhaseEvent::Part {
                part_id: PartId::new(SINGLE_PART_ID.to_owned()),
                event: PartEvent::Started,
            }),
        )
        .await
        .unwrap();
        let session = RoleSession::new(
            builder_thread.clone(),
            sample_role("builder", CrewRole::Builder, Provider::Claude),
        );
        let rules = RepoRules::default();
        let plan_path = dir.path().join("plan.md");
        let turn = TurnContext {
            ctx: &ctx,
            run_id: &run_id,
            crew_thread_id: &orch_thread,
            phase: TurnPhase::Builder,
            step_starts_after: Seq::BEFORE_FIRST,
            resume: ResumeContext {
                user_prompt: "test",
                rules: &rules,
                plan_path: &plan_path,
                roster: &[],
                round_prompt: "Continue.",
            },
        };
        let approval_id = ApprovalId::new("apr-unclosed".to_owned());
        let approval = Approval {
            id: approval_id.clone(),
            turn_id: kratos_protocol::TurnId::new("turn-1".to_owned()),
            request: kratos_protocol::ApprovalRequest::FileChanges {
                changes: Vec::new(),
                reason: None,
            },
            why: kratos_protocol::AskReason::AskEveryAction,
        };
        handle_approval_requested(&turn, &session, approval)
            .await
            .unwrap();

        let result = handle_turn_completed(&turn, &session, TurnOutcome::Completed, &[])
            .await
            .unwrap();
        assert!(result.is_some());

        let lookup_run = run_id.clone();
        let stored = ctx
            .store
            .call(move |store| store.crew_run(&lookup_run))
            .await
            .unwrap();
        assert_eq!(
            active_agent_wait(&stored.run, TurnPhase::Builder),
            ActiveAgentWait::Running
        );

        let lookup_orch = orch_thread.clone();
        let crew_events = ctx
            .store
            .call(move |store| store.events_after(&lookup_orch, Seq::BEFORE_FIRST, usize::MAX))
            .await
            .unwrap();
        assert!(
            crew_events.iter().any(|ev| matches!(
                &ev.event,
                ThreadEventBody::CrewApprovalResolved { approval_id: id, .. }
                    if *id == approval_id
            )),
            "draining an unclosed approval on TurnCompleted must emit CrewApprovalResolved on crew thread"
        );
        drop(ctx);
        worker.join().unwrap();
    }

    #[tokio::test]
    async fn auto_check_separates_stdout_without_trailing_newline_from_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let wt = temp_worktree(dir.path());
        let command = if cfg!(windows) {
            "<nul set /p=stdout-line& echo stderr-line 1>&2"
        } else {
            "printf 'stdout-line'; printf 'stderr-line\n' >&2"
        };
        let receipt = run_auto_check_with_timeout(&wt, command, Duration::from_secs(10))
            .await
            .unwrap();
        assert_eq!(receipt.outcome, CheckOutcome::Passed);
        let lines: Vec<&str> = receipt.output.lines().map(str::trim).collect();
        assert_eq!(
            lines,
            vec!["stdout-line", "stderr-line"],
            "expected newline between stdout and stderr, got {:?}",
            receipt.output
        );
    }

    #[tokio::test]
    async fn read_pipe_bounds_output_to_trailing_window() {
        let total = 100 * 1024;
        let mut payload = vec![b'a'; total - 8];
        payload.extend_from_slice(b"TAIL-END");
        let bytes = read_pipe(Some(std::io::Cursor::new(payload))).await;
        assert!(
            bytes.len() <= 64 * 1024,
            "read_pipe must cap memory to trailing window, got {} bytes",
            bytes.len()
        );
        assert!(bytes.ends_with(b"TAIL-END"));
    }

    #[tokio::test]
    async fn sync_role_session_and_roster_read_thread_row_directly() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, worker) = test_context(dir.path());
        let path = dir.path().to_path_buf();
        let (ws_id, run_id) = ctx
            .store
            .call(move |store| seed_run(store, "run-single-home", &path))
            .await;
        let builder_thread = create_test_thread(&ctx.store, &ws_id, dir.path(), "builder").await;
        let initial_model = RequiredText::new("model-a").unwrap();
        ctx.hub
            .write(builder_thread.clone(), move |write| {
                write.set_settings(ThreadSettings {
                    model: Some(initial_model),
                    effort: Some(Effort::Low),
                    ..ThreadSettings::default()
                })
            })
            .await
            .unwrap();
        let add_run = run_id.clone();
        let add_thread = builder_thread.clone();
        ctx.store
            .call(move |store| {
                store.add_crew_member(
                    &add_run,
                    &NewCrewMember {
                        slot_id: RosterSlotId::new("builder".to_owned()),
                        role: CrewRole::Builder,
                        thread_id: add_thread,
                    },
                )
            })
            .await
            .unwrap();

        let next_model = RequiredText::new("model-b").unwrap();
        ctx.hub
            .write(builder_thread.clone(), move |write| {
                write.hand_off_between_turns(Provider::Codex, Some(next_model))
            })
            .await
            .unwrap();
        ctx.hub
            .write(builder_thread.clone(), |write| {
                let mut settings = write.provider_thread()?.settings;
                settings.effort = Some(Effort::High);
                write.set_settings(settings)
            })
            .await
            .unwrap();

        let mut session = RoleSession::new(
            builder_thread,
            RoleAssignment {
                slot_id: RosterSlotId::new("builder".to_owned()),
                role: CrewRole::Builder,
                provider: Provider::Claude,
                model: "model-a".to_owned(),
                effort: Effort::Low,
            },
        );
        let mut roster = vec![roster_summary(&session.assignment)];

        sync_role_session(&ctx, &mut session).await.unwrap();
        refresh_roster(&ctx, &run_id, &mut roster).await.unwrap();

        assert_eq!(session.assignment.provider, Provider::Codex);
        assert_eq!(session.assignment.model, "model-b");
        assert_eq!(session.assignment.effort, Effort::High);
        assert_eq!(roster[0].provider, Provider::Codex);
        assert_eq!(roster[0].model, "model-b");
        assert_eq!(roster[0].effort, Effort::High);

        drop(ctx);
        worker.join().unwrap();
    }

    fn git_in(dir: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn init_temp_repo(dir: &Path) -> String {
        git_in(dir, &["init", "-b", "main"]);
        git_in(dir, &["config", "user.name", "Test"]);
        git_in(dir, &["config", "user.email", "test@example.com"]);
        std::fs::write(dir.join("app.txt"), "base\n").unwrap();
        git_in(dir, &["add", "app.txt"]);
        git_in(dir, &["commit", "-m", "initial"]);
        git_in(dir, &["rev-parse", "HEAD"])
    }

    async fn assert_partial_setup_cleaned(
        ctx: &CrewRunContext,
        workspace_id: &WorkspaceId,
        run_id: &CrewRunId,
        run_dir: &Path,
        project: &Path,
    ) {
        let check_run = run_id.clone();
        let ws = workspace_id.clone();
        let (run_res, worktrees, threads) = ctx
            .store
            .call(move |store| {
                let threads = store
                    .list_threads(&ws)?
                    .into_iter()
                    .map(|thread| store.provider_thread(&thread.id))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok::<_, StoreError>((
                    store.crew_run(&check_run),
                    store.kratos_worktrees()?,
                    threads,
                ))
            })
            .await
            .unwrap();
        assert!(matches!(run_res, Err(StoreError::UnknownCrewRun(_))));
        assert!(worktrees.is_empty(), "leaked worktrees: {worktrees:?}");
        assert!(
            threads.iter().all(|thread| thread.lifecycle.is_archived()),
            "leaked active threads: {threads:?}"
        );
        assert!(!run_dir.exists(), "leaked run_dir: {}", run_dir.display());
        let copies = copies_root(&ctx.kratos_home, run_id);
        assert!(!copies.exists(), "leaked copies_root: {}", copies.display());
        let listed = git_in(project, &["worktree", "list", "--porcelain"]);
        let count = listed
            .lines()
            .filter(|l| l.starts_with("worktree "))
            .count();
        assert_eq!(count, 1, "stale git worktree entries left:\n{listed}");
    }

    struct MidSetupFixture {
        home: tempfile::TempDir,
        repo: tempfile::TempDir,
        base_commit: String,
        ctx: CrewRunContext,
        worker: std::thread::JoinHandle<()>,
        workspace_id: WorkspaceId,
        config: CrewLaunchConfig,
        run_id: CrewRunId,
        folders: CrewFolders,
        run_folder: RunFolder,
        repository: String,
    }

    impl MidSetupFixture {
        async fn new(run_id_text: &str) -> MidSetupFixture {
            let home = tempfile::tempdir().unwrap();
            let repo = tempfile::tempdir().unwrap();
            let base_commit = init_temp_repo(repo.path());
            let (ctx, worker) = test_context(home.path());
            let repo_path = repo.path().to_path_buf();
            let workspace = ctx
                .store
                .call(move |store| {
                    let req: kratos_protocol::CreateWorkspace =
                        serde_json::from_value(serde_json::json!({
                            "name": "repo",
                            "path": repo_path.to_string_lossy()
                        }))
                        .unwrap();
                    store.create_workspace(&req)
                })
                .await
                .unwrap();
            let config = sample_config(
                workspace.id.clone(),
                repo.path().to_path_buf(),
                Provider::Claude,
            );
            let run_id = CrewRunId::new(run_id_text.to_owned());
            let folders = CrewFolders::new(
                home.path().to_path_buf(),
                run_id.clone(),
                repo.path().to_path_buf(),
            )
            .unwrap();
            let run_folder = folders.ensure_run_folder().unwrap();
            let repository = ctx.worktrees.shared_dir(repo.path()).await.unwrap();
            create_run_record(
                &ctx,
                &config,
                run_id.clone(),
                &base_commit,
                run_folder.dir(),
            )
            .await
            .unwrap();
            MidSetupFixture {
                home,
                repo,
                base_commit,
                ctx,
                worker,
                workspace_id: workspace.id,
                config,
                run_id,
                folders,
                run_folder,
                repository,
            }
        }

        async fn run_populate(
            &self,
        ) -> Result<(BuilderWorktree, CrewMembersRuntime), CrewRunnerError> {
            populate_run_resources(
                &self.ctx,
                &self.config,
                &self.run_id,
                &self.folders,
                &self.repository,
                &self.base_commit,
                self.run_folder.dir(),
            )
            .await
        }

        fn finish(self) {
            drop(self.ctx);
            self.worker.join().unwrap();
        }
    }

    #[tokio::test]
    async fn populate_run_resources_cleans_up_worktree_threads_and_copies_on_mid_setup_failure() {
        for fail_on_member in [false, true] {
            let mut fixture = MidSetupFixture::new(if fail_on_member {
                "run-fail-member"
            } else {
                "run-fail-copy"
            })
            .await;

            if fail_on_member {
                fixture.config.reviewer.slot_id = fixture.config.builder.slot_id.clone();
            } else {
                let rev_blocker = crate::crews::role_copy_dir(
                    fixture.home.path(),
                    &fixture.run_id,
                    CrewRole::Reviewer,
                );
                std::fs::create_dir_all(rev_blocker.parent().unwrap()).unwrap();
                std::fs::write(&rev_blocker, "block-worktree-add").unwrap();
            }

            let err = fixture.run_populate().await;
            assert!(err.is_err(), "expected mid-setup failure");
            assert_partial_setup_cleaned(
                &fixture.ctx,
                &fixture.workspace_id,
                &fixture.run_id,
                fixture.run_folder.dir(),
                fixture.repo.path(),
            )
            .await;

            fixture.finish();
        }
    }

    #[tokio::test]
    async fn mid_setup_failure_preserves_unrelated_missing_worktree_entry() {
        let mut fixture = MidSetupFixture::new("run-preserve-unrelated").await;
        let unrelated_parent = tempfile::tempdir().unwrap();
        let unrelated = unrelated_parent.path().join("unplugged-wt");
        let unrelated_str = unrelated.to_string_lossy().into_owned();
        git_in(
            fixture.repo.path(),
            &["worktree", "add", "--detach", &unrelated_str],
        );
        let before = git_in(fixture.repo.path(), &["worktree", "list", "--porcelain"]);
        let unrelated_entry = before
            .lines()
            .find(|line| line.starts_with("worktree ") && line.ends_with("unplugged-wt"))
            .expect("expected unrelated worktree entry")
            .to_owned();
        std::fs::remove_dir_all(&unrelated).unwrap();

        fixture.config.reviewer.slot_id = fixture.config.builder.slot_id.clone();
        let err = fixture.run_populate().await;
        assert!(err.is_err(), "expected duplicate slot id failure");

        let after = git_in(fixture.repo.path(), &["worktree", "list", "--porcelain"]);
        let entries: Vec<&str> = after
            .lines()
            .filter(|line| line.starts_with("worktree "))
            .collect();
        assert!(
            entries.iter().any(|line| *line == unrelated_entry),
            "unrelated missing worktree entry was dropped:\n{after}"
        );
        let copies_marker = fixture.run_id.as_str();
        assert!(
            entries.iter().all(|line| !line.contains(copies_marker)),
            "crew copy worktree entries remained:\n{after}"
        );
        assert_eq!(entries.len(), 2, "unexpected worktree entries:\n{after}");

        fixture.finish();
    }

    #[tokio::test]
    async fn a_failed_setup_never_deletes_a_branch_it_did_not_create() {
        let fixture = MidSetupFixture::new("run-branch-taken").await;
        let repo = fixture.repo.path();
        git_in(repo, &["checkout", "-b", &fixture.config.crew_branch]);
        let before = git_in(repo, &["branch", "--list", "-v"]);

        let failed = fixture.run_populate().await;
        assert!(failed.is_err(), "the branch name is taken");
        assert_eq!(git_in(repo, &["branch", "--list", "-v"]), before);

        fixture.finish();
    }

    #[tokio::test]
    async fn a_branch_with_new_commits_is_not_deleted() {
        let fixture = MidSetupFixture::new("run-branch-moved").await;
        let repo = fixture.repo.path();
        git_in(repo, &["branch", "moved"]);
        git_in(repo, &["commit", "--allow-empty", "-m", "newer"]);
        git_in(repo, &["branch", "--force", "moved", "HEAD"]);

        let refused = fixture
            .ctx
            .worktrees
            .delete_unmoved_branch(repo, "moved", &fixture.base_commit)
            .await;
        assert!(refused.is_err());
        assert!(git_in(repo, &["branch", "--list", "moved"]).contains("moved"));

        fixture.finish();
    }

    #[tokio::test]
    async fn a_crew_can_be_started_again_under_the_same_branch_after_its_setup_failed() {
        let mut fixture = MidSetupFixture::new("run-branch-free").await;
        fixture.config.reviewer.slot_id = fixture.config.builder.slot_id.clone();
        let failed = fixture.run_populate().await;
        assert!(failed.is_err(), "two members share a slot");

        fixture
            .ctx
            .worktrees
            .ensure_branch_free(fixture.repo.path(), &fixture.config.crew_branch)
            .await
            .unwrap();

        fixture.finish();
    }

    #[tokio::test]
    async fn round_trip_handoff_resets_role_to_first_turn() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, worker) = test_context(dir.path());
        let path = dir.path().to_path_buf();
        let (ws_id, _) = ctx
            .store
            .call(move |store| seed_run(store, "run-round-trip", &path))
            .await;
        let builder_thread = create_test_thread(&ctx.store, &ws_id, dir.path(), "builder").await;
        let model_a = RequiredText::new("model-a").unwrap();
        ctx.hub
            .write(builder_thread.clone(), move |write| {
                write.set_settings(ThreadSettings {
                    model: Some(model_a),
                    effort: Some(Effort::Low),
                    ..ThreadSettings::default()
                })?;
                write.begin_provider_session(Provider::Claude, "native-1", None)
            })
            .await
            .unwrap();
        let mut session = RoleSession::new(
            builder_thread.clone(),
            sample_role("builder", CrewRole::Builder, Provider::Claude),
        );
        sync_role_session(&ctx, &mut session).await.unwrap();
        session.mark_active();

        let model_b = RequiredText::new("model-b").unwrap();
        ctx.hub
            .write(builder_thread.clone(), move |write| {
                write.hand_off_between_turns(Provider::Codex, Some(model_b))
            })
            .await
            .unwrap();
        let model_c = RequiredText::new("model-c").unwrap();
        ctx.hub
            .write(builder_thread.clone(), move |write| {
                write.hand_off_between_turns(Provider::Claude, Some(model_c))
            })
            .await
            .unwrap();

        sync_role_session(&ctx, &mut session).await.unwrap();
        assert!(matches!(session.started, RoleStarted::FirstTurn));
        assert_eq!(session.assignment.provider, Provider::Claude);
        assert_eq!(session.assignment.model, "model-c");

        session.mark_active();
        sync_role_session(&ctx, &mut session).await.unwrap();
        assert!(matches!(session.started, RoleStarted::Active));

        drop(ctx);
        worker.join().unwrap();
    }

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
