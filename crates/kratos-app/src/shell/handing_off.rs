use std::time::SystemTime;

use chrono::{DateTime, Local};
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use kratos_protocol::{ContinuationId, Timestamp};

use super::{Shell, live_link::why_not_sent};
use crate::{
    agent::Turn,
    alert::choice_card,
    engine,
    provider::Model,
    takeover::{NextAgent, next_agent_pill},
    theme,
    threads::{Allowance, Entry, GoesOn, LastSent, Thread, ThreadId, ThreadKind},
    ui,
    usage::{Outage, reset_time},
};

impl Shell {
    pub(super) fn takeover_pill(&self, thread: &Thread, cx: &Context<Self>) -> Option<AnyElement> {
        if thread.is_asking() || thread.kind != ThreadKind::OnItsOwn {
            return None;
        }
        let current = thread.awaiting_takeover()?;
        Some(match outage(thread) {
            Some(_) => continue_pill(thread, cx),
            None => next_message_pill(thread, current.model, cx),
        })
    }

    pub(super) fn continue_now(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        if self.engine.connected().is_none() {
            return;
        }
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        let Some(remote) = thread.remote().cloned() else {
            return;
        };
        let Some(order) = engine::order(thread) else {
            return;
        };
        thread.entries.push(Entry::Agent(Turn::live()));
        thread.backend.unechoed.turns += 1;
        let sent_before = thread.send_with_picked_model();
        thread.transcript.scroll_to_bottom();
        self.spawn_engine(
            cx,
            move |engine| engine.hand_off(&remote, &order, None),
            move |shell, moved, cx| {
                if let Err(error) = moved {
                    shell.keep_agent(id, sent_before);
                    if let Some(thread) = shell.thread_mut(id) {
                        thread.send_failed(why_not_sent(&error));
                    }
                    cx.notify();
                }
            },
        );
        cx.notify();
    }

    pub(super) fn helper_out_of_usage(
        &self,
        thread: &Thread,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let helper = self.helper_id_of(thread.id)?;
        let (outage, goes_on) = outage(thread)?;
        let now = Local::now();
        let provider = thread.in_charge().model.subscription;
        let stop = ui::text_button("helper-usage-stop", "Stop")
            .debug_selector(|| "helper-usage-stop".to_owned())
            .tab_index(0)
            .on_click(cx.listener(move |shell, _, _, cx| shell.stop_helper(&helper, cx)));
        let pick = div()
            .debug_selector(|| "helper-usage-pick".to_owned())
            .rounded(px(8.))
            .bg(theme::on_glass())
            .text_size(px(12.5))
            .text_color(theme::text())
            .child(self.helper_handoff.clone());
        let title = format!("{} hit its usage limit", provider.name());
        let choices = [
            Some(pick.into_any_element()),
            wait_for_reset(&outage, goes_on, &now, cx),
            Some(stop.into_any_element()),
        ];
        Some(choice_card(
            provider.logo(14.),
            (title.into(), outage.resets(&now).into()),
            choices.into_iter().flatten(),
        ))
    }

    fn continue_at_reset(&mut self, id: ContinuationId, cx: &mut Context<Self>) {
        self.spawn_engine(
            cx,
            move |engine| engine.continue_at_reset(&id),
            |_, scheduled, _| {
                if let Err(error) = scheduled {
                    eprintln!("kratos: the wait was not scheduled: {error}");
                }
            },
        );
    }

    pub(super) fn keep_agent(&mut self, id: ThreadId, sent_before: LastSent) {
        if let Some(thread) = self.thread_mut(id) {
            thread.backend.last_sent = sent_before;
        }
    }
}

pub(super) fn outage(thread: &Thread) -> Option<(Outage, GoesOn)> {
    let Allowance::UsedUp { resets_at, goes_on } = &thread.backend.allowance else {
        return None;
    };
    if thread.is_busy() {
        return None;
    }
    let resets_at = resets_at.as_ref().map(Timestamp::instant);
    Some((Outage::now(resets_at, SystemTime::now())?, goes_on.clone()))
}

