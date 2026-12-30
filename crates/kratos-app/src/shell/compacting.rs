use gpui::{Context, Entity};
use kratos_protocol::ContextLimit;

use super::Shell;
use crate::{
    context_panel::{CompactNow, ContextAsk, ContextMeter, InChat, NextModel},
    engine::Engine,
    provider::Model,
    threads::{CompactAsk, Thread, ThreadId},
};

impl Shell {
    pub(super) fn hear_context_meter(
        &mut self,
        meter: &Entity<ContextMeter>,
        ask: &ContextAsk,
        cx: &mut Context<Self>,
    ) {
        match *ask {
            ContextAsk::WhatFillsIt(chat) => self.read_what_fills(chat, meter, cx),
            ContextAsk::MoveHomeMark(limit) => {
                self.new_thread.limit = limit.map(|limit| (self.defaults.model, limit));
                cx.notify();
            }
            ContextAsk::Compact(chat) => self.compact(chat, cx),
            ContextAsk::MoveMark { chat, limit } => self.move_mark(chat, limit, meter, cx),
        }
    }

    pub(super) fn sync_context_meter(&self, cx: &mut Context<Self>) {
        let shown = self.current().map(|thread| self.in_chat(thread));
        let model = self
            .current()
            .map_or(self.defaults.model, |thread| thread.in_charge().model);
        let model_max = model.max_context_tokens().unwrap_or(0);
        let working =
            self.mode == super::RunMode::Live && self.current().is_some_and(Thread::is_busy);
        let turn = if working {
            crate::context_panel::TurnState::Working
        } else {
            crate::context_panel::TurnState::Idle
        };
        self.context_meter.update(cx, |meter, cx| {
            meter.set_model(
                model_max,
                model.subscription,
                self.new_thread.limit_for(model),
                cx,
            );
            meter.set_turn(turn);
            meter.show(shown, cx);
        });
    }

    fn in_chat(&self, thread: &Thread) -> InChat {
        let size = thread.context.size();
        let next_model = size
            .and_then(|size| self.too_small_for(thread, size.tokens))
            .unwrap_or_default();
        InChat {
            chat: thread.id,
            provider: answering_model(thread).subscription,
            agent: answering_model(thread).label(),
            size: thread.context,
            own_limit: thread.backend.own_limit.tokens(),
            compact: compact_now(thread),
            next_model,
        }
    }

    fn too_small_for(&self, thread: &Thread, tokens: i64) -> Option<NextModel> {
        let picked = thread.in_charge().model;
        if picked == answering_model(thread) {
            return None;
        }
        let window = self.window_seen_for(picked)?;
        (tokens > window).then(|| NextModel::TooSmall {
            name: picked.label(),
            window,
        })
    }

    fn window_seen_for(&self, model: Model) -> Option<i64> {
        self.threads
            .iter()
            .filter(|thread| thread.backend.last_sent.model() == Some(model))
            .find_map(|thread| thread.context.size())
            .map(|size| size.window)
    }

    fn read_what_fills(
        &self,
        chat: ThreadId,
        meter: &Entity<ContextMeter>,
        cx: &mut Context<Self>,
    ) {
        let meter = meter.downgrade();
        self.spawn_for_chat(chat, cx, Engine::context, move |_, read, cx| {
            if let Ok(report) = read {
                meter
                    .update(cx, |meter, cx| meter.tell(chat, report, cx))
                    .ok();
            }
        });
    }

    pub(super) fn compact(&mut self, chat: ThreadId, cx: &mut Context<Self>) {
        let started = self.spawn_for_chat(chat, cx, Engine::compact, move |shell, asked, cx| {
            if let Err(error) = asked {
                if let Some(thread) = shell.thread_mut(chat) {
                    thread.compact_failed(error.to_string().into());
                    thread.transcript.scroll_to_bottom();
                }
                shell.drain_queued(chat, cx);
                cx.notify();
            }
        });
        if started {
            if let Some(thread) = self.thread_mut(chat) {
                thread.backend.compacting = CompactAsk::OnItsWay;
            }
            cx.notify();
        }
    }

    fn move_mark(
        &self,
        chat: ThreadId,
        limit: Option<ContextLimit>,
        meter: &Entity<ContextMeter>,
        cx: &mut Context<Self>,
    ) {
        let meter = meter.downgrade();
        self.spawn_for_chat(
            chat,
            cx,
            move |engine, remote| engine.limit_context(remote, limit),
            move |_, moved, cx| {
                if moved.is_err() {
                    meter.update(cx, ContextMeter::mark_refused).ok();
                }
            },
        );
    }

