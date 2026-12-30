use std::collections::HashSet;
use std::path::Path as FilePath;

use axum::body::Body;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use kratos_protocol::{
    AgentItem, CappedText, CreateThread, Message, MessageId, MessageInput, MessageOrigin, Place,
    PlaceRequest, RequiredText, Seq, StartSideChat, ThreadEvent, ThreadEventBody, ThreadId,
    ThreadSettings,
};
use kratos_store::{Enqueued, NewThread, Promoted, ProviderThread, StoreError};
use uuid::Uuid;

use super::json::read_json;
use super::threads::{archive_if_active, details};
use super::{ApiError, ServerState, ThreadPath, json_reply, path};
use crate::handoff::{Reader, accepted_messages, input_text, packet_for};
use crate::providers::{Agent, ProviderError};

const MOST_BROUGHT_BACK: usize = 8 * 1024;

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
    let request = CreateThread {
        workspace_id: parent.thread.workspace_id.clone(),
        title,
        provider: parent.thread.provider,
        settings: Some(settings),
        place: None,
    };
    let side_chat = create_beside(&state, &parent, request).await?;
    let context = context_for(&state, &agent, &parent, &side_chat).await?;
    let mut opening = vec![MessageInput::Text { text: context }];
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

async fn context_for(
    state: &ServerState,
    agent: &Agent<'_>,
    parent: &ProviderThread,
    side_chat: &ThreadId,
) -> Result<RequiredText, ApiError> {
    let parent_id = &parent.thread.id;
    if agent.fork_for_side_chat(parent, side_chat).await {
        return Ok(fork_frame(parent_id));
    }
    let reader = Reader::SideChat(parent_id);
    Ok(packet_for(&state.store, &state.worktrees, parent, &reader).await?)
}

fn fork_frame(parent: &ThreadId) -> RequiredText {
    let frame = format!(
        "[Mori side chat forked from thread {parent}. Treat parent history as context only. \
         While this is a side chat, stay read-only. Change no files, run no mutating commands, \
         start no helpers, present no plan and use no question tools. Answer the user's next \
         message directly in plain text.]"
    );
    RequiredText::new(&frame).expect("the frame has words")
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

pub(super) async fn bring_into_main(
    State(state): State<ServerState>,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    let id = path(id)?;
    let side_chat = state.active_provider_thread(&id).await?;
    let parent = active_parent_of(&state, &id).await?;
    let parent_agent = state.agent_of(parent.thread.provider)?;
    let agent = state.agent_of(side_chat.thread.provider)?;
    let text = archive_with_summary(&state, &agent, &id).await?;
    let posted = post_from(&parent_agent, &id, parent.thread.id, text).await;
    settle_after_posting(&state, &agent, id, &posted).await?;
    Ok(json_reply(StatusCode::OK, &posted?))
}

async fn active_parent_of(
    state: &ServerState,
    side_chat: &ThreadId,
) -> Result<ProviderThread, ApiError> {
    let parent = parent_of(state, side_chat)
        .await?
        .ok_or_else(|| ApiError::conflict("This thread is not a side chat."))?;
    state.active_provider_thread(&parent).await
}

async fn archive_with_summary(
    state: &ServerState,
    agent: &Agent<'_>,
    side_chat: &ThreadId,
) -> Result<RequiredText, ApiError> {
    agent.stop(side_chat.clone()).await?;
    let summary = summary_of(state, side_chat).await?;
    archive_if_active(state, side_chat).await?;
    Ok(summary)
}

async fn summary_of(state: &ServerState, side_chat: &ThreadId) -> Result<RequiredText, ApiError> {
    let lookup = side_chat.clone();
    let events = state
        .store
        .call(move |store| store.events_after(&lookup, Seq::BEFORE_FIRST, usize::MAX))
        .await?;
    brought_back(side_chat, &events)
        .ok_or_else(|| ApiError::conflict("This side chat has nothing to bring back yet."))
}

async fn settle_after_posting(
    state: &ServerState,
    agent: &Agent<'_>,
    side_chat: ThreadId,
    posted: &Result<Message, ApiError>,
) -> Result<(), ApiError> {
    if posted.is_err() {
        state
            .hub
            .write(side_chat, |write| write.restore().map(drop))
            .await?;
    } else if let Err(error) = agent.close_thread(side_chat.clone()).await {
        eprintln!("the side chat {side_chat} went back, but its session stayed open: {error}");
    }
    Ok(())
}

async fn post_from(
    parent_agent: &Agent<'_>,
    side_chat: &ThreadId,
    parent: ThreadId,
    text: RequiredText,
) -> Result<Message, ApiError> {
    let sent = parent_agent
        .send(
            parent,
            MessageId::new(format!("from-side-chat:{side_chat}")),
            vec![MessageInput::Text { text }],
            MessageOrigin::FromSideChat {
                side_chat: side_chat.clone(),
            },
        )
        .await;
    match sent {
        Ok(Enqueued::Existing(_)) | Err(ProviderError::Store(StoreError::MessageIdTaken(_))) => {
            Err(ApiError::conflict(
                "This side chat already went back to the main chat.",
            ))
        }
        Ok(Enqueued::Added(message)) => Ok(message),
        Err(error) => Err(error.into()),
        Ok(Enqueued::Full { .. }) => Err(ApiError::conflict("The main chat's queue is full.")),
    }
}

async fn parent_of(
    state: &ServerState,
    side_chat: &ThreadId,
) -> Result<Option<ThreadId>, ApiError> {
    let lookup = side_chat.clone();
    Ok(state
        .store
        .call(move |store| store.side_chat_of(&lookup))
        .await?)
}

fn brought_back(side_chat: &ThreadId, events: &[ThreadEvent]) -> Option<RequiredText> {
    let accepted = accepted_messages(events.iter().map(|event| &event.event));
    let exchanges: Vec<String> = events
        .iter()
        .filter_map(|event| exchange(&event.event, &accepted))
        .collect();
    if exchanges.is_empty() {
        return None;
    }
    let summary = CappedText::keeping_both_ends(&exchanges.join("\n\n"), MOST_BROUGHT_BACK).text;
    RequiredText::new(&format!(
        "{summary}\n\nFull side chat: read_thread({side_chat})"
    ))
}

fn exchange(event: &ThreadEventBody, accepted: &HashSet<&MessageId>) -> Option<String> {
    match event {
        ThreadEventBody::MessageQueued {
            message_id,
            input,
            origin,
        } if accepted.contains(message_id) => {
            let asked = match origin {
                MessageOrigin::User => input.as_slice(),
                MessageOrigin::SideChat { .. } | MessageOrigin::Handoff { .. } => input.get(1..)?,
                _ => return None,
            };
            (!asked.is_empty()).then(|| format!("Question: {}", input_text(asked)))
        }
        ThreadEventBody::ItemCompleted {
            item: AgentItem::Message { text, .. } | AgentItem::Plan { text, .. },
            ..
        } => Some(format!("Answer: {text}")),
        _ => None,
    }
}

pub(super) async fn refuse_changes_from_side_chat(
    state: &ServerState,
    thread_id: &ThreadId,
    settings: &ThreadSettings,
) -> Result<(), ApiError> {
    if settings.plan_mode {
        return Ok(());
    }
    match parent_of(state, thread_id).await? {
        Some(_) => Err(ApiError::conflict(
            "A side chat only reads. Open it as its own thread first.",
        )),
        None => Ok(()),
    }
}
