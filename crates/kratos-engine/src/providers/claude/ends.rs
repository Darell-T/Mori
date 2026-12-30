use kratos_claude_client::{
    IterationTokens, TurnContext, TurnOutcome as ClaudeOutcome, TurnResult,
};
use kratos_protocol::{ContextUsage, PauseReason, Timestamp, TurnId, TurnOutcome};
use kratos_store::{StoreError, ThreadWrite};

use super::threads::{Rejection, ThreadState};
use crate::providers::recovery::{TurnPause, write_completed_turn};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Stop {
    Ordinary,
    UsageLimit { resets_at: Option<Timestamp> },
}

enum TurnEndKind {
    Completed { report: Option<serde_json::Value> },
    Interrupted,
    Failed { error: String, stop: Stop },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum CompactEnd {
    #[default]
    NothingToTell,
    Failed(String),
}

pub(super) struct TurnEnd {
    kind: TurnEndKind,
    compact: CompactEnd,
    pub context: Option<ContextUsage>,
}

impl ThreadState {
    pub(super) fn reported_end(&self, result: &TurnResult) -> TurnEnd {
        let turn = self.running_turn();
        if turn.is_some_and(|turn| turn.runaway.is_stopped()) {
            return TurnEnd::failed(crate::providers::runaway::STOPPED_NOTE.to_owned());
        }
        let model = turn.and_then(|turn| turn.answering_model.as_deref());
        let compacting = self
            .open()
            .map(|open| &open.work.compacting)
            .filter(|compacting| compacting.was_asked());
        if self.is_stopping() {
            return TurnEnd {
                kind: TurnEndKind::Interrupted,
                compact: CompactEnd::default(),
                context: match compacting {
                    Some(_) => None,
                    None => context_usage(&result.context, model),
                },
            };
        }
        let rejection = turn.map(|turn| &turn.rejection).unwrap_or(&Rejection::None);
        let end = TurnEnd::of(result, rejection, model);
        match compacting {
            Some(compacting) => end.of_compacting(compacting.is_unanswered(), result),
            None => end,
        }
    }
}

impl TurnEnd {
    fn of_compacting(self, unanswered: bool, result: &TurnResult) -> TurnEnd {
        let said = match &self.kind {
            TurnEndKind::Failed { error, .. } => Some(error.as_str()),
            TurnEndKind::Completed { .. } => result.raw["result"].as_str(),
            TurnEndKind::Interrupted => None,
        };
        let compact = match said {
            Some(said) if unanswered => CompactEnd::Failed(said.trim().to_owned()),
            _ => CompactEnd::NothingToTell,
        };
        TurnEnd {
            compact,
            context: None,
            ..self
        }
    }

    pub(super) fn failed(error: String) -> TurnEnd {
        TurnEnd {
            kind: TurnEndKind::Failed {
                error,
                stop: Stop::Ordinary,
            },
            compact: CompactEnd::default(),
            context: None,
        }
    }

    pub(super) fn interrupted() -> TurnEnd {
        TurnEnd {
            kind: TurnEndKind::Interrupted,
            compact: CompactEnd::default(),
            context: None,
        }
    }

    pub(super) fn stop(&self) -> Stop {
        match &self.kind {
            TurnEndKind::Failed { stop, .. } => stop.clone(),
            TurnEndKind::Completed { .. } | TurnEndKind::Interrupted => Stop::Ordinary,
        }
    }

    pub(super) fn of(
        result: &TurnResult,
        rejection: &Rejection,
        answering: Option<&str>,
    ) -> TurnEnd {
        let kind = match &result.outcome {
            ClaudeOutcome::Completed => TurnEndKind::Completed {
                report: result.structured_output.clone(),
            },
            ClaudeOutcome::Interrupted => TurnEndKind::Interrupted,
            ClaudeOutcome::Failed { error } => TurnEndKind::Failed {
                error: error.clone(),
                stop: match rejection {
                    Rejection::HardLimit { resets_at } => Stop::UsageLimit {
                        resets_at: resets_at.clone(),
                    },
                    Rejection::None | Rejection::UsingOverage => Stop::Ordinary,
                },
            },
        };
        TurnEnd {
            kind,
            compact: CompactEnd::default(),
            context: context_usage(&result.context, answering),
        }
    }
}

pub(super) fn context_usage(
    context: &TurnContext,
    answering: Option<&str>,
) -> Option<ContextUsage> {
    context_of(context.last?, context.window_of(answering))
}

pub(super) fn context_of(last: IterationTokens, window: Option<i64>) -> Option<ContextUsage> {
    let input_tokens = last
        .input_tokens
        .checked_add(last.cache_creation_input_tokens)?
        .checked_add(last.cache_read_input_tokens)?;
    Some(ContextUsage {
        input_tokens,
        cached_input_tokens: last.cache_read_input_tokens,
        output_tokens: last.output_tokens,
        reasoning_output_tokens: 0,
        total_tokens: input_tokens.checked_add(last.output_tokens)?,
        context_window: window,
    })
}

impl Stop {
    fn into_pause(self, turn_id: TurnId, error: Option<String>) -> TurnPause {
        match self {
            Stop::UsageLimit { resets_at } => {
                TurnPause::Pause(PauseReason::UsageLimit { turn_id, resets_at })
            }
            Stop::Ordinary => match error {
                Some(error) => {
                    TurnPause::PauseIfWaiting(PauseReason::TurnFailed { turn_id, error })
                }
                None => TurnPause::Continue,
            },
        }
    }
}

pub(super) fn end_turn(
    write: &mut ThreadWrite<'_>,
    turn_id: TurnId,
    end: TurnEnd,
    changes: kratos_protocol::TurnChanges,
) -> Result<(), StoreError> {
    let (outcome, stop, failure, report) = match end.kind {
        TurnEndKind::Completed { report } => (TurnOutcome::Completed, Stop::Ordinary, None, report),
        TurnEndKind::Interrupted => (TurnOutcome::Interrupted, Stop::Ordinary, None, None),
        TurnEndKind::Failed { error, stop } => (
            TurnOutcome::Failed {
                error: error.clone(),
            },
            stop,
            Some(error),
            None,
        ),
    };
    let after = match (stop, end.compact) {
        (Stop::Ordinary, CompactEnd::Failed(error)) => TurnPause::TellCompactFailed(error),
        (stop, _) => stop.into_pause(turn_id.clone(), failure),
    };
    write_completed_turn(write, turn_id, outcome, report, changes, end.context, after)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn token_counts_that_overflow_give_no_context_and_never_a_panic() {
        let context = TurnContext {
            last: Some(IterationTokens {
                input_tokens: i64::MAX,
                cache_creation_input_tokens: 1,
                cache_read_input_tokens: 1,
                output_tokens: 1,
            }),
            windows: BTreeMap::new(),
        };

        assert_eq!(context_usage(&context, None), None);
    }
}
