use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kratos_codex_client::{Codex, RequestError, methods, types};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Default)]
pub(super) struct StartedCommands {
    item_ids: Arc<Mutex<HashSet<String>>>,
}

impl StartedCommands {
    pub(super) fn add(&self, item: &types::ThreadItem) {
        if let types::ThreadItem::CommandExecution { id, .. } = item {
            self.item_ids().insert(id.clone());
        }
    }

    fn item_ids(&self) -> MutexGuard<'_, HashSet<String>> {
        self.item_ids.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) async fn end_after_stop(self, codex: &Codex, native_thread_id: &str) {
        if let Err(error) = self.try_end_in(codex, native_thread_id).await {
            eprintln!("Codex did not end the commands of a stopped turn: {error}");
        }
    }

    async fn try_end_in(self, codex: &Codex, native_thread_id: &str) -> Result<(), RequestError> {
        let list = types::ThreadBackgroundTerminalsListParams {
            thread_id: native_thread_id.to_owned(),
            cursor: None,
            limit: None,
        };
        let still_running = codex
            .request_within::<methods::ThreadBackgroundTerminalsList>(&list, REQUEST_TIMEOUT)
            .await?;
        for terminal in still_running.data {
            let was_started_by_the_turn = self.item_ids().contains(&terminal.item_id);
            if was_started_by_the_turn {
                let end = types::ThreadBackgroundTerminalsTerminateParams {
                    thread_id: native_thread_id.to_owned(),
                    process_id: terminal.process_id,
                };
                codex
                    .request_within::<methods::ThreadBackgroundTerminalsTerminate>(
                        &end,
                        REQUEST_TIMEOUT,
                    )
                    .await?;
            }
        }
        Ok(())
    }
}
