use kratos_claude_client::{HookNews, HookStage, StreamEvent};
use kratos_protocol::{ActiveHook, HookId, ThreadId};

use super::actor::Actor;
use crate::providers::running_hooks::{hide_hook, hook_label, show_hook};
use crate::providers::stops::HOOK_STOP_GRACE;

fn holds_the_turn_open(event: &str) -> bool {
    matches!(event, "Stop" | "SubagentStop")
}

pub(super) fn begins_output(stream: &StreamEvent) -> bool {
    matches!(
        stream.event["type"].as_str(),
        Some("message_start" | "content_block_start" | "content_block_delta")
    )
}

impl Actor {
    pub(super) fn on_hook_news(&mut self, thread_id: &ThreadId, news: HookNews) {
        if !holds_the_turn_open(&news.event) {
            return;
        }
        let hook_id = HookId::new(news.hook_id);
        match news.stage {
            HookStage::Started => self.on_hook_started(
                thread_id,
                ActiveHook {
                    hook_id,
                    label: hook_label(&news.event),
                },
            ),
            HookStage::Progressed => {}
            HookStage::Finished => self.on_hook_finished(thread_id, &hook_id),
        }
    }

    fn on_hook_started(&mut self, thread_id: &ThreadId, hook: ActiveHook) {
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        let Some(turn_id) = thread.running_id().cloned() else {
            return;
        };
        if let Some(turn) = thread.running_turn_mut() {
            turn.hooks.started(hook.clone());
        }
        let stopping = thread.open().and_then(|open| open.work.current_stop());
        show_hook(&self.hub, thread_id, &turn_id, hook);
        if let Some(stop_id) = stopping {
            self.expire_stop(thread_id, stop_id, HOOK_STOP_GRACE);
        }
    }

    fn on_hook_finished(&mut self, thread_id: &ThreadId, hook_id: &HookId) {
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        let Some(turn_id) = thread.running_id().cloned() else {
            return;
        };
        let finished = thread
            .running_turn_mut()
            .and_then(|turn| turn.hooks.finished(hook_id));
        if let Some(hook) = finished {
            hide_hook(&self.hub, thread_id, &turn_id, hook.hook_id);
        }
    }

    pub(super) fn clear_hooks(&mut self, thread_id: &ThreadId) {
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        let Some(turn_id) = thread.running_id().cloned() else {
            return;
        };
        if let Some(turn) = thread.running_turn_mut() {
            turn.hooks.clear(&self.hub, thread_id, &turn_id);
        }
    }
}
