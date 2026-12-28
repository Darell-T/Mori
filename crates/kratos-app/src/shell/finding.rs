use std::time::Duration;

use gpui::{AnyElement, AppContext as _, Context, Entity, Task, Window};
use gpui_base::input::{InputEvent, TextareaState};

use super::Shell;
use crate::{
    find_in_chat::{FindAction, Hit, Hits, find_bar},
    markdown::Passage,
    threads::ThreadId,
    ui,
};

const COUNT_AGAIN: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(super) enum Find {
    #[default]
    Closed,
    Open(Finding),
}

pub(super) struct Finding {
    chat: ThreadId,
    input: Entity<TextareaState>,
    hits: Hits,
    count_again: Task<()>,
}

impl Shell {
    pub(super) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.current().map(|thread| thread.id) else {
            return;
        };
        if let Find::Open(finding) = &self.find {
            finding.input.update(cx, |input, cx| {
                crate::text_box::type_in(input, window, cx);
                input.select_all(window, cx);
            });
            return;
        }
        let input = cx.new(|cx| {
            let input = ui::textarea((1, 1), "Find in this thread", window, cx);
            crate::text_box::type_in(&input, window, cx);
            input
        });
        cx.subscribe(&input, |shell, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                shell.find_typed(cx);
            }
        })
        .detach();
        self.find = Find::Open(Finding {
            chat,
            input,
            hits: Hits::default(),
            count_again: Task::ready(()),
        });
        cx.notify();
    }

    pub(super) fn close_find(&mut self) {
        if let Find::Open(finding) = std::mem::take(&mut self.find)
            && let Some(thread) = self.thread(finding.chat)
        {
            thread.selection.mark_matches("".into(), None);
        }
    }

    fn passages_in(&self, chat: ThreadId) -> Vec<Passage> {
        self.thread(chat).map_or_else(Vec::new, |thread| {
            crate::thread_view::passages(thread, self.panes.file_links.here(), &self.panes.folder)
        })
    }

    fn find_typed(&mut self, cx: &mut Context<Self>) {
        let Find::Open(Finding { chat, input, .. }) = &self.find else {
            return;
        };
        let query = input.read(cx).value();
        let in_view = self
            .thread(*chat)
            .map_or(0, |thread| thread.nearby.first_in_view());
        let hits = Hits::of(&query, &self.passages_in(*chat)).starting_at(in_view);
        self.show_hits(hits, cx);
    }

    fn handle_find_action(
        &mut self,
        action: FindAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if action == FindAction::Close {
            self.close_find();
            self.focus_typing(window, cx);
            cx.notify();
            return;
        }
        let Find::Open(finding) = &mut self.find else {
            return;
        };
        let mut hits = std::mem::take(&mut finding.hits);
        hits.step(action);
        self.show_hits(hits, cx);
    }

    fn show_hits(&mut self, hits: Hits, cx: &mut Context<Self>) {
        let Find::Open(finding) = &mut self.find else {
            return;
        };
        let current: Option<Hit> = hits.current().cloned();
        finding.hits = hits;
        let query = finding.input.read(cx).value();
        let chat = finding.chat;
        if let Some(thread) = self.thread(chat) {
            if let Some(hit) = &current {
                thread.nearby.bring_near(hit.text);
            }
            thread.selection.mark_matches(query, current);
        }
        cx.notify();
    }

    pub(super) fn find_in_new_words(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let Find::Open(finding) = &mut self.find else {
            return;
        };
        if finding.chat != id {
            return;
        }
        finding.count_again = cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(COUNT_AGAIN).await;
            shell.update(cx, |shell, cx| shell.count_again(cx)).ok();
        });
    }

    pub(super) fn find_in_new_links(&mut self, cx: &mut Context<Self>) {
        if let Find::Open(finding) = &self.find {
            self.find_in_new_words(finding.chat, cx);
        }
    }

    fn count_again(&mut self, cx: &mut Context<Self>) {
        let Find::Open(Finding { chat, input, .. }) = &self.find else {
            return;
        };
        let query = input.read(cx).value();
        let found = Hits::of(&query, &self.passages_in(*chat));
        let Find::Open(finding) = &mut self.find else {
            return;
        };
        finding.hits = found.staying_on(finding.hits.current());
        let current = finding.hits.current().cloned();
        let chat = finding.chat;
        if let Some(thread) = self.thread(chat) {
            thread.selection.keep_marking(current);
        }
        cx.notify();
    }

    pub(super) fn find_bar(&self, id: ThreadId, cx: &Context<Self>) -> Option<AnyElement> {
        let Find::Open(finding) = &self.find else {
            return None;
        };
        if finding.chat != id {
            return None;
        }
        let query = finding.input.read(cx).value();
        let on_action = Self::callback(cx, Self::handle_find_action);
        Some(find_bar(
            &finding.input,
            finding.hits.count(&query),
            &on_action,
        ))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px};

    use super::*;
    use crate::{
        live::Part,
        shell::long_thread::{open_threads, say, settle},
        threads::Place,
    };

    fn count(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
        shell.read_with(cx, |shell, cx| match &shell.find {
            Find::Open(finding) => {
                let query = finding.input.read(cx).value();
                finding.hits.count(&query).to_string()
            }
            Find::Closed => "closed".into(),
        })
    }

    fn find(words: &str, cx: &mut VisualTestContext) {
        cx.simulate_keystrokes("secondary-f");
        settle(cx);
        cx.simulate_input(words);
        settle(cx);
    }

    #[gpui::test]
    fn finding_brings_a_far_match_into_view_and_enter_goes_on(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [120]);
        find("Message 3:", cx);
        assert_eq!(count(&shell, cx), "1 of 1");
        let message = cx.debug_bounds("entry-6").expect("the match is drawn");
        assert!(message.top() > px(40.) && message.bottom() < px(800.));

        cx.simulate_keystrokes("secondary-f");
        cx.simulate_input("move the resize");
        settle(cx);
        let first = count(&shell, cx);
        cx.simulate_keystrokes("enter");
        settle(cx);
        assert_ne!(count(&shell, cx), first);
        cx.simulate_keystrokes("shift-enter");
        settle(cx);
        assert_eq!(count(&shell, cx), first);
    }

    #[gpui::test]
    fn escape_closes_find_and_goes_back_to_the_message_box(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2, 2]);
        find("nowhere at all", cx);
        assert_eq!(count(&shell, cx), "No matches");
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert_eq!(count(&shell, cx), "closed");
        cx.simulate_input("typed");
        let typed = shell.read_with(cx, |shell, cx| shell.reply.read(cx).value());
        assert_eq!(typed, "typed");

        find("resize", cx);
        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(Place::Thread(1), window, cx);
        });
        settle(cx);
        assert_eq!(count(&shell, cx), "closed", "another chat starts clean");
    }

    #[gpui::test]
    fn new_words_are_counted_without_moving_you(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        find("resize", cx);
        assert_eq!(count(&shell, cx), "1 of 4", "all of it is in view");
        cx.simulate_keystrokes("secondary-f");
        cx.simulate_input("pineapple");
        settle(cx);
        assert_eq!(count(&shell, cx), "No matches");
        let reply = Part::Reply {
            id: "r".into(),
            text: "One pineapple, two Pineapples".into(),
        };
        say(&shell, reply, cx);
        shell.update(cx, |shell, cx| shell.find_in_new_words(0, cx));
        cx.executor().advance_clock(COUNT_AGAIN);
        settle(cx);
        assert_eq!(count(&shell, cx), "2 of 2");
        let next = cx.debug_bounds("find-next").expect("the button is drawn");
        cx.simulate_click(next.center(), Modifiers::none());
        settle(cx);
        assert_eq!(count(&shell, cx), "1 of 2");
    }
}
