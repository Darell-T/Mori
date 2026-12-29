use gpui::{Context, Entity, Focusable as _, SharedString, Window};
use gpui_base::input::TextareaState;

use super::Shell;
use crate::threads::{Thread, ThreadId};

#[derive(Default)]
pub(super) enum Recall {
    #[default]
    Nothing,
    Showing(Recalled),
}

pub(super) struct Recalled {
    chat: ThreadId,
    at: usize,
    text: SharedString,
}

enum Step {
    Older,
    Newer,
    Empty,
}

impl Step {
    fn of(key: &str) -> Option<Self> {
        match key {
            "up" => Some(Self::Older),
            "down" => Some(Self::Newer),
            "escape" => Some(Self::Empty),
            _ => None,
        }
    }

    fn from(self, shown: Option<usize>, sent: usize) -> Option<Option<usize>> {
        match (self, shown) {
            (Self::Older, None) => sent.checked_sub(1).map(Some),
            (Self::Older, Some(at)) => Some(Some(at.saturating_sub(1))),
            (Self::Newer, Some(at)) => Some(Some(at + 1).filter(|next| *next < sent)),
            (Self::Empty, Some(_)) => Some(None),
            (Self::Newer | Self::Empty, None) => None,
        }
    }
}

impl Shell {
    pub(super) fn handle_recall_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(step) = Step::of(key) else {
            return false;
        };
        let Some((input, chat)) = self.box_being_typed_in(window, cx) else {
            return false;
        };
        let typed = input.read(cx).value();
        let shown = match &self.recall {
            Recall::Showing(recalled) if recalled.chat == chat && recalled.text == typed => {
                Some(recalled.at)
            }
            Recall::Showing(_) | Recall::Nothing if typed.is_empty() => None,
            Recall::Showing(_) | Recall::Nothing => return false,
        };
        let sent = self
            .thread(chat)
            .map(Thread::sent_words)
            .unwrap_or_default();
        let Some(next) = step.from(shown, sent.len()) else {
            return false;
        };
        let recalled = next.and_then(|at| {
            let text = sent.get(at)?.clone();
            Some(Recalled { chat, at, text })
        });
        let text = recalled
            .as_ref()
            .map(|recalled| recalled.text.clone())
            .unwrap_or_default();
        self.recall = recalled.map_or(Recall::Nothing, Recall::Showing);
        let end = text.len();
        input.update(cx, |state, cx| {
            state.set_value(text, window, cx);
            state.set_selected_range(end..end, cx);
        });
        self.keep_draft(cx);
        self.keep_side_chat_draft(cx);
        true
    }

    fn box_being_typed_in(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<(Entity<TextareaState>, ThreadId)> {
        let focused = |input: &Entity<TextareaState>| input.focus_handle(cx).is_focused(window);
        let chat = if focused(&self.reply) {
            self.current()
        } else if focused(&self.side_reply) {
            self.chat_in_panel()
        } else {
            None
        }?;
        let answers_a_question = chat.open_question().is_some();
        (!answers_a_question).then(|| (self.input_of(chat.id).clone(), chat.id))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::super::long_thread::{open_threads, settle};
    use super::*;
    use crate::{
        agent::Turn,
        threads::{Entry, Place},
    };

    fn chat_with<'a>(
        sent: &[&'static str],
        cx: &'a mut TestAppContext,
    ) -> (Entity<Shell>, &'a mut VisualTestContext) {
        let (shell, cx) = open_threads(cx, [1, 1]);
        shell.update_in(cx, |shell, window, cx| {
            let thread = shell.thread_mut(0).expect("the chat");
            thread.entries.clear();
            for text in sent {
                thread.entries.push(Entry::You {
                    text: (*text).into(),
                    files: Vec::new(),
                });
                thread.entries.push(Entry::Agent(Turn::live()));
            }
            shell
                .reply
                .update(cx, |reply, cx| crate::text_box::type_in(reply, window, cx));
        });
        settle(cx);
        (shell, cx)
    }

    fn after(keys: &str, shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        shell.read_with(cx, |shell, cx| shell.reply.read(cx).value().to_string())
    }

    #[gpui::test]
    fn up_goes_to_older_messages_and_down_comes_back_to_an_empty_box(cx: &mut TestAppContext) {
        let (shell, cx) = chat_with(&["first", "second\nline", "third"], cx);
        assert_eq!(after("up", &shell, cx), "third");
        assert_eq!(after("up", &shell, cx), "second\nline");
        assert_eq!(after("up", &shell, cx), "first");
        assert_eq!(after("up", &shell, cx), "first");
        assert_eq!(after("down", &shell, cx), "second\nline");
        assert_eq!(after("down", &shell, cx), "third");
        assert_eq!(after("down", &shell, cx), "");
        assert_eq!(after("down", &shell, cx), "");
    }

    #[gpui::test]
    fn escape_empties_a_recalled_message(cx: &mut TestAppContext) {
        let (shell, cx) = chat_with(&["first"], cx);
        assert_eq!(after("up", &shell, cx), "first");
        assert_eq!(after("escape", &shell, cx), "");
    }

    #[gpui::test]
    fn anything_you_typed_is_never_replaced(cx: &mut TestAppContext) {
        let (shell, cx) = chat_with(&["first", "second"], cx);
        cx.simulate_input("mine");
        assert_eq!(after("up", &shell, cx), "mine");
        assert_eq!(after("escape", &shell, cx), "mine");
        assert_eq!(
            after("end backspace backspace backspace backspace up", &shell, cx),
            "second"
        );
        cx.simulate_input("!");
        assert_eq!(after("up", &shell, cx), "second!");
        assert_eq!(after("down", &shell, cx), "second!");
    }

    #[gpui::test]
    fn each_chat_brings_back_its_own_messages(cx: &mut TestAppContext) {
        let (shell, cx) = chat_with(&["first"], cx);
        assert_eq!(after("up", &shell, cx), "first");
        shell.update_in(cx, |shell, window, cx| {
            shell.thread_mut(1).expect("the other chat").entries.clear();
            shell.navigate_to(Place::Thread(1), window, cx);
            shell
                .reply
                .update(cx, |reply, cx| crate::text_box::type_in(reply, window, cx));
        });
        settle(cx);
        assert_eq!(after("up", &shell, cx), "");
        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(Place::Thread(0), window, cx);
        });
        settle(cx);
        assert_eq!(after("", &shell, cx), "first");
    }
}
