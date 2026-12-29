use gpui::{Context, Entity, SharedString, Window};
use gpui_base::input::TextareaState;

use super::{Shell, approving::DENY_HINT, conversation::REPLY_HINT, side_chat};
use crate::{plan::PlanWork, threads::Thread};

const HELPER_HINT: &str = "Message this helper";
const PLAN_HINT: &str = "Say what to change in the plan";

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
        show_hint(&self.new_thread.message, self.message_hint(cx), window, cx);
        show_hint(&self.reply, self.reply_hint().into(), window, cx);
        show_hint(&self.side_reply, self.side_hint().into(), window, cx);
    }

    fn reply_hint(&self) -> &'static str {
        let thread = self.current();
        let usual = match thread.and_then(Thread::plan_work) {
            Some(PlanWork::WaitsForYou) => PLAN_HINT,
            _ => REPLY_HINT,
        };
        let switched = || thread.and_then(|thread| thread.advisor.switched.hint());
        self.hint_while_asked(thread)
            .or_else(switched)
            .unwrap_or(usual)
    }

    fn side_hint(&self) -> &'static str {
        let usual = match self.helper_chat_on_screen() {
            Some(_) => HELPER_HINT,
            None => side_chat::HINT,
        };
        self.hint_while_asked(self.chat_in_panel()).unwrap_or(usual)
    }

    fn hint_while_asked(&self, thread: Option<&Thread>) -> Option<&'static str> {
        let thread = thread?;
        match thread.waiting_approvals() {
            Some(_) => Some(DENY_HINT),
            None => self.answer_hint(thread.id),
        }
    }
}
