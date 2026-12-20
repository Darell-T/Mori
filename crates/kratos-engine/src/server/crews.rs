use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use kratos_protocol::crews::{CrewToolOutcome, CrewToolRequest, McpToolCatalog};

use super::acting;
use super::json::read_json;
use super::{ApiError, ServerState, json_reply};
use crate::crews::tools_for_role;

pub(super) async fn mcp_tools(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let thread_id = acting::acting_thread(&state, &headers).await?;
    let member = state
        .store
        .call(move |store| store.crew_member_by_thread(&thread_id))
        .await?;
    let catalog = match member {
        None => McpToolCatalog::Normal,
        Some(member) => McpToolCatalog::Crew {
            role: member.role,
            tools: tools_for_role(member.role),
        },
    };
    Ok(json_reply(StatusCode::OK, &catalog))
}

pub(super) async fn mcp_call(
    State(state): State<ServerState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let thread_id = acting::acting_thread(&state, &headers).await?;
    let request: CrewToolRequest = read_json(body).await?;
    let member = state
        .store
        .call(move |store| store.crew_member_by_thread(&thread_id))
        .await?
        .ok_or_else(|| acting::forbidden("Only crew threads can call crew tools."))?;
    let outcome = state
        .crew_tools
        .call(&state.store, &member, request)
        .await?;
    match outcome {
        CrewToolOutcome::Refused { error } => Err(acting::forbidden(&error)),
        other => Ok(json_reply(StatusCode::OK, &other)),
    }
}
