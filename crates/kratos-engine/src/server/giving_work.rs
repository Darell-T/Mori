use kratos_protocol::ThreadId;
use kratos_store::Enqueued;

use super::acting::RequestActor;
use super::chat_stops::StopsBegun;
use super::helper_threads::helper_threads;
use super::{ApiError, ServerState};
use crate::providers::{Agent, ProviderError};

pub(super) struct ChatGivingWork {
    chat: ThreadId,
    stops_before: StopsBegun,
}

impl ChatGivingWork {
    pub(super) fn by(state: &ServerState, chat: &ThreadId) -> Result<ChatGivingWork, ApiError> {
        let stops_before = state
            .chat_stops
            .begun_unless_stopping(chat)
            .ok_or_else(chat_is_stopping)?;
        Ok(ChatGivingWork {
            chat: chat.clone(),
            stops_before,
        })
    }

    pub(super) fn by_agent(
        state: &ServerState,
        actor: &RequestActor,
    ) -> Result<Option<ChatGivingWork>, ApiError> {
        match actor {
            RequestActor::User => Ok(None),
            RequestActor::Thread(acting) => Self::by(state, acting.thread_id()).map(Some),
        }
    }

    pub(super) fn refuse_if_stopped_since(&self, state: &ServerState) -> Result<(), ApiError> {
        if state
            .chat_stops
            .none_begun_since(&self.chat, self.stops_before)
        {
            Ok(())
        } else {
            Err(chat_is_stopping())
        }
    }

    pub(super) async fn take_back_if_stopped_since(
        &self,
        state: &ServerState,
        target: &ThreadId,
    ) -> Result<(), ApiError> {
        let Err(stopped) = self.refuse_if_stopped_since(state) else {
            return Ok(());
        };
        if self.is_parent_of(state, target).await? {
            self.stop_own_helper(state, target).await?;
        }
        Err(stopped)
    }

    pub(super) async fn keep_message_unless_stopped_since(
        &self,
        state: &ServerState,
        agent: &Agent<'_>,
        target: &ThreadId,
        sent: Enqueued,
    ) -> Result<Enqueued, ApiError> {
        let Err(stopped) = self.refuse_if_stopped_since(state) else {
            return Ok(sent);
        };
        let Enqueued::Added(message) = &sent else {
            return Ok(sent);
        };
        let removed = agent.remove(target.clone(), message.id.clone()).await;
        if self.is_parent_of(state, target).await? {
            self.stop_own_helper(state, target).await?;
            return Err(stopped);
        }
        match removed {
            Ok(_) => Err(stopped),
            Err(ProviderError::Conflict(_)) => Ok(sent),
            Err(error) => Err(error.into()),
        }
    }

    async fn is_parent_of(&self, state: &ServerState, target: &ThreadId) -> Result<bool, ApiError> {
        let lookup = target.clone();
        let role = state
            .store
            .call(move |store| store.helper_of(&lookup))
            .await?;
        Ok(role.is_some_and(|role| role.parent == self.chat))
    }

    async fn stop_own_helper(
        &self,
        state: &ServerState,
        helper: &ThreadId,
    ) -> Result<(), ApiError> {
        Ok(helper_threads(state)
            .stop_helper(&self.chat, helper.clone())
            .await?)
    }
}

pub(super) async fn take_back_if_stopped(
    state: &ServerState,
    giving: Option<ChatGivingWork>,
    target: &ThreadId,
) -> Result<(), ApiError> {
    match giving {
        Some(giving) => giving.take_back_if_stopped_since(state, target).await,
        None => Ok(()),
    }
}

fn chat_is_stopping() -> ApiError {
    ApiError::conflict("Your chat was stopped, so you can't give out work until it goes on.")
}
