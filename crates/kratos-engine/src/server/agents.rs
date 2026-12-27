use kratos_store::Enqueued;
use std::time::Duration;

use axum::body::Body;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use kratos_protocol::{
    AnswerQuestion, ApprovalId, ContinuationId, DecideApproval, GetReady, MessageId, MessageInput,
    MessageOrigin, QuestionId, QueueFull, SendMessage, ThreadId, ThreadSettings,
};
use uuid::Uuid;

use super::acting::{QuestionToAnswer, RequestActor};
use super::giving_work::{ChatGivingWork, take_back_if_stopped};
use super::helper_threads::{
    cancel_continue_of_helper, helper_threads, refuse_changes_from_reader,
};
use super::json::read_json;
use super::side_chats::refuse_changes_from_side_chat;
use super::threads::details;
use super::{ApiError, MessagePath, ServerState, ThreadPath, json_reply, path};
use crate::handoff::input_text;
use crate::helper_threads::WorkGiver;
use crate::providers::claude::ClaudeProvider;
use crate::providers::{Agent, MAX_PENDING_MESSAGES};
use crate::scheduler::SchedulerHandle;
use crate::test_runs::with_test_news;

const USAGE_REFRESH_WAIT: Duration = Duration::from_secs(10);

pub(super) enum MessageAction {
    Steer,
    Remove,
    Retry,
    Discard,
}

pub(super) enum ScheduleAction {
    Schedule,
    Unschedule,
}

pub(super) async fn post_message(
    State(state): State<ServerState>,
    actor: RequestActor,
    id: ThreadPath,
    body: Body,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let target_thread = state.active_provider_thread(&thread_id).await?;
    let agent = state.agent_of(target_thread.thread.provider)?;
    let origin = actor.authorize_target_thread(&target_thread)?;
    let giving = ChatGivingWork::by_agent(&state, &actor)?;
    let message = read_message(&state, &thread_id, &origin, body).await?;
    let sent = send_and_follow(&state, &agent, &thread_id, message, origin).await?;
    let kept = match giving {
        Some(giving) => {
            giving
                .keep_message_unless_stopped_since(&state, &agent, &thread_id, sent)
                .await?
        }
        None => sent,
    };
    Ok(sent_reply(kept))
}

async fn read_message(
    state: &ServerState,
    thread_id: &ThreadId,
    origin: &MessageOrigin,
    body: Body,
) -> Result<SendMessage, ApiError> {
    let mut message: SendMessage = read_json(body).await?;
    let message_id = message.message_id.get_or_insert_with(new_message_id);
    if *origin == MessageOrigin::User {
        message.input = with_test_news(&state.store, thread_id, message_id, message.input).await?;
    }
    Ok(message)
}

async fn send_and_follow(
    state: &ServerState,
    agent: &Agent<'_>,
    thread_id: &ThreadId,
    message: SendMessage,
    origin: MessageOrigin,
) -> Result<Enqueued, ApiError> {
    let SendMessage { message_id, input } = message;
    let message_id = message_id.unwrap_or_else(new_message_id);
    let before = helper_threads(state).last_seq(thread_id).await?;
    let from = giver(&origin, &input);
    let sent = agent
        .send(thread_id.clone(), message_id, input, origin)
        .await?;
    if matches!(sent, Enqueued::Added(_)) {
        helper_threads(state)
            .follow_if_helper_works(thread_id, before, from)
            .await?;
    }
    Ok(sent)
}

fn new_message_id() -> MessageId {
    MessageId::new(Uuid::new_v4().to_string())
}

fn giver(origin: &MessageOrigin, input: &[MessageInput]) -> WorkGiver {
    match origin {
        MessageOrigin::Thread { thread_id, .. } => WorkGiver::Agent {
            thread_id: thread_id.clone(),
            asked: input_text(input),
        },
        _ => WorkGiver::User,
    }
}

fn sent_reply(sent: Enqueued) -> Response {
    match sent {
        Enqueued::Added(message) => json_reply(StatusCode::CREATED, &message),
        Enqueued::Existing(message) => json_reply(StatusCode::OK, &message),
        Enqueued::Full { pending } => json_reply(
            StatusCode::TOO_MANY_REQUESTS,
            &QueueFull {
                error: format!(
                    "The thread already holds {pending} messages; send again once one has run"
                ),
                queued: pending,
                limit: MAX_PENDING_MESSAGES,
            },
        ),
    }
}

