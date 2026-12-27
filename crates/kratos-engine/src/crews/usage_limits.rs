use kratos_crews::run::AgentWaitEvent;
use kratos_protocol::crews::{CrewFeedKind, UsageLimitResume};
use kratos_protocol::{
    Continuation, ContinuationState, PauseReason, ThreadEventBody, ThreadId, Timestamp,
};

use crate::crews::agent_waits::{ActiveAgentWait, current_agent_wait, wait_event};
use crate::crews::runner::{CrewRunContext, CrewRunnerError, append_feed_entry, transition};
use crate::crews::turns::{RoleSession, TurnContext};

pub(super) async fn resume_after_limit_if_needed(
    turn: &TurnContext<'_>,
) -> Result<(), CrewRunnerError> {
    let wait = current_agent_wait(turn).await?;
    if matches!(wait, ActiveAgentWait::PausedForUsageLimit(_)) {
        transition(
            turn.ctx,
            turn.run_id,
            wait_event(turn.phase, AgentWaitEvent::UsageLimitResumed),
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn handle_continuation_changed(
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
                wait_event(
                    turn.phase,
                    AgentWaitEvent::UsageLimitHit {
                        resume: UsageLimitResume::from_reset_time(continuation.resets_at.clone()),
                    },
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
        wait_event(
            turn.phase,
            AgentWaitEvent::UsageLimitHit {
                resume: UsageLimitResume::NeedsYou(continuation_id),
            },
        ),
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
        transition(
            turn.ctx,
            turn.run_id,
            wait_event(turn.phase, AgentWaitEvent::UsageLimitResumed),
        )
        .await?;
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

async fn surface_continuation_on_crew(
    turn: &TurnContext<'_>,
    session: &RoleSession,
    continuation: Continuation,
) -> Result<(), CrewRunnerError> {
    if session.thread_id == *turn.crew_thread_id {
        return Ok(());
    }
    let event = ThreadEventBody::CrewContinuationChanged {
        member: session.member(turn.run_id),
        continuation: Box::new(continuation),
    };
    turn.ctx
        .hub
        .append(turn.crew_thread_id.clone(), event)
        .await?;
    Ok(())
}

pub(super) async fn handle_thread_paused(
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
            wait_event(
                turn.phase,
                AgentWaitEvent::UsageLimitHit {
                    resume: UsageLimitResume::from_reset_time(resets_at),
                },
            ),
        )
        .await?;
    }
    Ok(())
}

pub(super) enum LimitPause {
    None,
    UsageLimit(Option<Timestamp>),
}

pub(super) async fn paused_for_usage_limit(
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

#[cfg(test)]
mod tests {
    use super::*;

    use kratos_protocol::crews::CrewRole;
    use kratos_protocol::{Provider, Seq, TurnOutcome};

    use crate::crews::agent_waits::active_agent_wait;
    use crate::crews::prompts::RepoRules;
    use crate::crews::test_support::{create_test_thread, sample_role, seed_run, test_context};
    use crate::crews::turns::{ResumeContext, TurnPhase, handle_turn_completed};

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
}
