use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use kratos_crews::run::{self, RestartEvent, RunEvent};
use kratos_protocol::crews::{
    ContractAnswerRequest, CrewFeedKind, CrewRole, CrewRunId, DisputeRulingRequest, RosterSlotId,
};
use kratos_protocol::{
    Continuation, ContinuationState, Message, MessageStatus, Place, ThreadEventBody, ThreadId,
};
use kratos_store::{
    CrewMemberRecord, NewFeedEntry, ProviderThread, StoreError, StoredCrewRun, ThreadWrite,
};
use tokio::sync::oneshot;
use tokio::task::JoinSet;

use crate::crews::agent_waits::requests_waiting_on_user;
use crate::crews::contract_change::save_answer;
use crate::crews::disputes::save_ruling;
use crate::crews::folders::{BuilderWorktree, CrewFolders, RunFolder, run_plan_path};
use crate::crews::prompts::RepoRules;
use crate::crews::runner::{
    CrewLaunchConfig, CrewMembersRuntime, CrewRunContext, CrewRunnerError, CrewSetup,
    RoleAssignment, SavedPlan, drive, role_for_error, transition_with_feed,
};
use crate::crews::setup::roster_summary;
use crate::crews::steps::StepStart;
use crate::crews::turns::{RoleSession, role_runtime_from_thread};
use crate::crews::user_requests::resolved_request_event;
use crate::worktrees::check_still_there;

const PAUSED_SUMMARY: &str =
    "Kratos restarted while this crew was working. Resume the crew to continue.";
const DRAFTED_SUMMARY: &str = "Messages that were still waiting to be sent are now drafts.";
const RESUMED_SUMMARY: &str = "The crew continues where it stopped.";
const CONTINUATION_CANCELLED: &str =
    "Kratos restarted, so the crew waits until you resume it instead";

pub struct CrewRuns {
    ctx: CrewRunContext,
    tasks: Mutex<JoinSet<()>>,
}

impl CrewRuns {
    pub fn new(ctx: CrewRunContext) -> CrewRuns {
        CrewRuns {
            ctx,
            tasks: Mutex::new(JoinSet::new()),
        }
    }

    pub async fn pause_after_restart(&self) -> Result<(), StoreError> {
        let interrupted = self
            .ctx
            .store
            .call(|store| store.unfinished_crew_runs())
            .await?;
        for run in interrupted {
            match run {
                Ok(stored) => {
                    if let Err(error) = pause_run(&self.ctx, &stored).await {
                        report_not_paused(&stored.id, &error);
                    }
                }
                Err(unreadable) => report_not_paused(&unreadable.id, &unreadable.error),
            }
        }
        Ok(())
    }

    pub async fn resume(&self, run_id: CrewRunId) -> Result<StoredCrewRun, CrewRunnerError> {
        let ctx = self.ctx.clone();
        self.continue_after(
            async move { begin_resume(&ctx, &run_id).await },
            StepStart::AfterRestart,
        )
        .await
    }

    pub async fn answer_contract(
        &self,
        run_id: CrewRunId,
        request: ContractAnswerRequest,
    ) -> Result<StoredCrewRun, CrewRunnerError> {
        let ctx = self.ctx.clone();
        self.continue_after(
            async move { save_answer(&ctx, &run_id, request).await },
            StepStart::Fresh,
        )
        .await
    }

    pub async fn rule_on_dispute(
        &self,
        run_id: CrewRunId,
        request: DisputeRulingRequest,
    ) -> Result<StoredCrewRun, CrewRunnerError> {
        let ctx = self.ctx.clone();
        self.continue_after(
            async move { save_ruling(&ctx, &run_id, request).await },
            StepStart::Fresh,
        )
        .await
    }