pub(super) async fn message_action(
    state: ServerState,
    ids: MessagePath,
    action: MessageAction,
) -> Result<Response, ApiError> {
    let (thread_id, message_id) = path(ids)?;
    let agent = state.agent(&thread_id).await?;
    let before = helper_threads(&state).last_seq(&thread_id).await?;
    let target = thread_id.clone();
    let message = match action {
        MessageAction::Steer => agent.steer(target, message_id).await,
        MessageAction::Remove => agent.remove(target, message_id).await,
        MessageAction::Retry => agent.retry(target, message_id).await,
        MessageAction::Discard => agent.discard(target, message_id).await,
    }?;
    helper_threads(&state)
        .follow_if_helper_works(&thread_id, before, WorkGiver::User)
        .await?;
    Ok(json_reply(StatusCode::OK, &message))
}

pub(super) async fn stop(
    State(state): State<ServerState>,
    actor: RequestActor,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let target_thread = state.provider_thread(&thread_id).await?;
    actor.authorize_target_thread(&target_thread)?;
    let _stopping = state.chat_stops.begin(&thread_id);
    helper_threads(&state).stop_helpers_of(&thread_id).await?;
    cancel_continue_of_helper(&state, &thread_id).await?;
    state
        .agent_of(target_thread.thread.provider)?
        .stop(thread_id.clone())
        .await?;
    details(&state, thread_id, None).await
}

pub(super) async fn resume(
    State(state): State<ServerState>,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let before = helper_threads(&state).last_seq(&thread_id).await?;
    state
        .agent(&thread_id)
        .await?
        .resume(thread_id.clone())
        .await?;
    helper_threads(&state)
        .follow_if_helper_works(&thread_id, before, WorkGiver::User)
        .await?;
    details(&state, thread_id, None).await
}

pub(super) async fn compact(
    State(state): State<ServerState>,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    state
        .agent(&thread_id)
        .await?
        .compact(thread_id.clone())
        .await?;
    details(&state, thread_id, None).await
}

pub(super) async fn context(
    State(state): State<ServerState>,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let report = state.agent(&thread_id).await?.context(thread_id).await?;
    Ok(json_reply(StatusCode::OK, &report))
}

pub(super) async fn get_ready(
    State(state): State<ServerState>,
    body: Body,
) -> Result<Response, ApiError> {
    match read_json(body).await? {
        GetReady::NewChat { provider } => {
            state.providers.start_if_installed_since(provider).await?;
            state.agent_of(provider)?.get_ready(None).await?;
        }
        GetReady::Chat { thread_id } => {
            let agent = state.agent(&thread_id).await?;
            agent.get_ready(Some(thread_id)).await?;
        }
    }
    Ok(json_reply(StatusCode::OK, &serde_json::json!({})))
}

pub(super) async fn put_settings(
    State(state): State<ServerState>,
    id: ThreadPath,
    body: Body,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let settings: ThreadSettings = read_json(body).await?;
    validate_if_crew_thread(&state, &thread_id, &settings).await?;
    refuse_changes_from_side_chat(&state, &thread_id, &settings).await?;
    refuse_changes_from_reader(&state, &thread_id, &settings).await?;
    let agent = state.agent(&thread_id).await?;
    agent.set_settings(thread_id.clone(), settings).await?;
    details(&state, thread_id, None).await
}

async fn validate_if_crew_thread(
    state: &ServerState,
    thread_id: &kratos_protocol::ThreadId,
    settings: &ThreadSettings,
) -> Result<(), ApiError> {
    if !crate::crews::thread_kind(&state.store, thread_id)
        .await?
        .is_crew()
    {
        return Ok(());
    }
    let current = state.active_provider_thread(thread_id).await?;
    validate_crew_settings(&current.settings, settings)
}

fn validate_crew_settings(
    current: &ThreadSettings,
    requested: &ThreadSettings,
) -> Result<(), ApiError> {
    let fixed_unchanged = ThreadSettings {
        model: current.model.clone(),
        effort: current.effort,
        ..requested.clone()
    } == *current;
    if !fixed_unchanged {
        return Err(ApiError::conflict(
            "Only model and effort can be changed on a crew thread.",
        ));
    }
    if requested.model.is_none() {
        return Err(ApiError::conflict("Crew threads must specify a model."));
    }
    if requested.effort.is_none() {
        return Err(ApiError::conflict("Crew threads must specify an effort."));
    }
    Ok(())
}

