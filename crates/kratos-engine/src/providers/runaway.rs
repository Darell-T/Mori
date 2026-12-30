use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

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

#[derive(Debug)]
struct RequestCount {
    requests: u32,
    limits: RunawayLimits,
    stage: Stage,
}

#[derive(Clone, Debug)]
pub(crate) struct RunawayGuard(Arc<Mutex<RequestCount>>);

#[derive(Clone, Debug, Default)]
pub struct RunawayTracker {
    limits: RunawayLimits,
    assignments: Arc<Mutex<HashMap<ThreadId, RunawayGuard>>>,
}

impl From<RunawayLimits> for RunawayTracker {
    fn from(limits: RunawayLimits) -> Self {
        Self {
            limits,
            assignments: Arc::default(),
        }
    }
}

impl RunawayTracker {
    pub(crate) fn begin_turn(&self, thread_id: &ThreadId, origin: &MessageOrigin) -> RunawayGuard {
        let mut assignments = self.assignments();
        if carries_on(origin)
            && let Some(guard) = assignments.get(thread_id)
            && !guard.is_stopped()
        {
            return guard.clone();
        }
        let guard = self.untracked();
        assignments.insert(thread_id.clone(), guard.clone());
        guard
    }

    pub(crate) fn untracked(&self) -> RunawayGuard {
        RunawayGuard::new(self.limits)
    }

    pub(crate) fn forget(&self, thread_id: &ThreadId) {
        self.assignments().remove(thread_id);
    }

    fn assignments(&self) -> MutexGuard<'_, HashMap<ThreadId, RunawayGuard>> {
        self.assignments
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn carries_on(origin: &MessageOrigin) -> bool {
    match origin {
        MessageOrigin::Handoff { .. }
        | MessageOrigin::Continuation { .. }
        | MessageOrigin::Compact
        | MessageOrigin::RunawayWarning => true,
        MessageOrigin::User
        | MessageOrigin::Thread { .. }
        | MessageOrigin::HelperReport { .. }
        | MessageOrigin::FinishedPlan
        | MessageOrigin::SideChat { .. }
        | MessageOrigin::FromSideChat { .. }
        | MessageOrigin::Review { .. }
        | MessageOrigin::Advisor { .. } => false,
    }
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

    fn new(limits: RunawayLimits) -> Self {
        Self(Arc::new(Mutex::new(RequestCount {
            requests: 0,
            limits,
            stage: Stage::Counting,
        })))
    }

    pub(crate) fn record_request(&self) -> RunawayAction {
        self.count().record()
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.count().stage == Stage::Stopped
    }

    fn count(&self) -> MutexGuard<'_, RequestCount> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl RequestCount {
    fn record(&mut self) -> RunawayAction {
        if self.stage == Stage::Stopped {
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
        let guard = RunawayGuard::new(RunawayLimits::default());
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

    fn origin(by: serde_json::Value) -> MessageOrigin {
        serde_json::from_value(by).unwrap()
    }

    fn handoff() -> MessageOrigin {
        origin(serde_json::json!({ "by": "handoff", "from": "claude" }))
    }

    fn continuation() -> MessageOrigin {
        origin(serde_json::json!({ "by": "continuation", "continuationId": "c" }))
    }

    fn count(guard: &RunawayGuard, requests: u32) -> Vec<RunawayAction> {
        (0..requests).map(|_| guard.record_request()).collect()
    }

    #[test]
    fn a_handoff_and_a_continuation_keep_counting_the_same_assignment() {
        let claude = RunawayTracker::default();
        let (antigravity, codex) = (claude.clone(), claude.clone());
        let thread = ThreadId::new("builder".to_owned());

        let first = claude.begin_turn(&thread, &MessageOrigin::User);
        assert_eq!(count(&first, 199), vec![Continue; 199]);
        let second = antigravity.begin_turn(&thread, &handoff());
        assert_eq!(count(&second, 2), [Warn, Continue]);
        let third = codex.begin_turn(&thread, &continuation());
        assert_eq!(count(&third, 98), vec![Continue; 98]);
        assert!(!third.is_stopped());
        assert_eq!(count(&third, 2), [Stop, Continue]);
        assert!(third.is_stopped());
    }

    #[test]
    fn new_work_an_archive_and_a_runaway_stop_each_start_a_new_count() {
        let tracker = RunawayTracker::from(RunawayLimits {
            warn_at: 0,
            stop_at: 2,
        });
        let thread = ThreadId::new("builder".to_owned());
        let limit = serde_json::json!({ "permission": "askMe", "planMode": false });
        for new_work in [
            MessageOrigin::User,
            origin(serde_json::json!({ "by": "thread", "threadId": "lead", "limit": limit })),
            origin(serde_json::json!({ "by": "helperReport", "helper": "h" })),
            MessageOrigin::FinishedPlan,
        ] {
            tracker.begin_turn(&thread, &handoff()).record_request();
            let guard = tracker.begin_turn(&thread, &new_work);
            assert_eq!(count(&guard, 2), [Continue, Stop], "{new_work:?}");
        }

        let after_a_stop = tracker.begin_turn(&thread, &handoff());
        assert_eq!(count(&after_a_stop, 1), [Continue]);
        tracker.forget(&thread);
        let after_an_archive = tracker.begin_turn(&thread, &handoff());
        assert_eq!(count(&after_an_archive, 2), [Continue, Stop]);

        let other = ThreadId::new("other".to_owned());
        assert_eq!(
            count(&tracker.begin_turn(&other, &handoff()), 1),
            [Continue]
        );
    }

    #[test]
    fn zero_disables_a_limit_and_stopping_takes_priority() {
        for (warn_at, stop_at, actions) in [
            (0, 2, [Continue, Stop]),
            (1, 0, [Warn, Continue]),
            (1, 1, [Stop, Continue]),
        ] {
            let guard = RunawayGuard::new(RunawayLimits { warn_at, stop_at });
            assert_eq!([guard.record_request(), guard.record_request()], actions);
        }
    }
}
