use kratos_codex_client::types;
use kratos_protocol::{ActiveHook, HookId, ThreadId, TurnId};

use super::actor::Actor;
use super::servers::ServerKey;
use super::threads::{ThreadState, TurnWork};
use crate::providers::running_hooks::{hide_hook, hook_label, show_hook};
use crate::providers::stops::HOOK_STOP_GRACE;

fn holds_the_turn_open(run: &types::HookRunSummary) -> bool {
    run.execution_mode == types::HookExecutionMode::Sync
        && matches!(
            run.event_name,
            types::HookEventName::Stop | types::HookEventName::SubagentStop
        )
}

fn label(run: &types::HookRunSummary) -> String {
    run.status_message
        .as_deref()
        .map(str::trim)
        .filter(|said| !said.is_empty())
        .map_or_else(|| hook_label(&run.event_name.to_string()), str::to_owned)
}

impl Actor {
    pub(super) fn on_hook_started(
        &mut self,
        key: &ServerKey,
        started: types::HookStartedNotification,
    ) {
        let Some(thread_id) = self.thread_of(key, &started.thread_id) else {
            return;
        };
        if !holds_the_turn_open(&started.run) {
            return;
        }
        let hook = ActiveHook {
            label: label(&started.run),
            hook_id: HookId::new(started.run.id),
        };
        let Some(work) = self.work_of_hook(&thread_id, started.turn_id) else {
            return;
        };
        work.hooks.started(hook.clone());
        let stopping = work.stop.current();
        if let Some(turn_id) = self.running_turn_id(&thread_id) {
            show_hook(&self.hub, &thread_id, &turn_id, hook);
        }
        if let Some(stop_id) = stopping {
            self.start_stop_deadline(&thread_id, stop_id, HOOK_STOP_GRACE);
        }
    }

    pub(super) fn on_hook_completed(
        &mut self,
        key: &ServerKey,
        completed: types::HookCompletedNotification,
    ) {
        let Some(thread_id) = self.thread_of(key, &completed.thread_id) else {
            return;
        };
        let hook_id = HookId::new(completed.run.id);
        let finished = self
            .turn_work_mut(&thread_id)
            .and_then(|work| work.hooks.finished(&hook_id));
        if finished.is_some()
            && let Some(turn_id) = self.running_turn_id(&thread_id)
        {
            hide_hook(&self.hub, &thread_id, &turn_id, hook_id);
        }
    }

    pub(super) fn show_hooks_from_before_the_turn_was_known(&self, thread_id: &ThreadId) {
        let attached = self.threads.get(thread_id).and_then(ThreadState::attached);
        if let Some(attached) = attached
            && let Some(turn_id) = attached.turn.running_id()
            && let Some(work) = attached.turn.work()
        {
            work.hooks.show(&self.hub, thread_id, turn_id);
        }
    }

    pub(super) fn clear_hooks(&mut self, thread_id: &ThreadId) {
        let Some(turn_id) = self.running_turn_id(thread_id) else {
            return;
        };
        let hub = self.hub.clone();
        if let Some(work) = self.turn_work_mut(thread_id) {
            work.hooks.clear(&hub, thread_id, &turn_id);
        }
    }

    fn running_turn_id(&self, thread_id: &ThreadId) -> Option<TurnId> {
        self.threads
            .get(thread_id)?
            .attached()?
            .turn
            .running_id()
            .cloned()
    }

    fn work_of_hook(
        &mut self,
        thread_id: &ThreadId,
        turn_id: Option<String>,
    ) -> Option<&mut TurnWork> {
        let turn = &mut self.threads.get_mut(thread_id)?.attached_mut()?.turn;
        match turn_id {
            Some(turn_id) => turn.work_for_mut(&TurnId::new(turn_id)),
            None => turn.work_mut(),
        }
    }
}
