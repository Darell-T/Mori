use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kratos_protocol::ThreadId;

#[derive(Clone, Default)]
pub struct ChatStops {
    counts: Arc<Mutex<HashMap<ThreadId, StopCounts>>>,
}

#[derive(Clone, Copy, Default)]
struct StopCounts {
    begun: u64,
    finished: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct StopsBegun(u64);

#[must_use = "the chat accepts new helpers again once this is dropped"]
pub(super) struct ChatStopping {
    stops: ChatStops,
    chat: ThreadId,
}

impl ChatStops {
    pub(super) fn begin(&self, chat: &ThreadId) -> ChatStopping {
        self.counts().entry(chat.clone()).or_default().begun += 1;
        ChatStopping {
            stops: self.clone(),
            chat: chat.clone(),
        }
    }

    pub(super) fn begun_unless_stopping(&self, chat: &ThreadId) -> Option<StopsBegun> {
        let counts = self.counts_of(chat);
        (counts.begun == counts.finished).then_some(StopsBegun(counts.begun))
    }

    pub(super) fn is_stopping(&self, chat: &ThreadId) -> bool {
        self.begun_unless_stopping(chat).is_none()
    }

    pub(super) fn none_begun_since(&self, chat: &ThreadId, earlier: StopsBegun) -> bool {
        StopsBegun(self.counts_of(chat).begun) == earlier
    }

    fn counts_of(&self, chat: &ThreadId) -> StopCounts {
        self.counts().get(chat).copied().unwrap_or_default()
    }

    fn counts(&self) -> MutexGuard<'_, HashMap<ThreadId, StopCounts>> {
        self.counts.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for ChatStopping {
    fn drop(&mut self) {
        if let Some(counts) = self.stops.counts().get_mut(&self.chat) {
            counts.finished += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_accepts_helpers_again_only_after_every_stop_finished() {
        let stops = ChatStops::default();
        let chat = ThreadId::new("chat".to_owned());
        let before = stops.begun_unless_stopping(&chat).unwrap();

        let first = stops.begin(&chat);
        let second = stops.begin(&chat);
        drop(first);
        assert!(stops.is_stopping(&chat));
        drop(second);

        assert!(!stops.is_stopping(&chat));
        assert!(!stops.none_begun_since(&chat, before));
    }
}
