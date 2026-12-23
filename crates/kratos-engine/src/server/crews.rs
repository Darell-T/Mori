use axum::body::Body;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use kratos_protocol::crews::{
    ContractAnswerRequest, CrewRunId, CrewToolOutcome, CrewToolRequest, DisputeRulingRequest,
    McpToolCatalog,
};

use super::acting;
use super::auth::KeyHolder;
use super::json::read_json;
use super::{ApiError, ServerState, json_reply, path};
use crate::crews::{ThreadKind, thread_kind, tools_for_role};

pub(super) async fn resume(
    State(state): State<ServerState>,
    id: Result<Path<CrewRunId>, PathRejection>,
) -> Result<Response, ApiError> {
    let resumed = state.crew_runs.resume(path(id)?).await?;
    Ok(json_reply(StatusCode::OK, &resumed.run))
}

pub(super) async fn answer_contract(
    State(state): State<ServerState>,
    id: Result<Path<CrewRunId>, PathRejection>,
    body: Body,
) -> Result<Response, ApiError> {
    let run_id = path(id)?;
    let request: ContractAnswerRequest = read_json(body).await?;
    let answered = state.crew_runs.answer_contract(run_id, request).await?;
    Ok(json_reply(StatusCode::OK, &answered.run))
}

pub(super) async fn rule_on_dispute(
    State(state): State<ServerState>,
    id: Result<Path<CrewRunId>, PathRejection>,
    body: Body,
) -> Result<Response, ApiError> {
    let run_id = path(id)?;
    let request: DisputeRulingRequest = read_json(body).await?;
    let ruled = state.crew_runs.rule_on_dispute(run_id, request).await?;
    Ok(json_reply(StatusCode::OK, &ruled.run))
}

pub(super) async fn mcp_tools(
    State(state): State<ServerState>,
    holder: KeyHolder,
) -> Result<Response, ApiError> {
    let thread_id = acting::acting_thread(&state, holder).await?;
    let catalog = match thread_kind(&state.store, &thread_id).await? {
        ThreadKind::Normal => McpToolCatalog::Normal,
        ThreadKind::Crew(member) => McpToolCatalog::Crew {
            role: member.role,
            tools: tools_for_role(member.role),
        },
    };
    Ok(json_reply(StatusCode::OK, &catalog))
}

pub(super) async fn mcp_call(
    State(state): State<ServerState>,
    holder: KeyHolder,
    body: Body,
) -> Result<Response, ApiError> {
    let thread_id = acting::acting_thread(&state, holder).await?;
    let request: CrewToolRequest = read_json(body).await?;
    let member = match thread_kind(&state.store, &thread_id).await? {
        ThreadKind::Crew(member) => member,
        ThreadKind::Normal => {
            return Err(acting::forbidden("Only crew threads can call crew tools."));
        }
    };
    let outcome = state
        .crew_tools
        .call(&state.store, &member, request)
        .await?;
    match outcome {
        CrewToolOutcome::Refused { error } => Err(acting::forbidden(&error)),
        other => Ok(json_reply(StatusCode::OK, &other)),
    }
}
