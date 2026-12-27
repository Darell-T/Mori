use gpui::{AppContext as _, Context};

use super::Shell;
use crate::threads::{Start, Thread, ThreadId};

impl Shell {
    pub(super) fn stop_turn(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        self.stop_live(id, cx);
        if let Some(turn) = self.thread_mut(id).and_then(Thread::last_turn) {
            turn.stop();
        }
    }

    pub(super) fn stop_live(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.connected().cloned() else {
            return;
        };
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        let Some(remote) = thread.remote().cloned() else {
            thread.backend.start.stop_once_started();
            return;
        };
        cx.spawn(async move |shell, cx| {
            let stopped = cx
                .background_spawn(async move { engine.stop(&remote) })
                .await;
            if let Err(error) = stopped {
                eprintln!("kratos: the agent was not stopped: {error}");
                shell
                    .update(cx, |shell, cx| {
                        if let Some(thread) = shell.thread_mut(id) {
                            thread.could_not_stop();
                        }
                        cx.notify();
                    })
                    .ok();
            }
        })
        .detach();
    }

    pub(super) fn stop_if_asked_early(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let start = self.thread_mut(id).map(|thread| &mut thread.backend.start);
        let Some(start) = start else {
            return;
        };
        match *start {
            Start::StopOnceStarted => {
                *start = Start::Stopping;
                self.stop_live(id, cx);
            }
            Start::Over | Start::OnItsWay | Start::Stopping => *start = Start::Over,
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use kratos_api_client::Followed;
    use kratos_protocol::{
        MessageId, MessageInput, MessageOrigin, MessageStatus, RequiredText, ThreadEventBody,
        ThreadId as Remote, TurnChanges, TurnId, TurnOrigin, TurnOutcome,
    };

    use super::super::{
        conversation::append_message,
        live_link::Runner,
        long_thread::{open_threads, settle},
    };
    use super::*;
    use crate::{
        agent::Status,
        engine::{Started, fake::FakeEngine},
        live::sample_event,
        threads::ProjectPlace,
    };

    const STOP: &str = "/api/threads/t/stop";
    const MESSAGES: &str = "/api/threads/t/messages";

    fn just_sent(cx: &mut TestAppContext) -> (Entity<Shell>, FakeEngine, &mut VisualTestContext) {
        cx.executor().allow_parking();
        let engine = FakeEngine::start();
        let (shell, cx) = open_threads(cx, [0]);
        shell.update(cx, |shell, _| {
            shell.engine.connect(engine.engine());
            let thread = shell.thread_mut(0).expect("the chat");
            assert!(append_message(
                thread,
                "Fix it".into(),
                Vec::new(),
                Runner::Engine
            ));
            thread.sent_to_engine();
            thread.backend.start = Start::OnItsWay;
        });
        (shell, engine, cx)
    }

    fn has_started(shell: &Entity<Shell>, engine: &FakeEngine, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, cx| {
            let started = Started {
                title: "Fix it".into(),
                thread: Remote::new("t".into()),
                place: ProjectPlace::LocalCheckout,
            };
            shell.sent_live(0, &engine.engine(), Ok(Some(started)), cx);
        });
        settle(cx);
    }

    fn hear(shell: &Entity<Shell>, said: Vec<ThreadEventBody>, cx: &mut VisualTestContext) {
        let batch: Vec<Followed> = said.into_iter().map(sample_event).collect();
        shell.update(cx, |shell, cx| shell.apply_live_events(0, batch, cx));
        settle(cx);
    }

    fn queued() -> ThreadEventBody {
        ThreadEventBody::MessageQueued {
            message_id: MessageId::new("m".into()),
            input: vec![MessageInput::Text {
                text: RequiredText::new("Fix it").expect("words"),
            }],
            origin: MessageOrigin::User,
        }
    }

    fn never_ran() -> Vec<ThreadEventBody> {
        let status = MessageStatus::Draft;
        let message_id = MessageId::new("m".into());
        vec![
            queued(),
            ThreadEventBody::MessageStatusChanged { message_id, status },
        ]
    }

    fn was_interrupted() -> Vec<ThreadEventBody> {
        let turn_id = TurnId::new("turn".into());
        vec![
            queued(),
            ThreadEventBody::TurnStarted {
                turn_id: turn_id.clone(),
                origin: TurnOrigin::Messages,
            },
            ThreadEventBody::TurnCompleted {
                turn_id,
                outcome: TurnOutcome::Interrupted,
                changes: TurnChanges::default(),
                context: None,
            },
        ]
    }

    fn status(shell: &Entity<Shell>, cx: &VisualTestContext) -> Status {
        shell.read_with(cx, |shell, _| shell.thread(0).expect("the chat").status())
    }

    #[gpui::test]
    fn stop_right_after_the_first_message_stops_the_agent_once_it_started(cx: &mut TestAppContext) {
        for how_it_ends in [never_ran(), was_interrupted()] {
            let (shell, engine, cx) = just_sent(cx);
            shell.update(cx, |shell, cx| {
                shell.stop_turn(0, cx);
                shell.send_to_thread(0, "Do this instead".into(), Vec::new(), cx);
            });
            assert_eq!(status(&shell, cx), Status::Stopped);
            assert_eq!(engine.heard("POST", STOP), 0, "nothing to stop yet");

            has_started(&shell, &engine, cx);
            assert_eq!(engine.heard("POST", STOP), 1);
            assert!(engine.sent_to(MESSAGES).is_empty(), "it waits for the stop");

            hear(&shell, how_it_ends, cx);
            assert_eq!(status(&shell, cx), Status::Working);
            let sent = engine.sent_to(MESSAGES);
            assert!(
                sent.len() == 1 && sent[0].contains("Do this instead"),
                "{sent:?}"
            );
        }
    }

    #[gpui::test]
    fn a_chat_nobody_stopped_starts_as_usual(cx: &mut TestAppContext) {
        let (shell, engine, cx) = just_sent(cx);
        has_started(&shell, &engine, cx);
        assert_eq!(engine.heard("POST", STOP), 0);
        assert_eq!(status(&shell, cx), Status::Working);
    }

    #[gpui::test]
    fn a_stop_the_engine_refuses_says_the_agent_still_works(cx: &mut TestAppContext) {
        let (shell, engine, cx) = just_sent(cx);
        has_started(&shell, &engine, cx);
        engine.answer(STOP, 500, &serde_json::json!({ "error": "no" }));
        shell.update(cx, |shell, cx| shell.stop_turn(0, cx));
        assert_eq!(status(&shell, cx), Status::Stopped);
        settle(cx);
        assert_eq!(status(&shell, cx), Status::Working);
        let said = shell.update(cx, |shell, _| {
            let turn = shell.thread_mut(0).and_then(Thread::last_turn);
            turn.expect("a turn").text()
        });
        assert!(said.contains("could not be stopped"), "{said}");
    }

    #[gpui::test]
    fn a_refused_stop_is_told_on_the_turn_that_was_stopped(cx: &mut TestAppContext) {
        let (shell, engine, cx) = just_sent(cx);
        has_started(&shell, &engine, cx);
        engine.answer(STOP, 500, &serde_json::json!({ "error": "no" }));
        shell.update(cx, |shell, cx| {
            shell.stop_turn(0, cx);
            shell.send_to_thread(0, "Do this instead".into(), Vec::new(), cx);
        });
        settle(cx);
        shell.read_with(cx, |shell, _| {
            let thread = shell.thread(0).expect("the chat");
            let said: Vec<_> = thread.turns().map(crate::agent::Turn::text).collect();
            assert!(said[0].contains("could not be stopped"), "{said:?}");
            assert!(!said[1].contains("could not be stopped"), "{said:?}");
        });
    }
}
