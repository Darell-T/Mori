mod advice;
mod asking;
mod rules;
mod sending;
mod thread;
mod watching;

use axum::body::Body;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use kratos_protocol::{
    AdvisorLooks, AdvisorSettings, AdvisorStatus, ChatAdvisor, SetChatAdvisor, ThreadEventBody,
    ThreadId,
};
use kratos_store::{Store, StoreError};

use super::json::read_json;
use super::{ApiError, ServerState, ThreadPath, json_reply, path};

pub(super) use watching::watch;

pub(super) async fn settings(State(state): State<ServerState>) -> Result<Response, ApiError> {
    let settings = state.store.call(|store| store.advisor_settings()).await?;
    Ok(json_reply(StatusCode::OK, &settings))
}

pub(super) async fn set_settings(
    State(state): State<ServerState>,
    body: Body,
) -> Result<Response, ApiError> {
    let settings: AdvisorSettings = read_json(body).await?;
    settings.validate().map_err(ApiError::bad_request)?;
    state
        .store
        .call(move |store| store.set_advisor_settings(&settings))
        .await?;
    leave_threads_no_longer_watched(&state).await?;
    Ok(json_reply(StatusCode::OK, &settings))
}

pub(super) async fn of_chat(
    State(state): State<ServerState>,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    advisor_reply(&state, path(id)?).await
}

pub(super) async fn set_for_chat(
    State(state): State<ServerState>,
    id: ThreadPath,
    body: Body,
) -> Result<Response, ApiError> {
    let chat = path(id)?;
    let SetChatAdvisor { is_on } = read_json(body).await?;
    let lookup = chat.clone();
    let is_own_chat = state
        .store
        .call(move |store| choose_for_chat(store, &lookup, is_on))
        .await?;
    if !is_own_chat {
        return Err(ApiError::conflict(
            "A helper follows its chat. Turn the advisor on or off there.",
        ));
    }
    if is_on {
        show_if_it_looks_at_every_step(&state, &chat).await?;
    } else {
        leave(&state, &chat).await?;
        leave_threads_no_longer_watched(&state).await?;
    }
    advisor_reply(&state, chat).await
}

async fn leave_threads_no_longer_watched(state: &ServerState) -> Result<(), ApiError> {
    let no_longer_watched = state
        .store
        .call(|store| {
            let mut left = Vec::new();
            for watched in store.threads_with_an_advisor()? {
                if !store.has_advisor_on(&watched)? {
                    left.push(watched);
                }
            }
            Ok::<_, StoreError>(left)
        })
        .await?;
    for watched in no_longer_watched {
        leave(state, &watched).await?;
    }
    Ok(())
}

async fn leave(state: &ServerState, chat: &ThreadId) -> Result<(), ApiError> {
    thread::retire(state, chat).await?;
    show(state, chat, AdvisorStatus::Away).await
}

fn choose_for_chat(store: &Store, chat: &ThreadId, is_on: bool) -> Result<bool, StoreError> {
    store.provider_thread(chat)?;
    let is_own_chat = store.helper_of(chat)?.is_none();
    if is_own_chat {
        store.set_chat_advisor(chat, is_on)?;
    }
    Ok(is_own_chat)
}

async fn show_if_it_looks_at_every_step(
    state: &ServerState,
    chat: &ThreadId,
) -> Result<(), ApiError> {
    let settings = state.store.call(|store| store.advisor_settings()).await?;
    if settings.looks == AdvisorLooks::AfterEveryStep {
        let watching = watching_status(state, chat).await?;
        show(state, chat, watching).await?;
    }
    Ok(())
}

async fn advisor_reply(state: &ServerState, chat: ThreadId) -> Result<Response, ApiError> {
    let advisor = state
        .store
        .call(move |store| {
            store.provider_thread(&chat)?;
            let is_on = store.has_advisor_on(&chat)?;
            let status = if is_on {
                store.advisor_status(&chat)?
            } else {
                AdvisorStatus::Away
            };
            Ok::<_, StoreError>(ChatAdvisor { is_on, status })
        })
        .await?;
    Ok(json_reply(StatusCode::OK, &advisor))
}

async fn watching_status(
    state: &ServerState,
    watched: &ThreadId,
) -> Result<AdvisorStatus, ApiError> {
    let chosen = thread::chosen_model(state, watched).await?;
    Ok(AdvisorStatus::Watching {
        provider: chosen.provider,
        model: chosen.model,
    })
}

async fn show(
    state: &ServerState,
    watched: &ThreadId,
    status: AdvisorStatus,
) -> Result<(), ApiError> {
    let lookup = watched.clone();
    let shown = state
        .store
        .call(move |store| store.advisor_status(&lookup))
        .await?;
    if shown != status {
        state
            .hub
            .append(watched.clone(), ThreadEventBody::AdvisorChanged { status })
            .await?;
    }
    Ok(())
}