pub(super) async fn skills(
    State(state): State<ServerState>,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let skills = state.agent(&thread_id).await?.skills(thread_id).await?;
    Ok(json_reply(StatusCode::OK, &skills))
}

pub(super) async fn decide(
    State(state): State<ServerState>,
    actor: RequestActor,
    id: Result<Path<ApprovalId>, PathRejection>,
    body: Body,
) -> Result<Response, ApiError> {
    let approval_id = path(id)?;
    let provider = actor
        .authorize_approval_decision(&state, &approval_id)
        .await?;
    let agent = state.agent_of(provider)?;
    let DecideApproval { decision } = read_json(body).await?;
    let outcome = agent.decide(approval_id, decision).await?;
    Ok(json_reply(StatusCode::OK, &outcome))
}

pub(super) async fn answer(
    State(state): State<ServerState>,
    actor: RequestActor,
    id: Result<Path<QuestionId>, PathRejection>,
    body: Body,
) -> Result<Response, ApiError> {
    let question_id = path(id)?;
    let giving = ChatGivingWork::by_agent(&state, &actor)?;
    let QuestionToAnswer {
        thread_id,
        provider,
        access_limit,
    } = actor
        .authorize_question_answer(&state, &question_id)
        .await?;
    let agent = state.agent_of(provider)?;
    let AnswerQuestion { answers } = read_json(body).await?;
    let helpers = helper_threads(&state);
    let before = helpers.last_seq(&thread_id).await?;
    let outcome = agent.answer(question_id, answers, access_limit).await?;
    helpers
        .follow_if_helper_works(&thread_id, before, WorkGiver::User)
        .await?;
    take_back_if_stopped(&state, giving, &thread_id).await?;
    Ok(json_reply(StatusCode::OK, &outcome))
}

pub(super) async fn schedule_action(
    state: ServerState,
    id: Result<Path<ContinuationId>, PathRejection>,
    action: ScheduleAction,
) -> Result<Response, ApiError> {
    let continuation_id = path(id)?;
    let scheduler = scheduler(&state)?;
    let continuation = match action {
        ScheduleAction::Schedule => scheduler.schedule(continuation_id).await?,
        ScheduleAction::Unschedule => scheduler.unschedule(continuation_id).await?,
    };
    Ok(json_reply(StatusCode::OK, &continuation))
}

fn scheduler(state: &ServerState) -> Result<&SchedulerHandle, ApiError> {
    state.scheduler.as_ref().ok_or_else(|| {
        ApiError::unavailable("Kratos cannot schedule continuations without Codex".to_owned())
    })
}

pub(super) async fn usage(State(state): State<ServerState>) -> Response {
    let codex = async {
        if let Ok(codex) = state.codex() {
            let _ = tokio::time::timeout(USAGE_REFRESH_WAIT, codex.refresh_usage()).await;
        }
    };
    let claude = async {
        if let Ok(claude) = state.providers.claude.as_ref() {
            let _ = tokio::time::timeout(USAGE_REFRESH_WAIT, claude.refresh_account_usage()).await;
        }
    };
    let antigravity = async {
        if let Ok(antigravity) = state.providers.antigravity.as_ref() {
            let _ = tokio::time::timeout(USAGE_REFRESH_WAIT, antigravity.refresh_usage()).await;
        }
    };
    tokio::join!(codex, claude, antigravity);
    json_reply(StatusCode::OK, &state.usage.report())
}

pub(super) async fn claude_cli(State(state): State<ServerState>) -> Result<Response, ApiError> {
    let claude = claude(&state)?;
    Ok(json_reply(StatusCode::OK, &claude.cli_release().await))
}

pub(super) async fn update_claude_cli(
    State(state): State<ServerState>,
) -> Result<Response, ApiError> {
    let claude = claude(&state)?;
    Ok(json_reply(StatusCode::OK, &claude.update_cli().await?))
}

fn claude(state: &ServerState) -> Result<&ClaudeProvider, ApiError> {
    state.providers.claude.as_ref().map_err(|missing| {
        ApiError::unavailable(format!("Claude threads are unavailable: {missing}"))
    })
}
