mod agent;
pub mod antigravity;
mod changes;
pub mod claude;
pub mod codex;
mod commands;
mod danger;
pub(crate) mod helper_news;
mod hunks;
pub(crate) mod instructions;
mod paths;
mod plans;
pub(crate) mod queue;
mod recovery;
mod reply_questions;
mod requests;
mod restarts;
pub mod runaway;
mod running_hooks;
mod stops;
mod tool_rules;
pub(crate) mod writes;

pub(crate) use agent::Agent;
pub use agent::{AgentSearch, FindSettings, Providers};
pub use paths::ProtectedFolders;

use kratos_protocol::{
    AccessLimit, AgentItem, ApprovalId, ContextUsage, LiveUpdate, MessageId, MessageOrigin,
    Permission, Place, Provider, QuestionId, ThreadId, TurnId,
};
use kratos_store::{ProviderThread, StoreError};

use crate::hub::Hub;
use crate::store_thread::StoreThread;
use crate::worktrees::check_still_there;

pub(crate) const MAX_PENDING_MESSAGES: usize = 10;

async fn can_idle_close(store: &StoreThread, id: &ThreadId) -> bool {
    let lookup = id.clone();
    store
        .call(move |store| store.can_idle_close(&lookup))
        .await
        .unwrap_or_else(|error| {
            eprintln!("Could not check for work in {id}: {error}");
            false
        })
}

pub(crate) async fn worktree_gone(store: &StoreThread, place: &Place) -> Option<String> {
    check_still_there(store, place)
        .await
        .err()
        .map(|error| error.to_string())
}

pub(crate) async fn load_stored_thread(
    store: &StoreThread,
    thread_id: &ThreadId,
    expected: Provider,
    expected_name: &str,
) -> Result<ProviderThread, ProviderError> {
    let lookup = thread_id.clone();
    let stored = store
        .call(move |store| store.provider_thread(&lookup))
        .await
        .map_err(|error| match error {
            StoreError::UnknownThread(id) => ProviderError::UnknownThread(id),
            other => ProviderError::Store(other),
        })?;
    if stored.thread.provider != expected {
        return Err(ProviderError::Conflict(format!(
            "Thread {thread_id} is not a {expected_name} thread"
        )));
    }
    Ok(stored)
}

pub(crate) fn publish_context(
    hub: &Hub,
    thread_id: &ThreadId,
    turn_id: TurnId,
    usage: ContextUsage,
) {
    hub.publish(thread_id, LiveUpdate::Context { turn_id, usage });
}

pub(crate) fn report_item(turn_id: &TurnId, report: serde_json::Value) -> AgentItem {
    AgentItem::Report {
        id: format!("{turn_id}-report"),
        report,
    }
}

pub(crate) fn sender_label(origin: &MessageOrigin) -> Option<String> {
    match origin {
        MessageOrigin::Thread { thread_id, limit } => Some(thread_label(thread_id, *limit)),
        MessageOrigin::Advisor { .. } => Some(ADVISOR_LABEL.to_owned()),
        MessageOrigin::FromSideChat { .. } => Some(SIDE_CHAT_LABEL.to_owned()),
        _ => None,
    }
}

const ADVISOR_LABEL: &str = "[From your advisor, another agent that watches your work. The user \
reads this too. Weigh it against what the user asked for, which always wins. Act on it if it is \
right. If it is wrong, say why in one sentence and go on.]";

const SIDE_CHAT_LABEL: &str = "[From the side chat. The user asked these questions about your work \
in a chat that only reads, and brought the answers back to you. Take them into account.]";

fn thread_label(thread_id: &ThreadId, limit: AccessLimit) -> String {
    let access = match (limit.plan_mode, limit.permission) {
        (true, _) => "Plan mode, which changes nothing",
        (false, Permission::AskMe) => "Ask me",
        (false, Permission::ApproveForMe) => "Approve for me",
        (false, Permission::FullAccess) => "Yolo",
    };
    format!(
        "[Message from Kratos thread {}. From this turn on, this thread runs with no more than that \
         thread's permission, {access}, until the user raises it. If that stops you from doing \
         something, say so in your reply instead of working around it. Answer in your reply, which \
         that thread reads. Message it back only if it asks you to.]",
        thread_id.as_str()
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Continued {
    Queued,
    NotOpen,
    NotYet(String),
    NeedsUser(String),
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("Unknown thread {0}")]
    UnknownThread(ThreadId),
    #[error("Unknown message {0}")]
    UnknownMessage(MessageId),
    #[error("Unknown approval {0}")]
    UnknownApproval(ApprovalId),
    #[error("Unknown question {0}")]
    UnknownQuestion(QuestionId),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Unsupported(String),
    #[error("{0}")]
    Unavailable(String),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("The provider has stopped")]
    Stopped,
}
