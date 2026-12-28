use kratos_protocol::{ActiveHook, HookId, HookState, LiveUpdate, ThreadId, TurnId};

use crate::hub::Hub;

#[derive(Default)]
pub(crate) struct RunningHooks(Vec<ActiveHook>);

impl RunningHooks {
    pub(crate) fn started(&mut self, hook: ActiveHook) {
        self.finished(&hook.hook_id);
        self.0.push(hook);
    }

    pub(crate) fn finished(&mut self, hook_id: &HookId) -> Option<ActiveHook> {
        let index = self.0.iter().position(|hook| hook.hook_id == *hook_id)?;
        Some(self.0.remove(index))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn show(&self, hub: &Hub, thread_id: &ThreadId, turn_id: &TurnId) {
        for hook in &self.0 {
            show_hook(hub, thread_id, turn_id, hook.clone());
        }
    }

    pub(crate) fn clear(&mut self, hub: &Hub, thread_id: &ThreadId, turn_id: &TurnId) {
        for hook in self.0.drain(..) {
            hide_hook(hub, thread_id, turn_id, hook.hook_id);
        }
    }
}

pub(crate) fn show_hook(hub: &Hub, thread_id: &ThreadId, turn_id: &TurnId, hook: ActiveHook) {
    let update = LiveUpdate::Hook {
        turn_id: turn_id.clone(),
        hook_id: hook.hook_id,
        state: HookState::Running { label: hook.label },
    };
    hub.publish(thread_id, update);
}

pub(crate) fn hide_hook(hub: &Hub, thread_id: &ThreadId, turn_id: &TurnId, hook_id: HookId) {
    let update = LiveUpdate::Hook {
        turn_id: turn_id.clone(),
        hook_id,
        state: HookState::Finished,
    };
    hub.publish(thread_id, update);
}

pub(crate) fn hook_label(event: &str) -> String {
    let mut words = String::new();
    for letter in event.chars() {
        if letter.is_uppercase() && !words.is_empty() {
            words.push(' ');
        }
        words.extend(letter.to_lowercase());
    }
    format!("Running your {words} hook…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_reads_the_same_however_the_agent_writes_the_event() {
        assert_eq!(hook_label("Stop"), "Running your stop hook…");
        assert_eq!(
            hook_label("SubagentStop"),
            "Running your subagent stop hook…"
        );
        assert_eq!(
            hook_label("postToolUse"),
            "Running your post tool use hook…"
        );
    }
}
