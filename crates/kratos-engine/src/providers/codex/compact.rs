use kratos_codex_client::types;
use kratos_protocol::{
    CompactStart, CompactedSize, Compaction, LiveUpdate, ThreadEventBody, ThreadId, TurnId,
    TurnOutcome,
};

use super::actor::Actor;
use super::threads::{ThreadState, TurnState};
use crate::providers::recovery::TurnPause;

const NOTHING_COMPACTED: &str = "Codex finished without compacting the chat";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum TurnPurpose {
    #[default]
    Messages,
    Compact,
    CompactDone,
}

impl TurnPurpose {
    pub(super) fn is_compacting(self) -> bool {
        self != TurnPurpose::Messages
    }

    pub(super) fn after(self, outcome: &TurnOutcome, ordinary: TurnPause) -> TurnPause {
        let is_limit = matches!(ordinary, TurnPause::Pause(_));
        match (self, outcome) {
            (TurnPurpose::Messages, _) => ordinary,
            _ if is_limit => ordinary,
            (TurnPurpose::Compact, TurnOutcome::Failed { error }) => {
                TurnPause::TellCompactFailed(error.clone())
            }
            (TurnPurpose::Compact, TurnOutcome::Completed) => {
                TurnPause::TellCompactFailed(NOTHING_COMPACTED.to_owned())
            }
            (TurnPurpose::Compact, TurnOutcome::Interrupted) | (TurnPurpose::CompactDone, _) => {
                TurnPause::Continue
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ContextWatch {
    #[default]
    Unknown,
    Used(i64),
    Compacting(CompactedSize),
}

impl ContextWatch {
    pub(super) fn last_known(tokens: Option<i64>) -> ContextWatch {
        tokens.map_or(ContextWatch::Unknown, ContextWatch::Used)
    }

    pub(super) fn reported(&mut self, tokens: i64) {
        *self = match *self {
            ContextWatch::Unknown | ContextWatch::Used(_) => ContextWatch::Used(tokens),
            ContextWatch::Compacting(size) => ContextWatch::Compacting(match size {
                CompactedSize::Unreported => size,
                CompactedSize::Before { before_tokens }
                | CompactedSize::BeforeAndAfter { before_tokens, .. } => {
                    match CompactedSize::of(Some(before_tokens), Some(tokens)) {
                        CompactedSize::Before { .. } => CompactedSize::of(Some(tokens), None),
                        shrunk => shrunk,
                    }
                }
            }),
        };
    }

    fn began(&mut self) {
        self.turn_ended();
        *self = ContextWatch::Compacting(match *self {
            ContextWatch::Used(tokens) => CompactedSize::of(Some(tokens), None),
            ContextWatch::Unknown | ContextWatch::Compacting(_) => CompactedSize::Unreported,
        });
    }

    pub(super) fn turn_ended(&mut self) {
        if let ContextWatch::Compacting(size) = *self {
            *self = match size {
                CompactedSize::Unreported => ContextWatch::Unknown,
                CompactedSize::Before {
                    before_tokens: tokens,
                }
                | CompactedSize::BeforeAndAfter {
                    after_tokens: tokens,
                    ..
                } => ContextWatch::Used(tokens),
            };
        }
    }

    fn finished(&mut self) -> CompactedSize {
        let size = match *self {
            ContextWatch::Compacting(size) => size,
            ContextWatch::Unknown | ContextWatch::Used(_) => CompactedSize::Unreported,
        };
        *self = match size {
            CompactedSize::BeforeAndAfter { after_tokens, .. } => ContextWatch::Used(after_tokens),
            CompactedSize::Unreported | CompactedSize::Before { .. } => ContextWatch::Unknown,
        };
        size
    }
}

impl Actor {
    pub(super) async fn on_turn_started(&mut self, thread_id: &ThreadId, turn: types::Turn) {
        let attached = self.threads.get(thread_id).and_then(ThreadState::attached);
        let Some(TurnState::Starting {
            message_id, work, ..
        }) = attached.map(|attached| &attached.turn)
        else {
            return;
        };
        if work.purpose.is_compacting() {
            let message_id = message_id.clone();
            self.accept_start(thread_id, &message_id, turn).await;
        }
    }

    pub(super) fn compacting_began(&mut self, thread_id: &ThreadId, turn_id: String) {
        if let Some(attached) = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::attached_mut)
        {
            attached.context.began();
        }
        let turn_id = TurnId::new(turn_id);
        self.hub
            .publish(thread_id, LiveUpdate::Compacting { turn_id });
    }

    pub(super) async fn compacting_finished(&mut self, thread_id: &ThreadId) {
        let Some(attached) = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::attached_mut)
        else {
            return;
        };
        let size = attached.context.finished();
        let started = match attached.turn.work_mut() {
            Some(work) if work.purpose.is_compacting() => {
                work.purpose = TurnPurpose::CompactDone;
                CompactStart::Asked
            }
            _ => CompactStart::Automatic,
        };
        let compaction = Compaction {
            started,
            size,
            summary: None,
        };
        let _ = self
            .write(thread_id, move |write| {
                write
                    .append(ThreadEventBody::ContextCompacted { compaction })
                    .map(drop)
            })
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_after_is_only_what_codex_reports_while_it_compacts() {
        let mut watch = ContextWatch::default();
        watch.reported(212_000);
        watch.began();
        watch.reported(54_000);
        assert_eq!(
            watch.finished(),
            CompactedSize::BeforeAndAfter {
                before_tokens: 212_000,
                after_tokens: 54_000,
            }
        );

        watch.began();
        assert_eq!(
            watch.finished(),
            CompactedSize::Before {
                before_tokens: 54_000
            },
            "no size came after it, so none is made up"
        );

        watch.began();
        watch.reported(20_000);
        assert_eq!(watch.finished(), CompactedSize::Unreported);
    }

    #[test]
    fn failed_or_stopped_compact_does_not_poison_future_compacts() {
        let mut watch = ContextWatch::default();
        watch.reported(212_000);
        watch.began();
        watch.reported(220_000);
        watch.began();
        assert_eq!(
            watch.finished(),
            CompactedSize::Before {
                before_tokens: 220_000
            },
            "a failed or stopped compact left ContextWatch stuck in Compacting"
        );
    }

    #[test]
    fn a_compact_that_never_finished_lets_later_replies_set_the_size() {
        let mut watch = ContextWatch::default();
        watch.began();
        watch.turn_ended();
        watch.reported(30_000);
        watch.began();
        assert_eq!(
            watch.finished(),
            CompactedSize::Before {
                before_tokens: 30_000
            }
        );
    }
}
