use axum::body::Body;
use axum::extract::State;
use axum::response::Response;
use kratos_protocol::HandOffThread;

use super::helper_threads::helper_threads;
use super::json::read_json;
use super::threads::details;
use super::{ApiError, ServerState, ThreadPath, path};
use crate::helper_threads::WorkGiver;

pub(super) async fn hand_off(
    State(state): State<ServerState>,
    id: ThreadPath,
    body: Body,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let request: HandOffThread = read_json(body).await?;
    let stored = state.active_provider_thread(&thread_id).await?;
    let lookup = thread_id.clone();
    let role = state
        .store
        .call(move |store| store.helper_of(&lookup))
        .await?;
    let helpers = helper_threads(&state);
    let before = helpers.last_seq(&thread_id).await?;
    helpers
        .hand_off(stored, request, role.as_ref().map(|role| role.kind))
        .await?;
    if let Some(role) = role {
        let giver = WorkGiver::Agent {
            thread_id: role.parent,
            asked: String::new(),
        };
        helpers
            .follow_if_helper_works(&thread_id, before, giver)
            .await?;
    }
    details(&state, thread_id, None).await
}
