use std::time::{Duration, Instant};

use kratos_acp_client::SessionUpdate;
use kratos_protocol::{ActiveHook, HookId, ThreadId, TurnId};

use super::actor::Actor;
use super::threads::{ThreadState, Turn};
use crate::hub::Hub;
use crate::providers::running_hooks::{hide_hook, show_hook};
use crate::providers::stops::HOOK_STOP_GRACE;

const QUIET_AFTER: Duration = Duration::from_millis(2_500);
const LABEL: &str = "Finishing up…";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Quiet {
    #[default]
    NotExpected,
    SinceItsLastWord(Instant),
    Shown,
}

fn hook_id(turn_id: &TurnId) -> HookId {
    HookId::new(format!("{turn_id}-quiet"))
}

impl Quiet {
    pub(super) fn heard(
        &mut self,
        update: &SessionUpdate,
        hub: &Hub,
        thread_id: &ThreadId,
        turn_id: &TurnId,
    ) {
        if matches!(
            update,
            SessionUpdate::AgentMessageChunk { .. }
                | SessionUpdate::AgentThoughtChunk { .. }
                | SessionUpdate::ToolCall(_)
                | SessionUpdate::ToolCallUpdate(_)
        ) {
            self.end(hub, thread_id, turn_id);
        }
    }

    fn end(&mut self, hub: &Hub, thread_id: &ThreadId, turn_id: &TurnId) {
        if std::mem::take(self) == Self::Shown {
            hide_hook(hub, thread_id, turn_id, hook_id(turn_id));
        }
    }

    fn due(self) -> Option<Instant> {
        match self {
            Self::SinceItsLastWord(said) => Some(said + QUIET_AFTER),
            Self::NotExpected | Self::Shown => None,
        }
    }

    pub(super) fn stop_timeout(self, ordinary: Duration) -> Duration {
        match self {
            Self::Shown => ordinary.min(HOOK_STOP_GRACE),
            Self::NotExpected | Self::SinceItsLastWord(_) => ordinary,
        }
    }
}

impl Turn {
    pub(super) fn wait_for_quiet(&mut self) {
        if !self.steps.any_running() && self.requests.is_empty() {
            self.quiet = Quiet::SinceItsLastWord(Instant::now());
        }
    }
}

impl Actor {
    pub(super) fn next_quiet_turn(&self) -> Option<Instant> {
        self.threads
            .values()
            .filter_map(|thread| thread.turn()?.quiet.due())
            .min()
    }

    pub(super) fn show_quiet_turns(&mut self, now: Instant) {
        let mut stopping = Vec::new();
        for (thread_id, thread) in &mut self.threads {
            let Some(turn) = thread.turn_mut() else {
                continue;
            };
            if turn.quiet.due().is_none_or(|due| due > now) {
                continue;
            }
            turn.quiet = Quiet::Shown;
            let hook = ActiveHook {
                hook_id: hook_id(&turn.id),
                label: LABEL.to_owned(),
            };
            show_hook(&self.hub, thread_id, &turn.id, hook);
            stopping.extend(turn.stop.current().map(|id| (thread_id.clone(), id)));
        }
        for (thread_id, stop_id) in stopping {
            self.expire_stop(thread_id, stop_id, HOOK_STOP_GRACE);
        }
    }

    pub(super) fn end_quiet(&mut self, thread_id: &ThreadId) {
        if let Some(turn) = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::turn_mut)
        {
            turn.quiet.end(&self.hub, thread_id, &turn.id);
        }
    }
}

pub(super) async fn reached(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at.into()).await,
        None => std::future::pending().await,
    }
}
