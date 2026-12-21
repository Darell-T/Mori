use std::time::Duration;

use axum::body::Body;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use kratos_protocol::{
    AnswerQuestion, ApprovalId, ContinuationId, DecideApproval, MessageId, QuestionId, QueueFull,
    SendMessage, ThreadSettings,
};
use uuid::Uuid;

use super::acting::RequestActor;
use super::json::read_json;
use super::threads::details;
use super::{ApiError, MessagePath, ServerState, ThreadPath, json_reply, path};
use crate::providers::claude::ClaudeProvider;
use crate::providers::{MAX_PENDING_MESSAGES, Sent};
use crate::scheduler::SchedulerHandle;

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
    let SendMessage { message_id, input } = read_json(body).await?;
    let message_id = message_id.unwrap_or_else(|| MessageId::new(Uuid::new_v4().to_string()));
    Ok(sent_reply(
        agent.send(thread_id, message_id, input, origin).await?,
    ))
}

fn sent_reply(sent: Sent) -> Response {
    match sent {
        Sent::Queued(message) => json_reply(StatusCode::CREATED, &message),
        Sent::Existing(message) => json_reply(StatusCode::OK, &message),
        Sent::Full { pending } => json_reply(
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
    let message = match action {
        MessageAction::Steer => agent.steer(thread_id, message_id).await,
        MessageAction::Remove => agent.remove(thread_id, message_id).await,
        MessageAction::Retry => agent.retry(thread_id, message_id).await,
        MessageAction::Discard => agent.discard(thread_id, message_id).await,
    }?;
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
    state
        .agent(&thread_id)
        .await?
        .resume(thread_id.clone())
        .await?;
    details(&state, thread_id, None).await
}

pub(super) async fn put_settings(
    State(state): State<ServerState>,
    id: ThreadPath,
    body: Body,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let settings: ThreadSettings = read_json(body).await?;
    let crew_member = crew_member_for_settings(&state, &thread_id, &settings).await?;
    let agent = state.agent(&thread_id).await?;
    agent
        .set_settings(thread_id.clone(), settings.clone())
        .await?;
    if let Some(member) = crew_member {
        sync_crew_member_settings(&state, &thread_id, member, settings).await?;
    }
    details(&state, thread_id, None).await
}

async fn crew_member_for_settings(
    state: &ServerState,
    thread_id: &kratos_protocol::ThreadId,
    settings: &ThreadSettings,
) -> Result<Option<kratos_store::CrewMemberRecord>, ApiError> {
    let crate::crews::ThreadKind::Crew(member) =
        crate::crews::thread_kind(&state.store, thread_id).await?
    else {
        return Ok(None);
    };
    let current = state.active_provider_thread(thread_id).await?;
    validate_crew_settings(&current.settings, settings)?;
    Ok(Some(member))
}

async fn sync_crew_member_settings(
    state: &ServerState,
    thread_id: &kratos_protocol::ThreadId,
    member: kratos_store::CrewMemberRecord,
    settings: ThreadSettings,
) -> Result<(), ApiError> {
    let model = settings
        .model
        .map(kratos_protocol::RequiredText::into_string)
        .unwrap_or(member.model);
    let effort = settings.effort.unwrap_or(member.effort);
    let lookup = thread_id.clone();
    state
        .store
        .call(move |store| {
            store.update_crew_member_runtime(&lookup, member.provider, &model, effort)
        })
        .await?;
    Ok(())
}

fn validate_crew_settings(
    current: &ThreadSettings,
    requested: &ThreadSettings,
) -> Result<(), ApiError> {
    let fixed_unchanged = requested.permission == current.permission
        && requested.plan_mode == current.plan_mode
        && requested.context_limit_tokens == current.context_limit_tokens
        && requested.report_format == current.report_format;
    if !fixed_unchanged {
        return Err(ApiError::conflict(
            "Only model and effort can be changed on a crew thread.",
        ));
    }
    if requested.model.is_none() {
        return Err(ApiError::conflict("Crew threads must specify a model."));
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
    let (provider, access_limit) = actor
        .authorize_question_answer(&state, &question_id)
        .await?;
    let agent = state.agent_of(provider)?;
    let AnswerQuestion { answers } = read_json(body).await?;
    let outcome = agent.answer(question_id, answers, access_limit).await?;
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
        if let Ok(claude) = &state.providers.claude {
            let _ = tokio::time::timeout(USAGE_REFRESH_WAIT, claude.refresh_account_usage()).await;
        }
    };
    tokio::join!(codex, claude);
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
