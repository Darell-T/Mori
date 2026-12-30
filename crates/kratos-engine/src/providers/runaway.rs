use kratos_protocol::{
    MessageId, MessageInput, MessageOrigin, MessageStatus, RequiredText, ThreadId,
};
use kratos_store::{StoreError, ThreadWrite};
use uuid::Uuid;

use super::commands::CommonActor;
use super::{ProviderError, queue};

pub(crate) const DEFAULT_WARN_AT: u32 = 200;
pub(crate) const DEFAULT_STOP_AT: u32 = 300;
pub(crate) const WARNING_TEXT: &str = "You have made 200 model requests on this assignment. Wrap up now, summarize what you found or changed, and stop.";
pub(crate) const STOPPED_NOTE: &str =
    "Stopped after reaching the 300-request runaway safety limit.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunawayLimits {
    pub warn_at: u32,
    pub stop_at: u32,
}

impl Default for RunawayLimits {
    fn default() -> Self {
        Self {
            warn_at: DEFAULT_WARN_AT,
            stop_at: DEFAULT_STOP_AT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Counting,
    Warned,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunawayAction {
    Continue,
    Warn,
    Stop,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RunawayGuard {
    requests: u32,
    limits: RunawayLimits,
    stage: Stage,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StopCause {
    None,
    Requested,
    Runaway,
}

impl RunawayGuard {
    pub(super) fn stop_cause(&self, requested: bool) -> StopCause {
        if self.is_stopped() {
            StopCause::Runaway
        } else if requested {
            StopCause::Requested
        } else {
            StopCause::None
        }
    }

    pub(crate) fn new(limits: RunawayLimits) -> Self {
        Self {
            requests: 0,
            limits,
            stage: Stage::Counting,
        }
    }

    pub(crate) fn record_request(&mut self) -> RunawayAction {
        if self.is_stopped() {
            return RunawayAction::Continue;
        }
        self.requests = self.requests.saturating_add(1);
        if self.limits.stop_at > 0 && self.requests >= self.limits.stop_at {
            self.stage = Stage::Stopped;
            RunawayAction::Stop
        } else if self.stage == Stage::Counting
            && self.limits.warn_at > 0
            && self.requests >= self.limits.warn_at
        {
            self.stage = Stage::Warned;
            RunawayAction::Warn
        } else {
            RunawayAction::Continue
        }
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.stage == Stage::Stopped
    }
}

pub(super) async fn warn(host: &mut impl CommonActor, id: &ThreadId) {
    if let Err(error) = steer_warning(host, id).await {
        eprintln!("Could not steer the runaway warning into {id}: {error}");
        if let Err(error) = host.write(id, cancel_pending_runaway_warnings).await {
            eprintln!("Could not cancel the runaway warning in {id}: {error}");
        }
    }
}

async fn steer_warning(host: &mut impl CommonActor, id: &ThreadId) -> Result<(), ProviderError> {
    let message_id = MessageId::new(Uuid::new_v4().to_string());
    let input = vec![MessageInput::Text {
        text: RequiredText::new(WARNING_TEXT).expect("the runaway warning is not blank"),
    }];
    queue::send(
        host,
        id,
        message_id.clone(),
        input,
        MessageOrigin::RunawayWarning,
    )
    .await?;
    host.steer(id, message_id).await.map(drop)
}

pub(super) fn cancel_pending_runaway_warnings(
    write: &mut ThreadWrite<'_>,
) -> Result<Vec<MessageId>, StoreError> {
    let mut cancelled = Vec::new();
    for message in write.pending_messages()? {
        if message.origin == MessageOrigin::RunawayWarning
            && matches!(
                message.status,
                MessageStatus::Queued | MessageStatus::Submitting
            )
        {
            write.set_message_status(&message.id, MessageStatus::Cancelled)?;
            cancelled.push(message.id);
        }
    }
    Ok(cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use RunawayAction::*;

    #[test]
    fn warns_once_then_stops_once_at_the_exact_limits() {
        let mut guard = RunawayGuard::new(RunawayLimits::default());
        for request in 1..=301 {
            assert_eq!(
                guard.record_request(),
                match request {
                    200 => Warn,
                    300 => Stop,
                    _ => Continue,
                }
            );
            assert_eq!(guard.is_stopped(), request >= 300);
        }
    }

    #[test]
    fn zero_disables_a_limit_and_stopping_takes_priority() {
        for (warn_at, stop_at, actions) in [
            (0, 2, [Continue, Stop]),
            (1, 0, [Warn, Continue]),
            (1, 1, [Stop, Continue]),
        ] {
            let mut guard = RunawayGuard::new(RunawayLimits { warn_at, stop_at });
            assert_eq!([guard.record_request(), guard.record_request()], actions);
        }
    }
}
