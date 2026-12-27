use std::path::Path as FilePath;
use std::time::SystemTime;

use axum::body::Body;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use kratos_protocol::{
    HandOffThread, MessageId, MessageInput, Place, Provider, RequiredText, Seq, ThreadEventBody,
    ThreadId, ThreadSettings,
};
use kratos_store::ProviderThread;
use uuid::Uuid;

use super::json::read_json;
use super::threads::details;
use super::{ApiError, ServerState, ThreadPath, path};
use crate::handoff::{AgentWork, Patch, Scope, inside, packet};
use crate::providers::Agent;

pub(super) async fn hand_off(
    State(state): State<ServerState>,
    id: ThreadPath,
    body: Body,
) -> Result<Response, ApiError> {
    let thread_id = path(id)?;
    let HandOffThread {
        provider, model, ..
    } = read_json(body).await?;
    let crew_member = match crate::crews::thread_kind(&state.store, &thread_id).await? {
        crate::crews::ThreadKind::Crew(member) => Some(member),
        crate::crews::ThreadKind::Normal => None,
    };
    if crew_member.is_some() && model.is_none() {
        return Err(ApiError::conflict("Crew threads must specify a model."));
    }
    let checked = CheckedHandoff::check(&state, &thread_id, provider, model.clone()).await?;
    if let Some(member) = crew_member {
        return hand_off_crew_role(&state, thread_id, checked, member, provider, model).await;
    }
    hand_off_with_packet(&state, thread_id, checked, provider, model).await
}

async fn hand_off_crew_role(
    state: &ServerState,
    thread_id: ThreadId,
    checked: CheckedHandoff<'_>,
    member: kratos_store::CrewMemberRecord,
    provider: Provider,
    model: Option<RequiredText>,
) -> Result<Response, ApiError> {
    let codex_warning = (provider == Provider::Codex).then(|| kratos_store::NewFeedEntry {
        slot_id: member.slot_id,
        role: member.role,
        kind: kratos_protocol::crews::CrewFeedKind::McpIsolationWarning,
        summary: crate::crews::runner::CODEX_MCP_WARNING.to_owned(),
    });
    let run_id = member.run_id;
    state
        .hub
        .write(thread_id.clone(), move |write| {
            write.hand_off_between_turns(provider, model)?;
            if let Some(entry) = &codex_warning {
                write.append_crew_feed(&run_id, entry)?;
            }
            Ok(())
        })
        .await?;
    close(checked.source.as_ref(), &thread_id).await?;
    details(state, thread_id, None).await
}

async fn hand_off_with_packet(
    state: &ServerState,
    thread_id: ThreadId,
    checked: CheckedHandoff<'_>,
    provider: Provider,
    model: Option<RequiredText>,
) -> Result<Response, ApiError> {
    let text = handoff_text(state, &checked.stored).await?;
    let message = state
        .hub
        .write(thread_id.clone(), move |write| {
            let message_id = MessageId::new(Uuid::new_v4().to_string());
            write.hand_off(
                provider,
                model,
                None,
                &message_id,
                vec![MessageInput::Text { text }],
            )
        })
        .await?
        .value;
    close(checked.source.as_ref(), &thread_id).await?;
    checked
        .destination
        .send(thread_id.clone(), message.id, message.input, message.origin)
        .await?;
    details(state, thread_id, None).await
}

struct CheckedHandoff<'a> {
    stored: ProviderThread,
    destination: Agent<'a>,
    source: Option<Agent<'a>>,
}

impl<'a> CheckedHandoff<'a> {
    async fn check(
        state: &'a ServerState,
        thread_id: &ThreadId,
        provider: Provider,
        model: Option<RequiredText>,
    ) -> Result<CheckedHandoff<'a>, ApiError> {
        let stored = state.active_provider_thread(thread_id).await?;
        let destination = state.agent_of(provider)?;
        destination
            .check_settings(ThreadSettings {
                model,
                ..stored.settings.clone()
            })
            .await?;
        let source = state.providers.agent(stored.thread.provider).ok();
        refuse_while_running(source.as_ref(), thread_id).await?;
        Ok(CheckedHandoff {
            stored,
            destination,
            source,
        })
    }
}

async fn refuse_while_running(
    source: Option<&Agent<'_>>,
    thread_id: &ThreadId,
) -> Result<(), ApiError> {
    match source {
        Some(source) => Ok(source.refuse_while_running(thread_id.clone()).await?),
        None => Ok(()),
    }
}

async fn close(source: Option<&Agent<'_>>, thread_id: &ThreadId) -> Result<(), ApiError> {
    match source {
        Some(source) => Ok(source.close_thread(thread_id.clone()).await?),
        None => Ok(()),
    }
}

async fn handoff_text(
    state: &ServerState,
    stored: &ProviderThread,
) -> Result<RequiredText, ApiError> {
    let thread_id = stored.thread.id.clone();
    let events = state
        .store
        .call(move |store| store.events_after(&thread_id, Seq::BEFORE_FIRST, usize::MAX))
        .await?;
    let folder = FilePath::new(&stored.folder);
    let (diff, scope) = match &stored.place {
        Place::Worktree(worktree) => (
            state.worktrees.diff(folder, worktree.base.as_deref()).await,
            Scope::WholeFolder,
        ),
        Place::ProjectFolder => {
            let work = AgentWork::read(&stored.folder, &events);
            let did = |file: &FilePath| {
                inside(&stored.folder, &file.to_string_lossy())
                    .is_some_and(|relative| work.did(&relative, changed_at(file)))
            };
            (
                state.worktrees.diff_of(folder, did).await,
                Scope::AgentEdits,
            )
        }
    };
    let diff = diff.ok();
    let patch = diff.as_ref().map_or(
        Patch {
            text: "",
            truncated: false,
            scope,
        },
        |diff| Patch {
            text: &diff.patch,
            truncated: diff.truncated,
            scope,
        },
    );
    let bodies: Vec<ThreadEventBody> = events.into_iter().map(|event| event.event).collect();
    let text = packet(&bodies, &patch, stored.thread.provider);
    RequiredText::new(&text).ok_or_else(|| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Kratos built an empty handoff message",
        )
    })
}

fn changed_at(file: &FilePath) -> Option<SystemTime> {
    file.ancestors()
        .find_map(|path| std::fs::symlink_metadata(path).ok())
        .and_then(|meta| meta.modified().ok())
}
