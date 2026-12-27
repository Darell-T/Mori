use gpui::{Context, Window};

use super::Shell;
use crate::text_size::{self, TextSize};

impl Shell {
    pub(super) fn set_text_size(
        &mut self,
        size: TextSize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.appearance.text_size == size {
            return;
        }
        self.appearance.text_size = size;
        text_size::set(size);
        for thread in self.threads.iter() {
            thread.nearby.changed_from(0);
        }
        self.apply_theme(window, cx);
        self.schedule_save(cx);
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Pixels, TestAppContext, VisualTestContext};

    use super::super::long_thread::{open_threads, settle};
    use super::*;

    fn heights(cx: &mut VisualTestContext) -> (Pixels, Pixels) {
        let message = cx.debug_bounds("message-text").expect("the message box");
        let row = cx
            .debug_bounds("thread-0")
            .expect("the row shows")
            .size
            .height;
        (message.size.height, row)
    }

    fn chosen(shell: &Entity<Shell>, cx: &VisualTestContext) -> (TextSize, f32) {
        shell.read_with(cx, |shell, _| {
            (shell.appearance.text_size, shell.code_style.size)
        })
    }

    #[gpui::test]
    fn the_keys_step_the_chat_text_and_leave_the_sidebar_alone(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        let (normal, code) = chosen(&shell, cx);
        let (message, row) = heights(cx);
        assert_eq!(normal, TextSize::Normal);
        cx.simulate_keystrokes("secondary-=");
        settle(cx);
        let (size, bigger_code) = chosen(&shell, cx);
        assert_eq!(size, TextSize::Large);
        assert!(bigger_code > code);
        let (bigger_message, same_row) = heights(cx);
        assert!(bigger_message > message, "{bigger_message:?} {message:?}");
        assert_eq!(same_row, row);
        cx.simulate_keystrokes("secondary-- secondary--");
        settle(cx);
        assert_eq!(chosen(&shell, cx).0, TextSize::Small);
        assert!(heights(cx).0 < message);
    }

    #[gpui::test]
    fn a_long_chat_stays_at_its_end_when_the_text_grows(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [40]);
        shell.update_in(cx, |shell, window, cx| {
            shell
                .current()
                .expect("the chat")
                .transcript
                .scroll_to_bottom();
            shell.set_text_size(TextSize::Larger, window, cx);
        });
        settle(cx);
        shell.read_with(cx, |shell, _| {
            let handle = &shell.current().expect("the chat").transcript.handle;
            let left = handle.max_offset().y + handle.offset().y;
            assert!(left.abs() < gpui::px(2.), "{left:?} left below");
        });
    }
}
