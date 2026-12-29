use gpui::{Context, Window};

use super::Shell;
use crate::threads::Place;

impl Shell {
    pub(super) fn take_back_lost_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shows_message_box = matches!(self.place(), Place::Home | Place::Thread(_))
            && !self.panes.dock.is_full_panel();
        if shows_message_box {
            self.focus_typing(window, cx);
        } else {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
pub(super) mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::super::{
        long_thread::settle,
        own_helpers::{CHAT, click, with_engine},
    };
    use super::*;
    use crate::side_panel::PanelTab;

    pub(in crate::shell) fn assert_keyboard_works(
        shell: &Entity<Shell>,
        after: &str,
        cx: &mut VisualTestContext,
    ) {
        settle(cx);
        cx.simulate_input("typed");
        settle(cx);
        shell.update_in(cx, |shell, window, cx| {
            let input = shell.reply.clone();
            assert_eq!(input.read(cx).value(), "typed", "typing after {after}");
            input.update(cx, |input, cx| input.set_value("", window, cx));
        });
    }

    pub(in crate::shell) fn assert_shortcuts_work(
        shell: &Entity<Shell>,
        after: &str,
        cx: &mut VisualTestContext,
    ) {
        settle(cx);
        cx.simulate_keystrokes("secondary-n");
        settle(cx);
        let place = shell.read_with(cx, |shell, _| shell.place());
        assert!(place == Place::Home, "a new thread after {after}");
    }

    fn sending_while_working(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        let (shell, _engine, cx) = with_engine(cx);
        shell.update(cx, |shell, cx| {
            shell.send_to_thread(CHAT, "later".into(), Vec::new(), cx);
            cx.notify();
        });
        settle(cx);
        (shell, cx)
    }

    #[gpui::test]
    fn shortcuts_work_after_send_now(cx: &mut TestAppContext) {
        let (shell, cx) = sending_while_working(cx);
        click("send-now", cx);
        shell.read_with(cx, |shell, _| {
            let chat = shell.thread(CHAT).expect("the chat");
            assert!(chat.reply_mode.queued().is_empty());
        });
        assert_shortcuts_work(&shell, "Send now", cx);
    }

    #[gpui::test]
    fn shortcuts_work_after_an_edit_is_cancelled(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = with_engine(cx);
        shell.update_in(cx, |shell, window, cx| {
            let chat = shell.thread_mut(CHAT).expect("the chat");
            chat.last_turn().expect("a turn").live.end = Some(crate::live::End::Done);
            shell.edit_message(CHAT, 0, window, cx);
            cx.notify();
        });
        settle(cx);
        click("cancel-edit", cx);
        assert_shortcuts_work(&shell, "Cancel", cx);
    }

    #[gpui::test]
    fn shortcuts_work_on_pages_without_a_message_box(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = with_engine(cx);
        for place in [Place::Settings, Place::PullRequests] {
            shell.update_in(cx, |shell, window, cx| shell.navigate_to(place, window, cx));
            assert_shortcuts_work(&shell, "opening a page", cx);
        }
        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(Place::Thread(CHAT), window, cx);
            shell.show_tab(PanelTab::Files);
            shell.panes.dock.toggle_panel_full();
            cx.notify();
        });
        assert_shortcuts_work(&shell, "the panel took the whole window", cx);
    }
}