    pub(super) fn remote_of(&self, chat: ThreadId) -> Option<kratos_protocol::ThreadId> {
        self.thread(chat)?.remote().cloned()
    }
}

pub(super) fn compact_now(thread: &Thread) -> CompactNow {
    match thread.context.size() {
        None => CompactNow::BeforeFirstReply,
        Some(_) if thread.can_start_turn() => CompactNow::Ready,
        Some(_) => CompactNow::WhenTurnEnds,
    }
}

fn answering_model(thread: &Thread) -> Model {
    let picked = thread.in_charge().model;
    thread.backend.last_sent.model().unwrap_or(picked)
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};
    use kratos_protocol::{
        CompactStart, CompactedSize, Compaction, MessageId, MessageInput, MessageOrigin,
        RequiredText, ThreadEventBody, TurnChanges, TurnId, TurnOrigin, TurnOutcome,
    };

    use super::*;
    use crate::{
        compacted::ContextSize,
        engine::fake::{FakeEngine, thread_details},
        live::sample_event,
        provider::Provider,
        shell::{
            conversation::append_message,
            live_link::Runner,
            long_thread::{open_threads, settle},
        },
        threads::{ContextLevel, LastSent},
    };

    const COMPACT: &str = "/api/threads/t/compact";
    const CONTEXT: &str = "/api/threads/t/context";
    const SETTINGS: &str = "/api/threads/t/settings";
    const FULL: ContextSize = ContextSize {
        tokens: 212_000,
        window: 1_000_000,
    };

    fn chat(
        size: ContextLevel,
        cx: &mut TestAppContext,
    ) -> (Entity<Shell>, FakeEngine, &mut VisualTestContext) {
        cx.executor().allow_parking();
        let engine = FakeEngine::start();
        let (shell, cx) = open_threads(cx, [2, 2]);
        shell.update(cx, |shell, cx| {
            shell.engine.connect(engine.engine());
            let thread = shell.thread_mut(0).expect("the chat");
            thread.set_remote(kratos_protocol::ThreadId::new("t".into()));
            thread.backend.last_sent = LastSent::With(thread.defaults);
            thread.context = size;
            cx.notify();
        });
        settle(cx);
        (shell, engine, cx)
    }

    fn click(name: &'static str, cx: &mut VisualTestContext) {
        let place = cx
            .debug_bounds(name)
            .unwrap_or_else(|| panic!("{name} is drawn"));
        cx.simulate_click(place.center(), Modifiers::none());
        settle(cx);
    }

    fn hear(shell: &Entity<Shell>, events: Vec<ThreadEventBody>, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, cx| {
            let events = events.into_iter().map(sample_event).collect();
            shell.apply_live_events(0, events, cx);
            cx.notify();
        });
        settle(cx);
    }

    fn let_the_live_line_leave(cx: &mut VisualTestContext) {
        for _ in 0..20 {
            if cx.debug_bounds("live-line").is_none() {
                return;
            }
            settle(cx);
        }
        panic!("the live line never left");
    }

    fn turn() -> TurnId {
        TurnId::new("compacting".into())
    }

    fn asked() -> Vec<ThreadEventBody> {
        vec![
            ThreadEventBody::MessageQueued {
                message_id: MessageId::new("m-compact".into()),
                input: vec![MessageInput::Text {
                    text: RequiredText::new("/compact").expect("not blank"),
                }],
                origin: MessageOrigin::Compact,
            },
            ThreadEventBody::TurnStarted {
                turn_id: turn(),
                origin: TurnOrigin::Messages,
            },
        ]
    }

    fn compacted(size: CompactedSize) -> ThreadEventBody {
        ThreadEventBody::ContextCompacted {
            compaction: Compaction {
                started: CompactStart::Asked,
                size,
                summary: Some("The login test is fixed.".into()),
            },
        }
    }

    fn ended(outcome: TurnOutcome) -> ThreadEventBody {
        ThreadEventBody::TurnCompleted {
            turn_id: turn(),
            outcome,
            changes: TurnChanges::default(),
            context: None,
            thought_ms: 0,
        }
    }

    fn entries(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> usize {
        shell.read_with(cx, |shell, _| {
            shell.thread(0).expect("the chat").entries.len()
        })
    }

    fn doing(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<String> {
        shell.read_with(cx, |shell, _| {
            let thread = shell.thread(0).expect("the chat");
            thread
                .live_step(std::path::Path::new(""))
                .map(|step| step.words.to_string())
        })
    }

    fn size(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<ContextSize> {
        shell.read_with(cx, |shell, _| {
            shell.thread(0).expect("the chat").context.size()
        })
    }

    #[gpui::test]
    fn the_panel_asks_what_fills_the_context_only_when_it_opens(cx: &mut TestAppContext) {
        let (_, engine, cx) = chat(ContextLevel::Used(FULL), cx);
        assert!(engine.sent_to(CONTEXT).is_empty());
        click("context-hairline", cx);
        assert_eq!(engine.sent_to(CONTEXT).len(), 1);
        assert!(cx.debug_bounds("context-part-0").is_some());
        assert!(cx.debug_bounds("compacts-at-mark").is_some());
    }

    #[gpui::test]
    fn clicking_the_ring_while_its_panel_is_open_closes_it(cx: &mut TestAppContext) {
        let (_, _, cx) = chat(ContextLevel::Used(FULL), cx);
        click("context-hairline", cx);
        assert!(cx.debug_bounds("context-panel").is_some());
        click("context-hairline", cx);
        assert!(cx.debug_bounds("context-panel").is_none());
    }

    fn limits_sent(engine: &FakeEngine) -> Vec<serde_json::Value> {
        engine
            .sent_to(SETTINGS)
            .iter()
            .map(|body| {
                let body: serde_json::Value = serde_json::from_str(body).expect("json");
                body["contextLimitTokens"].clone()
            })
            .collect()
    }

    fn limited_to(tokens: Option<i64>) -> ThreadEventBody {
        ThreadEventBody::SettingsChanged {
            settings: kratos_protocol::ThreadSettings {
                context_limit_tokens: tokens.and_then(ContextLimit::from_stored),
                ..kratos_protocol::ThreadSettings::default()
            },
        }
    }

    #[gpui::test]
    fn dragging_the_mark_saves_it_once_when_you_let_go(cx: &mut TestAppContext) {
        let (_, engine, cx) = chat(ContextLevel::Used(FULL), cx);
        click("context-hairline", cx);
        let from = cx
            .debug_bounds("compacts-at-mark")
            .expect("the mark")
            .center();
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        settle(cx);
        let bar = cx.debug_bounds("context-bar").expect("the bar").size.width;
        for along in [0.05, 0.2] {
            let to = from - point(bar * along, px(0.));
            cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
            settle(cx);
        }
        assert!(limits_sent(&engine).is_empty(), "still holding it");
        let to = from - point(bar * 0.2, px(0.));
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        settle(cx);
        assert_eq!(limits_sent(&engine), [200_000]);
        assert!(cx.debug_bounds("context-panel").is_some());
    }

    #[gpui::test]
    fn clicking_the_mark_without_moving_it_saves_nothing(cx: &mut TestAppContext) {
        let (_, engine, cx) = chat(ContextLevel::Used(FULL), cx);
        click("context-hairline", cx);
        click("compacts-at-mark", cx);
        assert!(limits_sent(&engine).is_empty());
    }

    #[gpui::test]
    fn arrow_keys_move_the_mark_and_reset_gives_it_back(cx: &mut TestAppContext) {
        let (shell, engine, cx) = chat(ContextLevel::Used(FULL), cx);
        click("context-hairline", cx);
        assert!(cx.debug_bounds("reset-mark").is_none());
        click("compacts-at-mark", cx);
        cx.simulate_keystrokes("left");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("left").expect("a key"),
        });
        settle(cx);
        assert_eq!(limits_sent(&engine), [390_000]);
        hear(&shell, vec![limited_to(Some(390_000))], cx);
        click("reset-mark", cx);
        assert_eq!(limits_sent(&engine)[1..], [serde_json::Value::Null]);
        hear(&shell, vec![limited_to(None)], cx);
        assert!(cx.debug_bounds("reset-mark").is_none());
    }

    #[gpui::test]
    fn compact_now_asks_the_engine_once_and_closes_the_panel(cx: &mut TestAppContext) {
        let (_, engine, cx) = chat(ContextLevel::Used(FULL), cx);
        click("context-hairline", cx);
        click("compact-now", cx);
        assert_eq!(engine.sent_to(COMPACT).len(), 1);
        assert!(cx.debug_bounds("context-panel").is_none());
        click("context-hairline", cx);
        click("compact-now", cx);
        assert_eq!(engine.sent_to(COMPACT).len(), 1, "one is on its way");
    }

    #[gpui::test]
    fn compact_now_is_off_before_the_first_reply(cx: &mut TestAppContext) {
        let (_, engine, cx) = chat(ContextLevel::Unknown, cx);
        click("context-hairline", cx);
        click("compact-now", cx);
        assert!(engine.sent_to(COMPACT).is_empty());
        assert!(engine.sent_to(CONTEXT).is_empty());
    }

    #[gpui::test]
    fn compacting_says_so_and_leaves_one_line_without_your_words(cx: &mut TestAppContext) {
        let (shell, _, cx) = chat(ContextLevel::Used(FULL), cx);
        let before = entries(&shell, cx);
        hear(&shell, asked(), cx);
        assert_eq!(doing(&shell, cx).as_deref(), Some("Compacting"));
        assert_eq!(entries(&shell, cx), before + 1, "no message bubble");
        let size_after = CompactedSize::BeforeAndAfter {
            before_tokens: 212_000,
            after_tokens: 54_000,
        };
        hear(
            &shell,
            vec![compacted(size_after), ended(TurnOutcome::Completed)],
            cx,
        );
        assert_eq!(doing(&shell, cx), None);
        assert_eq!(
            size(&shell, cx),
            Some(ContextSize {
                tokens: 54_000,
                ..FULL
            })
        );
        let_the_live_line_leave(cx);
        assert!(cx.debug_bounds("compacted-summary").is_none());
        click("compacted-summary-button", cx);
        assert!(cx.debug_bounds("compacted-summary").is_some());
    }

    #[gpui::test]
    fn an_unreported_size_after_empties_the_ring(cx: &mut TestAppContext) {
        let (shell, _, cx) = chat(ContextLevel::Used(FULL), cx);
        let before = CompactedSize::Before {
            before_tokens: 212_000,
        };
        hear(&shell, asked(), cx);
        hear(&shell, vec![compacted(before)], cx);
        assert_eq!(size(&shell, cx), None);
    }

    #[gpui::test]
    fn a_failed_compaction_gives_its_reason_once(cx: &mut TestAppContext) {
        let (shell, _, cx) = chat(ContextLevel::Used(FULL), cx);
        let reason = "Not enough messages to compact.";
        let failed = || TurnOutcome::Failed {
            error: reason.into(),
        };
        let told = || ThreadEventBody::CompactFailed {
            error: reason.into(),
        };
        for order in [[told(), ended(failed())], [ended(failed()), told()]] {
            let before = entries(&shell, cx);
            hear(&shell, asked(), cx);
            hear(&shell, order.into(), cx);
            assert_eq!(entries(&shell, cx), before + 1);
            assert!(cx.debug_bounds("compacted-reason").is_some());
            assert!(cx.debug_bounds("trouble").is_none());
        }
        assert_eq!(size(&shell, cx), Some(FULL), "nothing was compacted");
    }

    #[gpui::test]
    fn an_automatic_one_stays_inside_the_turn_it_happened_in(cx: &mut TestAppContext) {
        let (shell, _, cx) = chat(ContextLevel::Used(FULL), cx);
        let before = entries(&shell, cx);
        hear(
            &shell,
            vec![
                ThreadEventBody::TurnStarted {
                    turn_id: turn(),
                    origin: TurnOrigin::Messages,
                },
                compacted(CompactedSize::Unreported),
            ],
            cx,
        );
        assert_eq!(entries(&shell, cx), before + 1);
        assert_eq!(doing(&shell, cx).as_deref(), Some("Thinking"));
    }

    #[gpui::test]
    fn a_picked_model_that_cannot_hold_the_chat_is_named_before_you_send(cx: &mut TestAppContext) {
        let (shell, _, cx) = chat(ContextLevel::Used(FULL), cx);
        let smaller = Provider::Claude.models()[1];
        shell.update(cx, |shell, cx| {
            shell.apply_model_choice(crate::picker::Choice::Model(smaller), cx);
            cx.notify();
        });
        settle(cx);
        click("context-hairline", cx);
        assert!(cx.debug_bounds("context-too-small").is_none(), "not known");
        shell.update(cx, |shell, cx| {
            let other = shell.thread_mut(1).expect("the other chat");
            other.defaults.set_model(smaller);
            other.backend.last_sent = LastSent::With(other.defaults);
            other.context = ContextLevel::Used(ContextSize {
                tokens: 1,
                window: 200_000,
            });
            cx.notify();
        });
        settle(cx);
        assert!(cx.debug_bounds("context-too-small").is_some());
    }

    #[gpui::test]
    fn stopping_a_queued_compact_that_becomes_a_draft_reenables_compact_now(
        cx: &mut TestAppContext,
    ) {
        let (shell, engine, cx) = chat(ContextLevel::Used(FULL), cx);
        let compact_id = MessageId::new("m-compact".into());
        hear(
            &shell,
            vec![
                ThreadEventBody::MessageQueued {
                    message_id: compact_id.clone(),
                    input: vec![MessageInput::Text {
                        text: RequiredText::new("/compact").expect("not blank"),
                    }],
                    origin: MessageOrigin::Compact,
                },
                ThreadEventBody::MessageStatusChanged {
                    message_id: compact_id,
                    status: kratos_protocol::MessageStatus::Draft,
                },
            ],
            cx,
        );
        click("context-hairline", cx);
        click("compact-now", cx);
        assert_eq!(
            engine.sent_to(COMPACT).len(),
            1,
            "Compact now stayed stuck disabled after the queued compact became a Draft"
        );
    }

    fn write_while_compacting_starts(
        shell: &Entity<Shell>,
        engine: &FakeEngine,
        cx: &mut VisualTestContext,
    ) {
        engine.answer(COMPACT, 200, &thread_details("t"));
        click("context-hairline", cx);
        click("compact-now", cx);
        let is_sent = shell.update(cx, |shell, _| {
            append_message(
                shell.thread_mut(0).expect("the chat"),
                "Fix the bug".into(),
                Vec::new(),
                Runner::Engine,
            )
        });
        assert!(!is_sent, "the message waits for the compact");
    }

    fn held_messages(shell: &Entity<Shell>, cx: &VisualTestContext) -> usize {
        shell.read_with(cx, |shell, _| {
            let chat = shell.thread(0).expect("the chat");
            chat.reply_mode.queued().len()
        })
    }

    #[gpui::test]
    fn a_message_written_while_a_compact_starts_is_sent_after_it(cx: &mut TestAppContext) {
        let (shell, engine, cx) = chat(ContextLevel::Used(FULL), cx);
        write_while_compacting_starts(&shell, &engine, cx);
        hear(&shell, asked(), cx);
        assert_eq!(held_messages(&shell, cx), 1);
        assert_eq!(doing(&shell, cx).as_deref(), Some("Compacting"));
        let done = vec![
            compacted(CompactedSize::Unreported),
            ended(TurnOutcome::Completed),
        ];
        hear(&shell, done, cx);
        assert_eq!(held_messages(&shell, cx), 0);
    }

    #[gpui::test]
    fn a_message_written_while_a_compact_starts_is_sent_when_it_fails(cx: &mut TestAppContext) {
        let (shell, engine, cx) = chat(ContextLevel::Used(FULL), cx);
        write_while_compacting_starts(&shell, &engine, cx);
        let failed = ThreadEventBody::CompactFailed {
            error: "Codex is missing.".into(),
        };
        hear(&shell, vec![failed], cx);
        assert_eq!(held_messages(&shell, cx), 0);
    }

    #[gpui::test]
    fn a_message_written_while_a_compact_starts_is_sent_after_a_prior_stopped_turn_when_compact_is_cancelled(
        cx: &mut TestAppContext,
    ) {
        let (shell, engine, cx) = chat(ContextLevel::Used(FULL), cx);
        hear(
            &shell,
            vec![
                ThreadEventBody::TurnStarted {
                    turn_id: TurnId::new("prior".into()),
                    origin: TurnOrigin::Messages,
                },
                ThreadEventBody::TurnCompleted {
                    turn_id: TurnId::new("prior".into()),
                    outcome: TurnOutcome::Interrupted,
                    changes: TurnChanges::default(),
                    context: None,
                    thought_ms: 0,
                },
            ],
            cx,
        );
        write_while_compacting_starts(&shell, &engine, cx);
        assert_eq!(held_messages(&shell, cx), 1);
        let compact_id = MessageId::new("m-compact".into());
        hear(
            &shell,
            vec![
                ThreadEventBody::MessageQueued {
                    message_id: compact_id.clone(),
                    input: vec![MessageInput::Text {
                        text: RequiredText::new("/compact").expect("not blank"),
                    }],
                    origin: MessageOrigin::Compact,
                },
                ThreadEventBody::MessageStatusChanged {
                    message_id: compact_id,
                    status: kratos_protocol::MessageStatus::Cancelled,
                },
            ],
            cx,
        );
        assert_eq!(
            held_messages(&shell, cx),
            0,
            "held message was never drained after queued compact was cancelled following a stopped turn"
        );
    }
}