    async fn continue_after(
        &self,
        begin: impl Future<Output = Result<StoredCrewRun, CrewRunnerError>> + Send + 'static,
        start: StepStart,
    ) -> Result<StoredCrewRun, CrewRunnerError> {
        let ctx = self.ctx.clone();
        let (reply, resumed) = oneshot::channel();
        {
            let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
            while tasks.try_join_next().is_some() {}
            tasks.spawn(async move {
                match begin.await {
                    Ok(stored) => {
                        let _ = reply.send(Ok(stored.clone()));
                        continue_run(&ctx, &stored, start).await;
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            });
        }
        resumed
            .await
            .map_err(|_| CrewRunnerError::Unavailable("Kratos is shutting down".to_owned()))?
    }

    pub async fn stop(&self) {
        let mut tasks =
            std::mem::take(&mut *self.tasks.lock().unwrap_or_else(PoisonError::into_inner));
        tasks.shutdown().await;
    }
}

fn report_not_paused(run_id: &CrewRunId, error: &dyn std::fmt::Display) {
    eprintln!("crew run {run_id} could not be paused: {error}");
}

async fn pause_run(ctx: &CrewRunContext, stored: &StoredCrewRun) -> Result<(), CrewRunnerError> {
    let members = members_with_threads(ctx, &stored.id).await?;
    let crew_thread = thread_of(&members, CrewRole::Orchestrator);
    let mut drafts = Vec::new();
    for (member, thread) in &members {
        if thread.lifecycle.is_archived() {
            continue;
        }
        let settled = settle_member_thread(ctx, &member.thread_id).await?;
        drafts.extend(settled.drafts);
        if let (CancelledWait::Cancelled(continuation), Some(crew_thread)) =
            (settled.cancelled, &crew_thread)
        {
            show_cancelled_wait(ctx, member, crew_thread, continuation).await?;
        }
    }
    close_crew_requests(ctx, stored, &members).await?;
    let summary = if drafts.is_empty() {
        PAUSED_SUMMARY.to_owned()
    } else {
        format!("{PAUSED_SUMMARY} {DRAFTED_SUMMARY}")
    };
    let role = role_for_error(&stored.run);
    let entry = feed_entry(&members, role, CrewFeedKind::PausedByRestart, &summary);
    let restarted = RunEvent::Restart(RestartEvent::EngineRestarted);
    transition_with_feed(ctx, &stored.id, restarted, entry).await?;
    Ok(())
}

async fn show_cancelled_wait(
    ctx: &CrewRunContext,
    member: &CrewMemberRecord,
    crew_thread: &ThreadId,
    continuation: Continuation,
) -> Result<(), CrewRunnerError> {
    if member.thread_id == *crew_thread {
        return Ok(());
    }
    let event = ThreadEventBody::CrewContinuationChanged {
        run_id: member.run_id.clone(),
        role: member.role,
        slot_id: member.slot_id.clone(),
        thread_id: member.thread_id.clone(),
        continuation: Box::new(continuation),
    };
    ctx.hub.append(crew_thread.clone(), event).await?;
    Ok(())
}

async fn close_crew_requests(
    ctx: &CrewRunContext,
    stored: &StoredCrewRun,
    members: &[(CrewMemberRecord, ProviderThread)],
) -> Result<(), CrewRunnerError> {
    let role = role_for_error(&stored.run);
    let (Some(crew_thread), Some(asker)) = (
        thread_of(members, CrewRole::Orchestrator),
        member_of(members, role),
    ) else {
        return Ok(());
    };
    if asker.thread_id == crew_thread {
        return Ok(());
    }
    for request in requests_waiting_on_user(&stored.run) {
        let event =
            resolved_request_event(&stored.id, role, &asker.slot_id, &asker.thread_id, request);
        ctx.hub.append(crew_thread.clone(), event).await?;
    }
    Ok(())
}

enum CancelledWait {
    NothingToCancel,
    Cancelled(Continuation),
}

struct SettledThread {
    cancelled: CancelledWait,
    drafts: Vec<Message>,
}

async fn settle_member_thread(
    ctx: &CrewRunContext,
    thread_id: &ThreadId,
) -> Result<SettledThread, StoreError> {
    Ok(ctx
        .hub
        .write(thread_id.clone(), |write| {
            let cancelled = cancel_limit_wait(write)?;
            let drafts = write.draft_queued_messages()?;
            for message in write.pending_messages()? {
                if matches!(
                    message.status,
                    MessageStatus::Failed { .. } | MessageStatus::Unknown { .. }
                ) {
                    write.set_message_status(&message.id, MessageStatus::Cancelled)?;
                }
            }
            write.resume()?;
            Ok(SettledThread { cancelled, drafts })
        })
        .await?
        .value)
}

fn cancel_limit_wait(write: &mut ThreadWrite<'_>) -> Result<CancelledWait, StoreError> {
    let Some(open) = write.open_continuation()? else {
        return Ok(CancelledWait::NothingToCancel);
    };
    let cancelled = write.update_continuation(
        &open.id,
        open.resets_at,
        ContinuationState::Cancelled {
            reason: CONTINUATION_CANCELLED.to_owned(),
        },
    )?;
    Ok(cancelled.map_or(CancelledWait::NothingToCancel, CancelledWait::Cancelled))
}

pub(super) async fn members_ready_to_continue(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
) -> Result<Vec<(CrewMemberRecord, ProviderThread)>, CrewRunnerError> {
    let members = members_with_threads(ctx, run_id).await?;
    for (member, thread) in &members {
        ctx.providers
            .agent(thread.thread.provider)
            .map_err(CrewRunnerError::Unavailable)?;
        if thread.lifecycle.running_turn().is_some() {
            return Err(CrewRunnerError::AgentBusy(member.role));
        }
    }
    Ok(members)
}

async fn begin_resume(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
) -> Result<StoredCrewRun, CrewRunnerError> {
    let lookup = run_id.clone();
    let stored = ctx.store.call(move |store| store.crew_run(&lookup)).await?;
    run::apply(&stored.run, RunEvent::Restart(RestartEvent::UserResumed))?;
    let members = members_ready_to_continue(ctx, run_id).await?;
    let entry = feed_entry(
        &members,
        role_for_error(&stored.run),
        CrewFeedKind::ResumedByUser,
        RESUMED_SUMMARY,
    );
    transition_with_feed(
        ctx,
        run_id,
        RunEvent::Restart(RestartEvent::UserResumed),
        entry,
    )
    .await
}

async fn continue_run(ctx: &CrewRunContext, stored: &StoredCrewRun, start: StepStart) {
    let outcome = match restore_run(ctx, stored).await {
        Ok((config, setup)) => drive(ctx, &config, setup, start).await.map(drop),
        Err(error) => pause_again(ctx, stored, &error).await,
    };
    if let Err(error) = outcome {
        eprintln!("crew run {} could not go on: {error}", stored.id);
    }
}

async fn pause_again(
    ctx: &CrewRunContext,
    stored: &StoredCrewRun,
    error: &CrewRunnerError,
) -> Result<(), CrewRunnerError> {
    let members = members_with_threads(ctx, &stored.id).await?;
    let role = role_for_error(&stored.run);
    let reason = format!("The crew could not continue: {error}. Fix this, then resume the crew.");
    let entry = feed_entry(&members, role, CrewFeedKind::PausedByRestart, &reason);
    let failed = RunEvent::Restart(RestartEvent::ResumeFailed);
    transition_with_feed(ctx, &stored.id, failed, entry).await?;
    Ok(())
}

async fn restore_run(
    ctx: &CrewRunContext,
    stored: &StoredCrewRun,
) -> Result<(CrewLaunchConfig, CrewSetup), CrewRunnerError> {
    let workspace_id = stored.workspace_id.clone();
    let workspace = ctx
        .store
        .call(move |store| store.workspace(&workspace_id))
        .await?;
    let project = PathBuf::from(workspace.path);
    let members = members_with_threads(ctx, &stored.id).await?;
    let folders = CrewFolders::new(ctx.kratos_home.clone(), stored.id.clone(), project.clone())?;
    let (builder_member, builder_thread) = required_member(&members, CrewRole::Builder)?;
    let builder_worktree =
        restore_builder_worktree(ctx, stored, &folders, builder_member, builder_thread).await?;
    let (last_saved_plan, run_folder) = restore_plan(ctx, stored, &folders).await?;
    let runtime = CrewMembersRuntime {
        orchestrator: restore_session(ctx, &members, CrewRole::Orchestrator).await?,
        builder: restore_session(ctx, &members, CrewRole::Builder).await?,
        reviewer: restore_session(ctx, &members, CrewRole::Reviewer).await?,
    };
    let config = CrewLaunchConfig {
        workspace_id: stored.workspace_id.clone(),
        project: project.clone(),
        title: stored.title.clone(),
        prompt: stored.prompt.clone(),
        crew_branch: stored.crew_branch.clone(),
        permission: builder_thread.settings.permission,
        rules: stored.run.rules.clone(),
        orchestrator: runtime.orchestrator.assignment.clone(),
        builder: runtime.builder.assignment.clone(),
        reviewer: runtime.reviewer.assignment.clone(),
    };
    let setup = CrewSetup {
        run_id: stored.id.clone(),
        run_folder,
        last_saved_plan,
        base_commit: stored.base_commit.clone(),
        builder_worktree,
        folders,
        rules: RepoRules::load(&project),
        roster: vec![
            roster_summary(&config.orchestrator),
            roster_summary(&config.builder),
            roster_summary(&config.reviewer),
        ],
        members: runtime,
    };
    Ok((config, setup))
}

async fn restore_builder_worktree(
    ctx: &CrewRunContext,
    stored: &StoredCrewRun,
    folders: &CrewFolders,
    member: &CrewMemberRecord,
    thread: &ProviderThread,
) -> Result<BuilderWorktree, CrewRunnerError> {
    let Place::Worktree(worktree) = &thread.place else {
        return Err(CrewRunnerError::Protocol(
            "the Builder has no worktree".to_owned(),
        ));
    };
    check_still_there(&ctx.store, &thread.place).await?;
    let builder = folders
        .open_builder(&ctx.worktrees, &ctx.store, &member.slot_id, &worktree.id)
        .await?;
    if builder.branch != stored.crew_branch {
        return Err(CrewRunnerError::Git(format!(
            "the Builder's folder is on branch {}, not {}",
            builder.branch, stored.crew_branch
        )));
    }
    Ok(builder)
}

async fn restore_plan(
    ctx: &CrewRunContext,
    stored: &StoredCrewRun,
    folders: &CrewFolders,
) -> Result<(SavedPlan, RunFolder), CrewRunnerError> {
    let lookup = stored.id.clone();
    let versions = ctx
        .store
        .call(move |store| store.plan_versions(&lookup))
        .await?;
    let saved = versions
        .into_iter()
        .next_back()
        .map_or(SavedPlan::Unsaved, |version| {
            SavedPlan::Saved(version.markdown)
        });
    let plan_was_deleted = !run_plan_path(&ctx.kratos_home, &stored.id).exists();
    let run_folder = folders.ensure_run_folder()?;
    if let (true, SavedPlan::Saved(markdown)) = (plan_was_deleted, &saved) {
        run_folder.write_plan(markdown)?;
    }
    Ok((saved, run_folder))
}

async fn restore_session(
    ctx: &CrewRunContext,
    members: &[(CrewMemberRecord, ProviderThread)],
    role: CrewRole,
) -> Result<RoleSession, CrewRunnerError> {
    let (member, thread) = required_member(members, role)?;
    settle_member_thread(ctx, &member.thread_id).await?;
    let lookup = member.thread_id.clone();
    let last_seq = ctx.store.call(move |store| store.last_seq(&lookup)).await?;
    let (provider, model, effort) = role_runtime_from_thread(thread, role)?;
    let assignment = RoleAssignment {
        slot_id: member.slot_id.clone(),
        role,
        provider,
        model,
        effort,
    };
    let mut session = RoleSession::new(member.thread_id.clone(), assignment);
    session.last_seq = last_seq;
    Ok(session)
}

async fn members_with_threads(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
) -> Result<Vec<(CrewMemberRecord, ProviderThread)>, StoreError> {
    let run_id = run_id.clone();
    ctx.store
        .call(move |store| {
            store
                .crew_members(&run_id)?
                .into_iter()
                .map(|member| {
                    let thread = store.provider_thread(&member.thread_id)?;
                    Ok((member, thread))
                })
                .collect()
        })
        .await
}

fn member_of(
    members: &[(CrewMemberRecord, ProviderThread)],
    role: CrewRole,
) -> Option<&CrewMemberRecord> {
    members
        .iter()
        .map(|(member, _)| member)
        .find(|member| member.role == role)
}

fn thread_of(members: &[(CrewMemberRecord, ProviderThread)], role: CrewRole) -> Option<ThreadId> {
    member_of(members, role).map(|member| member.thread_id.clone())
}

fn slot_of(members: &[(CrewMemberRecord, ProviderThread)], role: CrewRole) -> RosterSlotId {
    member_of(members, role).map_or_else(
        || RosterSlotId::new(role.as_str().to_owned()),
        |member| member.slot_id.clone(),
    )
}

fn required_member(
    members: &[(CrewMemberRecord, ProviderThread)],
    role: CrewRole,
) -> Result<(&CrewMemberRecord, &ProviderThread), CrewRunnerError> {
    members
        .iter()
        .find(|(member, _)| member.role == role)
        .map(|(member, thread)| (member, thread))
        .ok_or_else(|| {
            CrewRunnerError::Protocol(format!(
                "Kratos closed before the {} was set up",
                role.as_str()
            ))
        })
}

pub(super) fn feed_entry(
    members: &[(CrewMemberRecord, ProviderThread)],
    role: CrewRole,
    kind: CrewFeedKind,
    summary: &str,
) -> NewFeedEntry {
    NewFeedEntry {
        slot_id: slot_of(members, role),
        role,
        kind,
        summary: summary.to_owned(),
    }
}