fn wait_for_reset(
    outage: &Outage,
    goes_on: GoesOn,
    now: &DateTime<Local>,
    cx: &Context<Shell>,
) -> Option<AnyElement> {
    match goes_on {
        GoesOn::ByItself => {
            let words = outage.resets_at.map_or_else(
                || "Waiting until it resets".to_owned(),
                |at| format!("Waiting until {}", reset_time(&at.into(), now)),
            );
            let waits = div()
                .debug_selector(|| "helper-usage-wait".to_owned())
                .px(px(6.))
                .text_size(px(12.5))
                .text_color(theme::text_muted())
                .child(words);
            Some(waits.into_any_element())
        }
        GoesOn::WhenYouAsk(id) => Some(
            ui::quiet_button("helper-usage-wait", "Wait until reset")
                .debug_selector(|| "helper-usage-wait".to_owned())
                .tab_index(0)
                .on_click(
                    cx.listener(move |shell, _, _, cx| shell.continue_at_reset(id.clone(), cx)),
                )
                .into_any_element(),
        ),
        GoesOn::WhenYouSend => None,
    }
}

fn continue_pill(thread: &Thread, cx: &Context<Shell>) -> AnyElement {
    let id = thread.id;
    let go_on = Shell::action(cx, move |shell, _, cx| shell.continue_now(id, cx));
    next_agent_pill(
        NextAgent {
            model: thread.defaults.model,
            when: "takes over when you send".into(),
            button: "Continue now".into(),
        },
        move |window, cx| go_on(window, cx),
    )
}

