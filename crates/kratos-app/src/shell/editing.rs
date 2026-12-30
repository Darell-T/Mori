use gpui::{Context, Focusable as _, SharedString, Window};

use super::Shell;
use crate::threads::{Draft, Entry, ThreadId};

impl Shell {
    pub(super) fn edit_message(
        &mut self,
        id: ThreadId,
        entry_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = self.input_of(id).read(cx).value();
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        if !thread.can_start_turn() || !thread.reply_mode.queued().is_empty() {
            return;
        }
        let Some(Entry::You { text, .. }) = thread.entries.get(entry_index) else {
            return;
        };
        let text = text.clone();
        if !thread.reply_mode.is_editing() {
            let files = std::mem::take(&mut thread.draft.files);
            thread.reply_mode.edit(Draft { text: typed, files });
        }
        self.write_in_box(id, text, window, cx);
        self.input_of(id).focus_handle(cx).focus(window, cx);
    }

    pub(super) fn end_edit(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        let Some(set_aside) = thread.reply_mode.end_edit() else {
            return;
        };
        thread.draft.files = set_aside.files;
        self.write_in_box(id, set_aside.text, window, cx);
    }

    pub(super) fn write_in_box(
        &mut self,
        id: ThreadId,
        text: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input_of(id)
            .clone()
            .update(cx, |input, cx| input.set_value(text, window, cx));
        self.keep_draft_of(id, cx);
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::super::{
        long_thread::{open_threads, settle},
        own_helpers::click,
    };
    use super::*;
    use crate::{engine::fake::FakeEngine, threads::Thread};

    const UNFINISHED: &str = "Half a thought";

    fn editing_the_first_message(
        cx: &mut TestAppContext,
    ) -> (Entity<Shell>, &mut VisualTestContext) {
        let (shell, cx) = open_threads(cx, [4]);
        cx.simulate_input(UNFINISHED);
        shell.update_in(cx, |shell, window, cx| {
            shell.attached_files_mut().push("stats.py:3".into());
            shell.edit_message(0, 0, window, cx);
            shell.edit_message(0, 2, window, cx);
            shell.edit_message(0, 0, window, cx);
            assert!(shell.attached_files().is_empty());
            cx.notify();
        });
        settle(cx);
        (shell, cx)
    }

    fn in_the_box(shell: &Entity<Shell>, cx: &VisualTestContext) -> (String, Vec<SharedString>) {
        shell.read_with(cx, |shell, cx| {
            let draft = &shell.thread(0).expect("the chat").draft;
            let typed = shell.reply.read(cx).value();
            assert_eq!(draft.text, typed, "the chat keeps what the box shows");
            (typed.to_string(), draft.files.clone())
        })
    }

    fn words(thread: &Thread) -> Vec<String> {
        let said = thread.entries.iter().map(|entry| match entry {
            Entry::You { text, .. } => text.to_string(),
            Entry::Agent(turn) => turn.text(),
            Entry::TookOver(_) | Entry::FromSideChat(_) => String::new(),
        });
        said.collect()
    }

    fn unfinished() -> (String, Vec<SharedString>) {
        (UNFINISHED.into(), vec!["stats.py:3".into()])
    }

    #[gpui::test]
    fn cancelling_an_edit_brings_back_what_you_were_typing(cx: &mut TestAppContext) {
        let (shell, cx) = editing_the_first_message(cx);
        assert!(in_the_box(&shell, cx).0.starts_with("Message 0"));
        click("cancel-edit", cx);
        assert_eq!(in_the_box(&shell, cx), unfinished());
        assert!(cx.debug_bounds("cancel-edit").is_none());
    }

    #[gpui::test]
    fn an_edited_message_is_a_new_one_and_nothing_before_it_goes_away(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let engine = FakeEngine::start();
        let (shell, cx) = editing_the_first_message(cx);
        let before = shell.update_in(cx, |shell, window, cx| {
            shell.engine.connect(engine.engine());
            let thread = shell.thread_mut(0).expect("the chat");
            thread.set_remote(kratos_protocol::ThreadId::new("t".into()));
            let before = words(thread);
            shell.reply.update(cx, |reply, cx| {
                reply.set_value("Message 0, but better", window, cx);
            });
            shell.send(window, cx);
            before
        });
        shell.read_with(cx, |shell, _| {
            let thread = shell.thread(0).expect("the chat");
            let entries = &thread.entries;
            assert_eq!(words(thread)[..before.len()], before);
            assert_eq!(entries.len(), before.len() + 2);
            let sent = &entries[before.len()];
            assert!(
                matches!(sent, Entry::You { text, files } if text == "Message 0, but better" && files.is_empty()),
                "the edited text alone goes out"
            );
        });
        assert_eq!(in_the_box(&shell, cx), unfinished());
        settle(cx);
        assert_eq!(engine.sent_to("/api/threads/t/messages").len(), 1);
    }

    #[gpui::test]
    fn a_message_that_has_to_wait_during_an_edit_is_kept(cx: &mut TestAppContext) {
        let (shell, cx) = editing_the_first_message(cx);
        shell.update(cx, |shell, cx| {
            let thread = shell.thread_mut(0).expect("the chat");
            let turn = crate::agent::Turn::live();
            thread.entries.push(Entry::Agent(turn));
            shell.send_to_thread(0, "Two comments".into(), Vec::new(), cx);
            let replies = &shell.thread(0).expect("the chat").reply_mode;
            assert_eq!(replies.queued().len(), 1);
            assert!(replies.is_editing());
        });
    }
}
