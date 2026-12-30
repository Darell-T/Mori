use kratos_protocol::{
    AdviceWeight, Message, MessageId, MessageInput, MessageOrigin, RequiredText, ThreadId, TurnId,
    TurnOutcome,
};
use kratos_store::Enqueued;
use uuid::Uuid;

use super::super::helper_threads::helper_threads;
use super::super::{ApiError, ServerState};
use super::advice::{Advice, as_message};
use crate::helper_threads::WorkGiver;
use crate::providers::ProviderError;

pub(super) async fn send(
    state: &ServerState,
    thread_id: &ThreadId,
    text: String,
    origin: MessageOrigin,
) -> Result<MessageId, ApiError> {
    let text = RequiredText::new(&text).expect("a message with advice is never blank");
    let message_id = MessageId::new(Uuid::new_v4().to_string());
    let sent = state
        .agent(thread_id)
        .await?
        .send(
            thread_id.clone(),
            message_id.clone(),
            vec![MessageInput::Text { text }],
            origin,
        )
        .await?;
    match sent {
        Enqueued::Added(_) | Enqueued::Existing(_) => Ok(message_id),
        Enqueued::Full { .. } => Err(ApiError::conflict("Too many messages wait in this chat")),
    }
}

pub(super) struct Saying<'a> {
    pub(super) watched: &'a ThreadId,
    pub(super) advisor: &'a ThreadId,
    pub(super) advice: &'a [Advice],
    pub(super) weight: AdviceWeight,
}

impl Saying<'_> {
    fn origin(&self, weight: AdviceWeight) -> MessageOrigin {
        MessageOrigin::Advisor {
            advisor: self.advisor.clone(),
            weight,
        }
    }

    pub(super) async fn deliver(
        &self,
        state: &ServerState,
        turn_id: &TurnId,
        continue_severity: AdviceWeight,
    ) -> Result<bool, ApiError> {
        if state.chat_stops.is_stopping(self.watched) {
            return Ok(false);
        }
        let lifecycle = state.provider_thread(self.watched).await?.lifecycle;
        if lifecycle.running_turn() == Some(turn_id) {
            self.to_working_agent(state, continue_severity).await
        } else {
            self.after_turn(state, turn_id, continue_severity).await
        }
    }

    async fn to_working_agent(
        &self,
        state: &ServerState,
        continue_severity: AdviceWeight,
    ) -> Result<bool, ApiError> {
        let agent = state.agent(self.watched).await?;
        let origin = self.origin(self.weight);
        if self.weight == AdviceWeight::Stop {
            agent.stop(self.watched.clone()).await?;
            send_and_follow(state, self.watched, self.advice, origin).await?;
            return Ok(true);
        }
        let message_id = send_and_follow(state, self.watched, self.advice, origin).await?;
        let steered = agent.steer(self.watched.clone(), message_id.clone()).await;
        if was_possible(steered)? || self.weight >= continue_severity {
            return Ok(true);
        }
        let taken_back = agent.remove(self.watched.clone(), message_id).await;
        Ok(!was_possible(taken_back)?)
    }

    async fn after_turn(
        &self,
        state: &ServerState,
        ended: &TurnId,
        continue_severity: AdviceWeight,
    ) -> Result<bool, ApiError> {
        if self.weight >= continue_severity
            && wants_one_more_turn(state, self.watched, ended).await?
        {
            let origin = self.origin(self.weight);
            send_and_follow(state, self.watched, self.advice, origin).await?;
            return Ok(true);
        }
        Ok(false)
    }
}

async fn wants_one_more_turn(
    state: &ServerState,
    watched: &ThreadId,
    ended: &TurnId,
) -> Result<bool, ApiError> {
    let (watched, ended) = (watched.clone(), ended.clone());
    Ok(state
        .store
        .call(move |store| {
            let is_newest = matches!(
                store.latest_turn_completion(&watched)?,
                Some((turn_id, TurnOutcome::Completed)) if turn_id == ended
            );
            let is_idle = store
                .provider_thread(&watched)?
                .lifecycle
                .running_turn()
                .is_none();
            let nothing_waits = store.pending_messages(&watched)?.is_empty();
            let began_with_advice = matches!(
                store.origins_of_turn(&watched, &ended)?.first(),
                Some(MessageOrigin::Advisor { .. })
            );
            Ok::<_, kratos_store::StoreError>(
                is_newest && is_idle && nothing_waits && !began_with_advice,
            )
        })
        .await?)
}

async fn send_and_follow(
    state: &ServerState,
    watched: &ThreadId,
    advice: &[Advice],
    origin: MessageOrigin,
) -> Result<MessageId, ApiError> {
    let before = helper_threads(state).last_seq(watched).await?;
    let message_id = send(state, watched, as_message(advice), origin).await?;
    helper_threads(state)
        .follow_if_helper_works(watched, before, WorkGiver::User)
        .await?;
    Ok(message_id)
}

fn was_possible(done: Result<Message, ProviderError>) -> Result<bool, ApiError> {
    match done {
        Ok(_) => Ok(true),
        Err(ProviderError::Conflict(_)) => Ok(false),
        Err(error) => Err(error.into()),
    }
}
