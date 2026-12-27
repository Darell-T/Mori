use kratos_crews::run::{DecisionEvent, PartEvent, PhaseEvent, PlanEvent, ReviewEvent, RunEvent};
use kratos_protocol::crews::{
    CrewFeedKind, CrewRole, CrewRunId, NonEmpty, PartId, RosterSlotId, UserRequestId,
};
use kratos_protocol::{
    Approval, ApprovalId, ApprovalRequest, Question, QuestionId, ThreadEventBody, ThreadId,
};

use crate::crews::agent_waits::{SINGLE_PART_ID, current_agent_wait, has_pending_request};
use crate::crews::runner::{CrewRunnerError, append_feed_entry, transition};
use crate::crews::turns::{RoleSession, TurnContext, TurnPhase};

pub(super) async fn handle_user_input_event(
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
        | ThreadEventBody::ThreadRestored
        | ThreadEventBody::WorkProven { .. }
        | ThreadEventBody::ReviewChanged { .. }
        | ThreadEventBody::ReviewChoiceChanged { .. }
        | ThreadEventBody::AdvisorChanged { .. }
        | ThreadEventBody::ContextCompacted { .. }
        | ThreadEventBody::CompactFailed { .. }
        | ThreadEventBody::HelperStarted { .. }
        | ThreadEventBody::HelperModelKnown { .. }
        | ThreadEventBody::HelperMessaged { .. }
        | ThreadEventBody::HelperStep { .. }
        | ThreadEventBody::HelperEnded { .. }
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

pub(super) async fn drain_unclosed_user_requests(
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

#[cfg(test)]
mod tests {
    use super::*;

    use kratos_crews::run::BaseBranchEvent;
    use kratos_protocol::crews::PartState;
    use kratos_protocol::{Provider, Seq, TurnOutcome};

    use crate::crews::agent_waits::{ActiveAgentWait, active_agent_wait};
    use crate::crews::build_step::single_part;
    use crate::crews::prompts::RepoRules;
    use crate::crews::test_support::{create_test_thread, sample_role, seed_run, test_context};
    use crate::crews::turns::{ResumeContext, handle_turn_completed};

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
            item_id: None,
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
}
