use gpui::{Context, SharedString};

use super::{Shell, conversation::append_message};
use crate::{
    agent::Status,
    saved::{Look, WaitingMessage},
    threads::{History, ThreadId},
};

impl Shell {
    pub(super) fn keep_queue(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let Some(thread) = self.thread(id) else {
            return;
        };
        let Some(remote) = thread.remote().map(|remote| remote.as_str().to_owned()) else {
            return;
        };
        let queued = WaitingMessage::all_of(&thread.reply_mode);
        let kept = self.looks.get(&remote).map_or(&[][..], |look| &look.queued);
        if kept == queued {
            return;
        }
        let look = self.looks.entry(remote.clone()).or_default();
        look.queued = queued;
        if *look == Look::default() {
            self.looks.remove(&remote);
        }
        self.save_immediately(cx);
    }

    pub(super) fn bring_back_queue(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let queued = self
            .thread(id)
            .and_then(|thread| self.looks.get(thread.remote()?.as_str()))
            .map(|look| look.queued.clone())
            .unwrap_or_default();
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        for message in queued {
            thread.reply_mode.enqueue(message.into());
        }
        if thread.status() == Status::Done {
            self.drain_queued(id, cx);
        }
    }

    pub(super) fn drain_queued(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        if self.engine.connected().is_none() {
            return;
        }
        let next = self
            .thread_mut(id)
            .filter(|thread| thread.can_start_turn() && thread.backend.history == History::Shown)
            .and_then(|thread| thread.reply_mode.pop_queued(0));
        if let Some((text, files)) = next {
            self.send_to_thread(id, text, files, cx);
        }
    }

    pub(super) fn drop_queued(&mut self, id: ThreadId, index: usize, cx: &mut Context<Self>) {
        if let Some(thread) = self.thread_mut(id) {
            thread.reply_mode.pop_queued(index);
        }
        self.keep_queue(id, cx);
        cx.notify();
    }

    pub(super) fn send_to_thread(
        &mut self,
        id: ThreadId,
        text: SharedString,
        files: Vec<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let Some(runner) = self.thread(id).map(|thread| self.runner(thread)) else {
            return;
        };
        let should_send = self
            .thread_mut(id)
            .is_some_and(|thread| append_message(thread, text, files, runner));
        self.keep_queue(id, cx);
        if should_send {
            self.send_live(id, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gpui::{Entity, TestAppContext, VisualTestContext};
    use kratos_api_client::Followed;
    use kratos_protocol::{
        Seq, ThreadEventBody, ThreadId as Remote, TurnChanges, TurnId, TurnOrigin, TurnOutcome,
    };

    use super::super::{
        long_thread::{open_threads, settle},
        settings::Persistence,
    };
    use super::*;
    use crate::{
        agent::Turn,
        engine::{
            self,
            fake::{FakeEngine, thread_details},
        },
        live::sample_event,
        thread_list::ThreadList,
        threads::{Entry, QueuedMessage},
    };

    const MESSAGES: &str = "/api/threads/t/messages";

    fn waiting(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<QueuedMessage> {
        shell.read_with(cx, |shell, _| shell.threads[0].reply_mode.queued().to_vec())
    }

    fn hear(shell: &Entity<Shell>, seq: u64, said: ThreadEventBody, cx: &mut VisualTestContext) {
        let mut heard = sample_event(said);
        if let Followed::Event(event) = &mut heard {
            event.seq = Seq::new(seq);
        }
        shell.update(cx, |shell, cx| {
            let id = shell.threads[0].id;
            shell.apply_live_events(id, vec![heard], cx);
        });
        settle(cx);
    }

    fn started() -> ThreadEventBody {
        ThreadEventBody::TurnStarted {
            turn_id: TurnId::new("turn".into()),
            origin: TurnOrigin::Messages,
        }
    }

    fn ended() -> ThreadEventBody {
        ThreadEventBody::TurnCompleted {
            turn_id: TurnId::new("turn".into()),
            outcome: TurnOutcome::Completed,
            changes: TurnChanges::default(),
            context: None,
            thought_ms: 0,
        }
    }

    fn history_up_to(last: u64) -> serde_json::Value {
        let mut details = thread_details("t");
        details["lastSeq"] = last.into();
        details
    }

    fn after_a_restart(
        shell: &Entity<Shell>,
        engine: &FakeEngine,
        path: &Path,
        details: serde_json::Value,
        cx: &mut VisualTestContext,
    ) {
        engine.answer("/api/threads/t", 200, &details);
        shell.update(cx, |shell, cx| {
            shell.engine.connect(engine.engine());
            shell.looks = crate::saved::load(path).looks;
            shell.threads = ThreadList::default();
            let saved = engine::Saved {
                project: "kratos".into(),
                folder: "/kratos".into(),
                details: serde_json::from_value(details).expect("a chat"),
            };
            shell.show_saved_threads(vec![saved.into()], cx);
        });
        settle(cx);
    }

    #[gpui::test]
    fn waiting_messages_survive_a_restart_and_go_out_once_and_in_order(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let engine = FakeEngine::start();
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("app-settings.json");
        let (shell, cx) = open_threads(cx, [2]);
        let files = vec!["stats.py:3".into()];
        shell.update(cx, |shell, cx| {
            shell.engine.connect(engine.engine());
            shell.persistence = Some(Persistence::new(path.clone()));
            let thread = shell.thread_mut(0).expect("the chat");
            thread.set_remote(Remote::new("t".into()));
            thread.entries.push(Entry::Agent(Turn::live()));
            shell.send_to_thread(0, "first".into(), files.clone(), cx);
            shell.send_to_thread(0, "second".into(), Vec::new(), cx);
        });

        after_a_restart(&shell, &engine, &path, history_up_to(3), cx);
        let both = vec![("first".into(), files), ("second".into(), Vec::new())];
        hear(&shell, 1, started(), cx);
        hear(&shell, 2, ended(), cx);
        assert_eq!(waiting(&shell, cx), both, "an old turn ended, not this one");
        hear(&shell, 3, started(), cx);
        assert_eq!(waiting(&shell, cx), both, "the agent still works");
        assert!(engine.sent_to(MESSAGES).is_empty());

        hear(&shell, 4, ended(), cx);
        assert_eq!(waiting(&shell, cx), both[1..]);
        after_a_restart(&shell, &engine, &path, history_up_to(2), cx);
        hear(&shell, 1, started(), cx);
        assert_eq!(waiting(&shell, cx), both[1..], "the first went out already");
        hear(&shell, 2, ended(), cx);
        assert!(waiting(&shell, cx).is_empty(), "the chat is free");
        after_a_restart(&shell, &engine, &path, history_up_to(0), cx);
        let sent = engine.sent_to(MESSAGES);
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert!(sent[0].contains("first") && sent[0].contains("stats.py"));
        assert!(sent[1].contains("second"));
    }

    #[gpui::test]
    fn a_waiting_message_you_remove_stays_away(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("app-settings.json");
        let (shell, cx) = open_threads(cx, [2]);
        shell.update(cx, |shell, cx| {
            shell.persistence = Some(Persistence::new(path.clone()));
            let thread = shell.thread_mut(0).expect("the chat");
            thread.set_remote(Remote::new("t".into()));
            thread.entries.push(Entry::Agent(Turn::live()));
            shell.send_to_thread(0, "never mind".into(), Vec::new(), cx);
            assert_eq!(crate::saved::load(&path).looks["t"].queued.len(), 1);
            shell.drop_queued(0, 0, cx);
        });
        assert!(crate::saved::load(&path).looks.is_empty());
    }
}
