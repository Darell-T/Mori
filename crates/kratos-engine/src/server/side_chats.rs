use std::path::Path as FilePath;

use axum::body::Body;
use axum::extract::State;
use axum::response::Response;
use kratos_protocol::{
    CreateThread, MessageId, MessageInput, MessageOrigin, Place, PlaceRequest, RequiredText,
    StartSideChat, ThreadId, ThreadSettings,
};
use kratos_store::{NewThread, Promoted, ProviderThread};
use uuid::Uuid;

use super::json::read_json;
use super::threads::details;
use super::{ApiError, ServerState, ThreadPath, path};
use crate::handoff::{Reader, packet_for};

pub(super) async fn start(
    State(state): State<ServerState>,
    id: ThreadPath,
    body: Body,
) -> Result<Response, ApiError> {
    let parent_id = path(id)?;
    let StartSideChat { title, input } = read_json(body).await?;
    if input.is_empty() {
        return Err(ApiError::bad_request("input: must not be empty"));
    }
    let parent = state.active_provider_thread(&parent_id).await?;
    let settings = ThreadSettings {
        plan_mode: true,
        ..parent.settings.clone()
    };
    let agent = state.agent_of(parent.thread.provider)?;
    agent.check_settings(settings.clone()).await?;
    let packet = packet_for(
        &state.store,
        &state.worktrees,
        &parent,
        &Reader::SideChat(&parent_id),
    )
    .await?;
    let request = CreateThread {
        workspace_id: parent.thread.workspace_id.clone(),
        title,
        provider: parent.thread.provider,
        settings: Some(settings),
        place: None,
    };
    let side_chat = create_beside(&state, &parent, request).await?;
    let mut opening = vec![MessageInput::Text { text: packet }];
    opening.extend(input);
    agent
        .send(
            side_chat.clone(),
            MessageId::new(Uuid::new_v4().to_string()),
            opening,
            MessageOrigin::SideChat { parent: parent_id },
        )
        .await?;
    details(&state, side_chat, None).await
}

async fn create_beside(
    state: &ServerState,
    parent: &ProviderThread,
    request: CreateThread,
) -> Result<ThreadId, ApiError> {
    let workspace_id = request.workspace_id.clone();
    let workspace = state
        .store
        .call(move |store| store.workspace(&workspace_id))
        .await?;
    let place = state
        .worktrees
        .prepare(
            &state.store,
            FilePath::new(&workspace.path),
            &same_place(&parent.place)?,
            request.title.as_str(),
        )
        .await?;
    let parent_id = parent.thread.id.clone();
    let thread = state
        .store
        .call(move |store| {
            store.insert_thread(&NewThread::SideChatOf(&parent_id), &request, &place)
        })
        .await?;
    Ok(thread.id)
}

fn same_place(parent: &Place) -> Result<PlaceRequest, ApiError> {
    match parent {
        Place::ProjectFolder => Ok(PlaceRequest::ProjectFolder),
        Place::Worktree(worktree) => RequiredText::new(&worktree.path)
            .map(|path| PlaceRequest::ExistingWorktree { path })
            .ok_or_else(|| ApiError::conflict("The thread's folder has no name")),
    }
}

pub(super) async fn promote(
    State(state): State<ServerState>,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let stored = state.active_provider_thread(&thread_id).await?;
    let side_chat = thread_id.clone();
    let promoted = state
        .store
        .call(move |store| store.promote_side_chat(&side_chat))
        .await?;
    if promoted == Promoted::WasNoSideChat {
        return Err(ApiError::conflict("This thread is not a side chat."));
    }
    let settings = ThreadSettings {
        plan_mode: false,
        ..stored.settings
    };
    state
        .agent(&thread_id)
        .await?
        .set_settings(thread_id.clone(), settings)
        .await?;
    details(&state, thread_id, None).await
}

pub(super) async fn refuse_changes_from_side_chat(
    state: &ServerState,
    thread_id: &ThreadId,
    settings: &ThreadSettings,
) -> Result<(), ApiError> {
    if settings.plan_mode {
        return Ok(());
    }
    let lookup = thread_id.clone();
    match state
        .store
        .call(move |store| store.side_chat_of(&lookup))
        .await?
    {
        Some(_) => Err(ApiError::conflict(
            "A side chat only reads. Promote it to a thread first.",
        )),
        None => Ok(()),
    }
}
