use kratos_protocol::{ThreadId, ThreadSettings};

use super::ProviderError;
use super::actor::Actor;
use super::threads::SessionConfig;
use crate::providers::instructions::PromptRole;

const MIN_COMPACT_WINDOW: u64 = 100_000;

impl Actor {
    pub(super) async fn set_settings(
        &mut self,
        thread_id: &ThreadId,
        settings: ThreadSettings,
    ) -> Result<(), ProviderError> {
        self.refuse_if_parked()?;
        self.load(thread_id).await?;
        check_settings(&settings)?;
        let role = PromptRole::resolve(&self.store, thread_id).await?;
        let stored = settings.clone();
        self.write(thread_id, move |write| write.set_settings(stored))
            .await?;
        let thread = self.threads.get_mut(thread_id).expect("loaded above");
        thread.settings = settings;
        let outdated = thread
            .open()
            .is_some_and(|open| open.config != SessionConfig::of(&thread.settings, role));
        if outdated && !thread.is_busy() && !thread.holds_background_work() {
            self.retire_session(thread_id).await;
        }
        Ok(())
    }
}

pub(super) fn check_settings(settings: &ThreadSettings) -> Result<(), ProviderError> {
    crate::providers::queue::check_report_format(settings)?;
    if settings
        .context_limit_tokens
        .is_some_and(|limit| limit.get() < MIN_COMPACT_WINDOW)
    {
        return Err(ProviderError::Unsupported(format!(
            "contextLimitTokens: Claude takes {MIN_COMPACT_WINDOW} or more"
        )));
    }
    Ok(())
}
