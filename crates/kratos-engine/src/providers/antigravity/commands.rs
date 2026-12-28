use std::collections::BTreeMap;

use kratos_protocol::{
    AccessLimit, ApprovalDecision, ApprovalId, ApprovalOutcome, Message, MessageId, QuestionId,
    QuestionOutcome, ThreadId, ThreadSettings,
};
use kratos_store::{StoreError, ThreadWrite};

use super::actor::{Actor, Command};
use super::threads::{Session, SessionConfig, Work};
use crate::providers::ProviderError;
use crate::providers::commands::{CommonActor, Reply, handle_common};
use crate::providers::queue::{self, QueueHost};
use crate::providers::requests::stored_question;
use crate::store_thread::StoreThread;

impl QueueHost for Actor {
    const RETRY_NOT_ALLOWED: &'static str =
        "Only a draft or a message Antigravity never received can be sent again";

    fn store(&self) -> &StoreThread {
        &self.store
    }

    async fn prepare_thread(&mut self, thread_id: &ThreadId) -> Result<(), ProviderError> {
        self.refuse_if_parked()?;
        self.load(thread_id).await
    }

    async fn write<T, F>(&mut self, thread_id: &ThreadId, job: F) -> Result<T, ProviderError>
    where
        F: FnOnce(&mut ThreadWrite<'_>) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        self.write(thread_id, job).await
    }
}

impl CommonActor for Actor {
    async fn dispatch(&mut self, thread_id: &ThreadId) {
        self.dispatch(thread_id).await;
    }

    async fn steer(
        &mut self,
        thread_id: &ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.steer(thread_id, message_id).await
    }

    async fn stop(&mut self, thread_id: &ThreadId, reply: Reply<()>) {
        self.stop(thread_id, reply).await;
    }

    async fn set_settings(
        &mut self,
        thread_id: &ThreadId,
        settings: ThreadSettings,
    ) -> Result<(), ProviderError> {
        self.prepare_thread(thread_id).await?;
        check_settings(&settings)?;
        let stored = settings.clone();
        self.write(thread_id, move |write| write.set_settings(stored))
            .await?;
        if let Some(thread) = self.threads.get_mut(thread_id) {
            thread.settings = settings;
        }
        Ok(())
    }

    fn check_settings(&self, settings: &ThreadSettings) -> Result<(), ProviderError> {
        check_settings(settings)
    }

    async fn access(&mut self, thread_id: &ThreadId) -> Result<AccessLimit, ProviderError> {
        self.load(thread_id)
            .await
            .map(|()| self.threads[thread_id].turn_settings().access())
    }

    fn runs_background_work(&mut self, _thread_id: &ThreadId, reply: Reply<bool>) {
        let _ = reply.send(Ok(false));
    }

    async fn close_thread(&mut self, thread_id: &ThreadId, reply: Reply<()>) {
        self.close_thread(thread_id, reply);
    }

    async fn decide(
        &mut self,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
    ) -> Result<ApprovalOutcome, ProviderError> {
        self.decide(approval_id, decision).await
    }

    async fn answer(
        &mut self,
        question_id: QuestionId,
        _answers: BTreeMap<String, Vec<String>>,
        _limit: Option<AccessLimit>,
    ) -> Result<QuestionOutcome, ProviderError> {
        stored_question(&self.store, &question_id).await
    }
}

impl Actor {
    pub(super) async fn on_command(&mut self, command: Command) {
        match command {
            Command::Common(common) => handle_common(self, common).await,
            Command::GetReady { thread_id, reply } => {
                let _ = reply.send(self.get_ready(&thread_id).await);
            }
            Command::Discard {
                thread_id,
                message_id,
                reply,
            } => {
                let _ = reply.send(self.discard(&thread_id, message_id).await);
                self.dispatch(&thread_id).await;
            }
            Command::SlashCommands { thread_id, reply } => {
                let commands = self
                    .load(&thread_id)
                    .await
                    .map(|()| self.threads[&thread_id].slash_commands.clone());
                let _ = reply.send(commands);
            }
            Command::Shutdown { .. } => {}
        }
    }

    async fn get_ready(&mut self, id: &ThreadId) -> Result<(), ProviderError> {
        self.prepare_thread(id).await?;
        let thread = self.threads.get_mut(id).expect("prepared thread");
        match &mut thread.session {
            Session::Open(open) if matches!(open.work, Work::Idle { .. }) => {
                open.work = Work::idle()
            }
            Session::Closed if thread.recorded_session.is_some() => {
                let rules = self.store.call(|store| store.tool_rules()).await?;
                let config = SessionConfig::of(&thread.settings, &rules);
                self.open_session(id, config);
            }
            _ => {}
        }
        Ok(())
    }

    async fn discard(
        &mut self,
        thread_id: &ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        queue::check_discardable(self, thread_id, &message_id, |actor| {
            actor.threads[thread_id].is_busy()
        })
        .await?;
        queue::settle_discard(self, thread_id, message_id, None).await
    }
}

fn check_settings(settings: &ThreadSettings) -> Result<(), ProviderError> {
    if settings.context_limit_tokens.is_some() {
        return Err(ProviderError::Unsupported(
            "contextLimitTokens: Kratos cannot set Antigravity's context window".into(),
        ));
    }
    if settings.report_format.is_some() {
        return Err(ProviderError::Unsupported(
            "reportFormat: Antigravity cannot answer in a fixed format".into(),
        ));
    }
    Ok(())
}
