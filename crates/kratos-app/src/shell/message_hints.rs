use gpui::{Context, Entity, SharedString, Window};
use gpui_base::input::TextareaState;

use super::{Shell, approving::DENY_HINT, conversation::REPLY_HINT};
use crate::threads::Thread;

const MESSAGE_HINT: &str = "Ask anything";

fn show_hint(
    message_box: &Entity<TextareaState>,
    hint: SharedString,
    window: &mut Window,
    cx: &mut Context<Shell>,
) {
    if *message_box.read(cx).presentation().placeholder() != hint {
        message_box.update(cx, |input, cx| input.set_placeholder(hint, window, cx));
    }
}

impl Shell {
    pub(super) fn show_message_hints(&self, window: &mut Window, cx: &mut Context<Self>) {
        show_hint(&self.new_thread.message, MESSAGE_HINT.into(), window, cx);
        show_hint(&self.reply, self.reply_hint().into(), window, cx);
    }

    fn reply_hint(&self) -> &'static str {
        self.hint_while_asked(self.current()).unwrap_or(REPLY_HINT)
    }

    fn hint_while_asked(&self, thread: Option<&Thread>) -> Option<&'static str> {
        let thread = thread?;
        match thread.waiting_approvals() {
            Some(_) => Some(DENY_HINT),
            None => self.answer_hint(thread.id),
        }
    }
}
