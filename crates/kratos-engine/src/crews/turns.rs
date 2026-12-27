use std::path::Path;

use futures_util::StreamExt;
use kratos_crews::run::AgentWaitEvent;
use kratos_protocol::crews::{CrewMember, CrewRole, CrewRunId, UsageLimitResume};
use kratos_protocol::{
    Effort, MessageId, MessageInput, MessageOrigin, Provider, RequiredText, Seq, ThreadEventBody,
    ThreadId, TurnOutcome,
};
use kratos_store::StoreError;

use crate::crews::agent_waits::{ActiveAgentWait, current_agent_wait, wait_event};
use crate::crews::prompts;
use crate::crews::prompts::RepoRules;
use crate::crews::runner::{
    CrewRunContext, CrewRunnerError, RoleAssignment, StepResult, stop_run_on_error, transition,
};
use crate::crews::steps::RoleReport;
use crate::crews::tools::{CrewToolAction, RunToolReceiver};
use crate::crews::usage_limits::{
    LimitPause, handle_continuation_changed, handle_thread_paused, paused_for_usage_limit,
    resume_after_limit_if_needed,
};
use crate::crews::user_requests::{drain_unclosed_user_requests, handle_user_input_event};

#[derive(Clone, Copy)]
enum RoleStarted {
    FirstTurn,
    Active,
}

pub(super) struct RoleSession {
    pub(super) thread_id: ThreadId,
    pub(super) assignment: RoleAssignment,
    pub(super) last_seq: Seq,
    started: RoleStarted,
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

    pub(super) fn member(&self, run_id: &CrewRunId) -> CrewMember {
        CrewMember {
            run_id: run_id.clone(),
            role: self.assignment.role,
            slot_id: self.assignment.slot_id.clone(),
            thread_id: self.thread_id.clone(),
        }
    }

    fn mark_active(&mut self) -> RoleStarted {
        let previous = self.started;
        self.started = RoleStarted::Active;
        previous
    }
}

pub(super) struct ResumeContext<'a> {
    pub(super) user_prompt: &'a str,
    pub(super) rules: &'a RepoRules,
    pub(super) plan_path: &'a Path,
    pub(super) roster: &'a [RoleAssignment],
    pub(super) round_prompt: &'a str,
}

pub(super) struct TurnContext<'a> {
    pub(super) ctx: &'a CrewRunContext,
    pub(super) run_id: &'a CrewRunId,
    pub(super) crew_thread_id: &'a ThreadId,
    pub(super) phase: TurnPhase,
    pub(super) step_starts_after: Seq,
    pub(super) resume: ResumeContext<'a>,
}

#[derive(Clone, Copy)]
pub(super) enum TurnPhase {
    Plan,
    Builder,
    Review,
    Decision,
}

pub(super) struct NudgePlan<'a> {
    pub(super) prompt: String,
    pub(super) nudge: &'static str,
    pub(super) missing_reason: &'a str,
}

pub(super) async fn run_turn_with_nudge<T>(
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
        | ThreadEventBody::ThreadRestored
        | ThreadEventBody::SettingsChanged { .. }
        | ThreadEventBody::ProviderError { .. }
        | ThreadEventBody::ProviderSession { .. }
        | ThreadEventBody::ContextCompacted { .. }
        | ThreadEventBody::CompactFailed { .. }
        | ThreadEventBody::HelperStarted { .. }
        | ThreadEventBody::HelperModelKnown { .. }
        | ThreadEventBody::HelperMessaged { .. }
        | ThreadEventBody::HelperStep { .. }
        | ThreadEventBody::HelperEnded { .. }
        | ThreadEventBody::WorkProven { .. }
        | ThreadEventBody::ReviewChanged { .. }
        | ThreadEventBody::ReviewChoiceChanged { .. }
        | ThreadEventBody::AdvisorChanged { .. }
        | ThreadEventBody::CrewApprovalRequested { .. }
        | ThreadEventBody::CrewApprovalResolved { .. }
        | ThreadEventBody::CrewQuestionAsked { .. }
        | ThreadEventBody::CrewQuestionResolved { .. }
        | ThreadEventBody::CrewContinuationChanged { .. } => Ok(()),
    }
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
        transition(
            turn.ctx,
            turn.run_id,
            wait_event(turn.phase, AgentWaitEvent::UsageLimitResumed),
        )
        .await?;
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

pub(super) async fn handle_turn_completed(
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
            wait_event(
                turn.phase,
                AgentWaitEvent::UsageLimitHit {
                    resume: UsageLimitResume::from_reset_time(resets_at),
                },
            ),
        )
        .await?;
        return Ok(None);
    }
    Err(CrewRunnerError::TurnFailed(format!("{outcome:?}")))
}

fn drain_tool_events(
    receiver: &mut RunToolReceiver,
    thread_id: &ThreadId,
    actions: &mut Vec<CrewToolAction>,
) {
    while let Ok(event) = receiver.try_recv() {
        if event.member.thread_id == *thread_id {
            actions.push(event.action);
        }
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

pub(super) async fn sync_role_session(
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

pub(super) async fn refresh_roster(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
    roster: &mut [RoleAssignment],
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

pub(super) fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub(super) fn role_turn_text(
    session: &mut RoleSession,
    role: CrewRole,
    prompt: &str,
    rules: &RepoRules,
    plan_path: &Path,
    roster: &[RoleAssignment],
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

    use kratos_protocol::ThreadSettings;
    use kratos_protocol::crews::RosterSlotId;
    use kratos_store::NewCrewMember;

    use crate::crews::test_support::{create_test_thread, sample_role, seed_run, test_context};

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
        let mut roster = vec![session.assignment.clone()];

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
}
