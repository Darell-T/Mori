use kratos_protocol::{ContextLimit, RequiredText, ThreadId, ThreadSettings};

use super::ProviderError;
use super::actor::Actor;

const MIN_CONTEXT_TOKENS: u64 = 1_000;

impl Actor {
    pub(super) async fn set_settings(
        &mut self,
        thread_id: &ThreadId,
        settings: ThreadSettings,
    ) -> Result<(), ProviderError> {
        self.load(thread_id).await?;
        let thread = &self.threads[thread_id];
        let is_new_limit = settings.context_limit_tokens != thread.settings.context_limit_tokens;
        let to_check = ThreadSettings {
            context_limit_tokens: settings.context_limit_tokens.filter(|_| is_new_limit),
            ..settings.clone()
        };
        self.check_settings(&to_check, thread.model())?;
        let stored = settings.clone();
        self.write(thread_id, move |write| write.set_settings(stored))
            .await?;
        self.threads
            .get_mut(thread_id)
            .expect("loaded above")
            .settings = settings;
        Ok(())
    }

    pub(super) fn check_settings(
        &self,
        settings: &ThreadSettings,
        loaded_model: Option<&str>,
    ) -> Result<(), ProviderError> {
        crate::providers::queue::check_report_format(settings)?;
        let Some(limit) = settings.context_limit_tokens.map(ContextLimit::get) else {
            return Ok(());
        };
        let model = settings
            .model
            .as_ref()
            .map(RequiredText::as_str)
            .or(loaded_model);
        let window = model.and_then(|model| self.windows.get(model)).copied();
        match window {
            _ if limit < MIN_CONTEXT_TOKENS => Err(ProviderError::Unsupported(format!(
                "contextLimitTokens: must be at least {MIN_CONTEXT_TOKENS}"
            ))),
            Some(window) if limit > window => Err(ProviderError::Unsupported(format!(
                "contextLimitTokens: the model's context window is {window} tokens"
            ))),
            Some(_) => Ok(()),
            None => Err(ProviderError::Unsupported(
                "contextLimitTokens: Codex has not reported this model's context window yet; run a turn first"
                    .into(),
            )),
        }
    }

    pub(super) fn learn_window(&mut self, thread_id: &ThreadId, reported: Option<i64>) {
        let Some(thread) = self.threads.get(thread_id) else {
            return;
        };
        if let (Some(window), Some(model)) = (reported, thread.model())
            && let Ok(window) = u64::try_from(window)
        {
            self.windows.insert(model.to_owned(), window);
        }
    }
}
