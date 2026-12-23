use axum::body::Body;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use kratos_protocol::SetToolRule;

use super::json::read_json;
use super::{ApiError, ServerState, json_reply};

pub(super) async fn list(State(state): State<ServerState>) -> Result<Response, ApiError> {
    let rules = state.store.call(|store| store.tool_rules()).await?;
    Ok(json_reply(StatusCode::OK, &rules))
}

pub(super) async fn set(
    State(state): State<ServerState>,
    body: Body,
) -> Result<Response, ApiError> {
    let request: SetToolRule = read_json(body).await?;
    let rules = state
        .store
        .call(move |store| store.set_tool_rule(&request))
        .await?;
    Ok(json_reply(StatusCode::OK, &rules))
}
