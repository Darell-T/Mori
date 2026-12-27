use gpui::{Context, SharedString, Window};

use super::Shell;
use crate::threads::{Place, ThreadId};

impl Shell {
    pub(super) fn arrive_from(&mut self, left: Place, window: &mut Window, cx: &mut Context<Self>) {
        let place = self.place();
        if left == place {
            return;
        }
        if let Place::Thread(id) = left
            && let Some(thread) = self.thread_mut(id)
        {
            thread.leave();
        }
        self.close_find();
        if let Some(thread) = self.current_mut() {
            thread.arrive();
            let draft = thread.draft.text.clone();
            self.reply
                .update(cx, |reply, cx| reply.set_value(draft, window, cx));
        }
    }

    pub(super) fn keep_draft(&mut self, cx: &Context<Self>) {
        let text = self.reply.read(cx).value();
        if let Some(thread) = self.current_mut() {
            thread.draft.text = text;
        }
    }

    pub(super) fn attached_files(&self) -> &[SharedString] {
        self.current()
            .map_or(&self.attachments, |thread| &thread.draft.files)
    }

    pub(super) fn attached_files_mut(&mut self) -> &mut Vec<SharedString> {
        let Place::Thread(id) = self.place() else {
            return &mut self.attachments;
        };
        match self.threads.get_mut(id) {
            Some(thread) => &mut thread.draft.files,
            None => &mut self.attachments,
        }
    }

    pub(super) fn show_newest(&self) {
        if let Some(thread) = self.current() {
            thread.transcript.scroll_to_bottom();
        }
    }

    pub(super) fn jump_to_newest(&self, id: ThreadId) {
        if let Some(thread) = self.thread(id) {
            thread.transcript.glide_to_end();
        }
    }

    pub(super) fn jump_to_turn(&self, id: ThreadId, entry: usize) {
        if let Some(thread) = self.thread(id) {
            thread.nearby.glide_to(entry);
        }
    }
}
