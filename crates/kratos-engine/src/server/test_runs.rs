use std::path::Path as FilePath;

use axum::body::Body;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use kratos_protocol::{RunTests, SetProjectTests, Workspace, WorkspaceId};

use super::json::read_json;
use super::{ApiError, ServerState, ThreadPath, json_reply, path};
use crate::work_proof::project_tests;
use crate::worktrees::check_still_there;

pub(super) async fn of_every_project(
    State(state): State<ServerState>,
) -> Result<Response, ApiError> {
    let workspaces = state.store.call(|store| store.list_workspaces()).await?;
    let mut projects = Vec::with_capacity(workspaces.len());
    for Workspace { id, path, .. } in workspaces {
        projects.push(project_tests(&state.store, &id, FilePath::new(&path)).await?);
    }
    Ok(json_reply(StatusCode::OK, &projects))
}

pub(super) async fn set_for_project(
    State(state): State<ServerState>,
    id: Result<Path<WorkspaceId>, PathRejection>,
    body: Body,
) -> Result<Response, ApiError> {
    let workspace_id = path(id)?;
    let chosen: SetProjectTests = read_json(body).await?;
    let lookup = workspace_id.clone();
    let workspace = state
        .store
        .call(move |store| {
            store.set_project_tests(&lookup, &chosen)?;
            store.workspace(&lookup)
        })
        .await?;
    let saved = project_tests(&state.store, &workspace_id, FilePath::new(&workspace.path)).await?;
    Ok(json_reply(StatusCode::OK, &saved))
}

pub(super) async fn running(
    State(state): State<ServerState>,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    Ok(json_reply(
        StatusCode::OK,
        &state.test_runs.running(&thread_id),
    ))
}

pub(super) async fn start(
    State(state): State<ServerState>,
    id: ThreadPath,
    body: Body,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let RunTests { command } = read_json(body).await?;
    let thread = state.active_provider_thread(&thread_id).await?;
    check_still_there(&state.store, &thread.place).await?;
    let started = state.test_runs.start(&thread, command).await?;
    Ok(json_reply(StatusCode::CREATED, &started))
}

pub(super) async fn stop(
    State(state): State<ServerState>,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    state.test_runs.stop(&thread_id).await;
    Ok(json_reply(
        StatusCode::OK,
        &state.test_runs.running(&thread_id),
    ))
}