fn next_message_pill(thread: &Thread, current: Model, cx: &Context<Shell>) -> AnyElement {
    let when = if thread.reply_mode.queued().is_empty() {
        "takes over when you send".to_owned()
    } else {
        format!("takes over when {} finishes", current.label())
    };
    let id = thread.id;
    let stay = Shell::action(cx, move |shell, _, _| {
        if let Some(thread) = shell.thread_mut(id) {
            thread.stay_with_current_agent();
        }
    });
    next_agent_pill(
        NextAgent {
            model: thread.defaults.model,
            when: when.into(),
            button: format!("Stay with {}", current.label()).into(),
        },
        move |window, cx| stay(window, cx),
    )
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use kratos_protocol::{
        MessageId, MessageInput, MessageOrigin, PauseReason, Provider as EngineProvider,
        RequiredText, ThreadEventBody, TurnId,
    };

    use super::*;
    use crate::{
        engine::fake::FakeEngine,
        live::{Part, sample_event},
        provider::Provider,
        shell::long_thread::{open_threads, settle},
    };

    const HANDOFF: &str = "/api/threads/t/handoff";

    fn opus() -> Model {
        Provider::Claude.default_model()
    }

    fn luna() -> Model {
        Provider::OpenAi.default_model()
    }

    fn claude_chat(cx: &mut TestAppContext) -> (Entity<Shell>, FakeEngine, &mut VisualTestContext) {
        cx.executor().allow_parking();
        let engine = FakeEngine::start();
        let (shell, cx) = open_threads(cx, [2]);
        shell.update(cx, |shell, cx| {
            shell.engine.connect(engine.engine());
            let thread = shell.thread_mut(0).expect("the chat");
            thread.set_remote(kratos_protocol::ThreadId::new("t".into()));
            thread.backend.last_sent = LastSent::With(thread.defaults);
            cx.notify();
        });
        settle(cx);
        (shell, engine, cx)
    }

    fn pick(shell: &Entity<Shell>, model: Model, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, cx| {
            shell.apply_model_choice(crate::picker::Choice::Model(model), cx);
            cx.notify();
        });
        settle(cx);
    }

    fn send(shell: &Entity<Shell>, text: &str, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, cx| {
            shell.send_to_thread(0, text.to_owned().into(), Vec::new(), cx);
            cx.notify();
        });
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

    fn click(name: &'static str, cx: &mut VisualTestContext) {
        let place = cx
            .debug_bounds(name)
            .unwrap_or_else(|| panic!("{name} is drawn"));
        cx.simulate_click(place.center(), Modifiers::none());
        settle(cx);
    }

    fn agent(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> &'static str {
        shell.read_with(cx, |shell, _| {
            shell
                .thread(0)
                .expect("the chat")
                .in_charge()
                .model
                .subscription
                .name()
        })
    }

    fn has_alert(cx: &mut VisualTestContext) -> bool {
        cx.debug_bounds("alert").is_some()
    }

    fn has_pill(cx: &mut VisualTestContext) -> bool {
        cx.debug_bounds("takeover-pill").is_some()
    }

    fn used_up() -> ThreadEventBody {
        ThreadEventBody::ThreadPaused {
            reason: PauseReason::UsageLimit {
                turn_id: TurnId::new("turn".into()),
                resets_at: None,
            },
        }
    }

    #[gpui::test]
    fn picking_another_company_changes_nothing_until_you_send(cx: &mut TestAppContext) {
        let (shell, engine, cx) = claude_chat(cx);
        assert!(!has_pill(cx));
        pick(&shell, Provider::Claude.models()[1], cx);
        assert!(!has_pill(cx), "another Claude model is no takeover");
        pick(&shell, luna(), cx);
        assert!(has_pill(cx));
        assert_eq!(agent(&shell, cx), "Claude");
        assert!(engine.sent_to(HANDOFF).is_empty());

        click("takeover-button", cx);

        assert!(!has_pill(cx));
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.thread(0).expect("the chat").defaults.model, opus());
        });
    }

    #[gpui::test]
    fn sending_moves_the_chat_and_takes_your_message_along(cx: &mut TestAppContext) {
        let (shell, engine, cx) = claude_chat(cx);
        pick(&shell, luna(), cx);

        send(&shell, "Look for a missed case.", cx);

        let moved = engine.sent_to(HANDOFF);
        assert_eq!(moved.len(), 1);
        let moved: serde_json::Value = serde_json::from_str(&moved[0]).expect("a request");
        assert_eq!(moved["provider"], "codex");
        assert_eq!(moved["model"], "gpt-6-luna");
        assert_eq!(moved["input"][0]["text"], "Look for a missed case.");
        assert!(engine.sent_to("/api/threads/t/messages").is_empty());
        assert!(!has_pill(cx));
        assert_eq!(agent(&shell, cx), "ChatGPT");
    }

    #[gpui::test]
    fn a_message_sent_while_the_agent_works_waits_for_it(cx: &mut TestAppContext) {
        let (shell, engine, cx) = claude_chat(cx);
        shell.update(cx, |shell, _| {
            let thread = shell.thread_mut(0).expect("the chat");
            thread.entries.push(Entry::Agent(Turn::live()));
        });
        pick(&shell, luna(), cx);
        send(&shell, "Then check it.", cx);
        assert!(engine.sent_to(HANDOFF).is_empty(), "Claude still works");
        assert!(has_pill(cx));
        assert_eq!(agent(&shell, cx), "Claude");

        hear(
            &shell,
            vec![ThreadEventBody::TurnCompleted {
                turn_id: TurnId::new("turn".into()),
                outcome: kratos_protocol::TurnOutcome::Completed,
                changes: kratos_protocol::TurnChanges::default(),
                context: None,
                thought_ms: 0,
            }],
            cx,
        );

        assert_eq!(engine.sent_to(HANDOFF).len(), 1);
        assert_eq!(agent(&shell, cx), "ChatGPT");
    }

    #[gpui::test]
    fn a_move_the_engine_refuses_leaves_the_old_agent_in_charge(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = claude_chat(cx);
        shell.update(cx, |shell, _| {
            let thread = shell.thread_mut(0).expect("the chat");
            thread.set_remote(kratos_protocol::ThreadId::new("gone".into()));
        });
        pick(&shell, luna(), cx);
        send(&shell, "Look for a missed case.", cx);
        assert_eq!(agent(&shell, cx), "Claude");
        assert!(has_pill(cx), "the next message tries again");
        shell.read_with(cx, |shell, _| {
            assert!(!shell.thread(0).expect("the chat").is_busy());
        });
    }

    #[gpui::test]
    fn the_takeover_line_sits_above_your_message_without_the_summary(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = claude_chat(cx);
        pick(&shell, luna(), cx);
        send(&shell, "Look for a missed case.", cx);
        let packet = "The user's task, word for word:\nFix it.\n\nRead the full history with the \
                      read_thread tool.";
        let text = |text: &str| MessageInput::Text {
            text: RequiredText::new(text).expect("not blank"),
        };
        hear(
            &shell,
            vec![
                ThreadEventBody::HandedOff {
                    from: EngineProvider::Claude,
                    to: EngineProvider::Codex,
                    from_model: RequiredText::new("opus"),
                    to_model: RequiredText::new("gpt-6-luna"),
                },
                ThreadEventBody::MessageQueued {
                    message_id: MessageId::new("m".into()),
                    input: vec![text(packet), text("Look for a missed case.")],
                    origin: MessageOrigin::Handoff {
                        from: EngineProvider::Claude,
                    },
                },
            ],
            cx,
        );
        shell.read_with(cx, |shell, _| {
            let entries = &shell.thread(0).expect("the chat").entries;
            assert_eq!(entries.len(), 5);
            let Entry::TookOver(takeover) = &entries[2] else {
                panic!("the line sits above your message");
            };
            assert_eq!(
                takeover.headline().as_ref(),
                "GPT-6-Luna took over from Opus 5.6"
            );
            let Entry::You { text, .. } = &entries[3] else {
                panic!("your message comes next");
            };
            assert_eq!(text.as_ref(), "Look for a missed case.");
        });
        assert!(cx.debug_bounds("takeover").is_some());
    }

    #[gpui::test]
    fn out_of_usage_waits_for_you_to_pick_a_model_before_anything_switches(
        cx: &mut TestAppContext,
    ) {
        let (shell, engine, cx) = claude_chat(cx);
        hear(&shell, vec![used_up()], cx);
        assert!(has_alert(cx));
        assert!(!has_pill(cx), "nothing to switch to yet");
        assert!(engine.sent_to(HANDOFF).is_empty());

        pick(&shell, luna(), cx);
        assert_eq!(agent(&shell, cx), "Claude");
        assert!(!has_alert(cx), "you have chosen");
        click("takeover-button", cx);

        let moved = engine.sent_to(HANDOFF);
        assert_eq!(moved.len(), 1);
        assert!(moved[0].contains("gpt-6-luna"), "{}", moved[0]);
        assert!(!moved[0].contains("input"), "{}", moved[0]);
        assert!(!has_pill(cx));
        assert_eq!(agent(&shell, cx), "ChatGPT");
    }

    #[gpui::test]
    fn another_model_of_the_same_company_is_not_called_out_of_usage(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = claude_chat(cx);
        hear(&shell, vec![used_up()], cx);
        pick(&shell, Provider::Claude.models()[1], cx);
        assert!(has_alert(cx));
        shell.read_with(cx, |shell, _| {
            let thread = shell.thread(0).expect("the chat");
            let LastSent::With(sent) = thread.backend.last_sent else {
                panic!("the chat has run");
            };
            assert_eq!(sent.model, opus());
        });
    }

    #[gpui::test]
    fn only_a_reply_to_your_message_can_be_asked_for_again(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = claude_chat(cx);
        assert!(cx.debug_bounds("action-1-1").is_some(), "retry");
        hear(&shell, vec![used_up()], cx);
        pick(&shell, luna(), cx);
        click("takeover-button", cx);
        shell.update(cx, |shell, cx| {
            let turn = shell.thread_mut(0).and_then(Thread::last_turn);
            let turn = turn.expect("the new turn");
            turn.live.parts.push(Part::Reply {
                id: "reply".into(),
                text: "Half of an ans".into(),
            });
            turn.stop();
            cx.notify();
        });
        settle(cx);
        assert!(cx.debug_bounds("action-2-0").is_some(), "copy");
        assert!(cx.debug_bounds("action-2-1").is_none(), "no retry");
    }

    #[gpui::test]
    fn a_switch_that_fails_can_be_tried_again(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = claude_chat(cx);
        shell.update(cx, |shell, _| {
            let thread = shell.thread_mut(0).expect("the chat");
            thread.set_remote(kratos_protocol::ThreadId::new("gone".into()));
        });
        hear(&shell, vec![used_up()], cx);
        pick(&shell, luna(), cx);
        click("takeover-button", cx);
        assert_eq!(agent(&shell, cx), "Claude");
        assert!(has_pill(cx));
        shell.read_with(cx, |shell, _| {
            let thread = shell.thread(0).expect("the chat");
            assert_eq!(thread.defaults.model, luna(), "your pick is kept");
        });
    }

    #[gpui::test]
    fn the_offer_goes_away_once_the_agent_can_go_on(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = claude_chat(cx);
        hear(&shell, vec![used_up()], cx);
        assert!(has_alert(cx));
        hear(&shell, vec![ThreadEventBody::ThreadResumed], cx);
        assert!(!has_alert(cx));
    }
}
