use std::path::Path as FilePath;

use axum::body::Body;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use kratos_protocol::{
    AccessLimit, ArchiveThread, ArchivedThread, CreateThread, ListEvents, ListThreads,
    PlaceRequest, Seq, ThreadId,
};
use kratos_store::{NewPlace, ProviderThread, StoreError, ThreadWrite};

use super::acting::RequestActor;
use super::auth::KeyHolder;
use super::helper_threads::helper_threads;
use super::json::read_json;
use super::{ApiError, ServerState, ThreadPath, json_reply, path};
use crate::hub::PAGE_BYTES;

pub(super) async fn list_threads(
    State(state): State<ServerState>,
    query: Result<Query<ListThreads>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(ListThreads {
        workspace_id,
        summary,
    }) = query.map_err(|rejection| ApiError::bad_request(rejection.body_text()))?;
    if summary {
        let summaries = state
            .store
            .call(move |store| store.thread_summaries(&workspace_id))
            .await?;
        return Ok(json_reply(StatusCode::OK, &summaries));
    }
    let threads = state
        .store
        .call(move |store| store.list_threads(&workspace_id))
        .await?;
    Ok(json_reply(StatusCode::OK, &threads))
}

pub(super) async fn create_thread(
    State(state): State<ServerState>,
    actor: RequestActor,
    body: Body,
) -> Result<Response, ApiError> {
    let request: CreateThread = read_json(body).await?;
    let requested_place = actor.authorize_thread_creation(
        &request.workspace_id,
        &request.settings_or_default(),
        request.place.clone(),
    )?;
    if let Some(settings) = &request.settings {
        state
            .agent_of(request.provider)?
            .check_settings(settings.clone())
            .await?;
    }
    let place = prepare_place(&state, &request, &requested_place).await?;
    let created_worktree = match &place {
        NewPlace::Created(id) => Some(id.clone()),
        _ => None,
    };
    let thread = match state
        .store
        .call(move |store| store.create_thread(&request, &place))
        .await
    {
        Ok(thread) => thread,
        Err(error) => {
            if let Some(id) = created_worktree {
                state.worktrees.clean_up_unused(&state.store, id).await;
            }
            return Err(error.into());
        }
    };
    Ok(json_reply(StatusCode::CREATED, &thread))
}

async fn prepare_place(
    state: &ServerState,
    request: &CreateThread,
    place: &PlaceRequest,
) -> Result<NewPlace, ApiError> {
    let workspace_id = request.workspace_id.clone();
    let workspace = state
        .store
        .call(move |store| store.workspace(&workspace_id))
        .await?;
    let project = FilePath::new(&workspace.path);
    Ok(state
        .worktrees
        .prepare(&state.store, project, place, request.title.as_str())
        .await?)
}

pub(super) async fn archive_thread(
    State(state): State<ServerState>,
    id: ThreadPath,
    body: Body,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let ArchiveThread { files } = read_json(body).await?;
    let lookup = thread_id.clone();
    let stored = state
        .store
        .call(move |store| store.provider_thread(&lookup))
        .await?;
    let agent = state.providers.agent(stored.thread.provider).ok();
    if let Some(agent) = &agent {
        agent.refuse_while_running(thread_id.clone()).await?;
    }
    let thread = archive_without_helpers(&state, &thread_id).await?;
    state.test_runs.stop(&thread_id).await;
    if let Some(agent) = &agent {
        agent.close_thread(thread_id).await?;
    }
    let cleanup = state
        .worktrees
        .clean_up(&state.store, &thread.place, files)
        .await?;
    Ok(json_reply(StatusCode::OK, &ArchivedThread { cleanup }))
}

pub(super) async fn archive_without_helpers(
    state: &ServerState,
    thread_id: &ThreadId,
) -> Result<ProviderThread, ApiError> {
    archive_by(state, thread_id, |write| write.archive()).await
}

pub(super) async fn archive_if_active(
    state: &ServerState,
    thread_id: &ThreadId,
) -> Result<ProviderThread, ApiError> {
    archive_by(state, thread_id, |write| {
        let is_archived = write.provider_thread()?.lifecycle.is_archived();
        if is_archived {
            return Err(StoreError::ThreadArchived(write.thread_id().clone()));
        }
        write.archive()
    })
    .await
}

async fn archive_by(
    state: &ServerState,
    thread_id: &ThreadId,
    archive: impl FnOnce(&mut ThreadWrite<'_>) -> Result<ProviderThread, StoreError> + Send + 'static,
) -> Result<ProviderThread, ApiError> {
    let _stopping = state.chat_stops.begin(thread_id);
    helper_threads(state).stop_helpers_of(thread_id).await?;
    let archived = state.hub.write(thread_id.clone(), archive).await?;
    state.runaway.forget(thread_id);
    Ok(archived.value)
}

pub(super) async fn restore_thread(
    State(state): State<ServerState>,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let archived = state.provider_thread(&thread_id).await?;
    state.worktrees.wait_for_removal(&archived.place).await;
    let thread = state
        .hub
        .write(thread_id.clone(), |write| write.restore())
        .await?
        .value
        .thread;
    let workspace = state
        .store
        .call(move |store| store.workspace(&thread.workspace_id))
        .await?;
    if let Err(error) = state
        .worktrees
        .bring_back(
            &state.store,
            FilePath::new(&workspace.path),
            &archived.place,
        )
        .await
    {
        eprintln!("Restored the thread {thread_id} without its worktree: {error}");
    }
    details(&state, thread_id, None).await
}

pub(super) async fn thread_details(
    State(state): State<ServerState>,
    holder: KeyHolder,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let access = if holder == KeyHolder::Agent(thread_id.clone()) {
        RequestActor::load(&state, holder)
            .await?
            .access_when_reading_itself(&thread_id)
    } else {
        None
    };
    details(&state, thread_id, access).await
}

pub(super) async fn details(
    state: &ServerState,
    thread_id: ThreadId,
    access: Option<AccessLimit>,
) -> Result<Response, ApiError> {
    let mut details = state
        .store
        .call(move |store| store.thread_details(&thread_id))
        .await?;
    if let Some(access) = access {
        details.settings.permission = access.permission;
        details.settings.plan_mode = access.plan_mode;
    }
    Ok(json_reply(StatusCode::OK, &details))
}

pub(super) async fn thread_events(
    State(state): State<ServerState>,
    id: ThreadPath,
    query: Result<Query<ListEvents>, QueryRejection>,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let Query(ListEvents { after }) =
        query.map_err(|rejection| ApiError::bad_request(rejection.body_text()))?;
    let events = state
        .store
        .call(move |store| {
            store.provider_thread(&thread_id)?;
            store.events_after(&thread_id, after.unwrap_or(Seq::BEFORE_FIRST), PAGE_BYTES)
        })
        .await?;
    Ok(json_reply(StatusCode::OK, &events))
}
