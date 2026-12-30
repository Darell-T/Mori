use std::time::SystemTime;

use chrono::{DateTime, Local};
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Window,
};

use super::{Shell, handing_off, live_link::Runner};
use crate::{
    alert::{AlertWords, alert_row},
    assets::Icon,
    provider::Provider,
    theme,
    threads::{GoesOn, Thread, ThreadId, ThreadKind},
    trouble::Trouble,
    ui,
    usage::{self, Limit, Outage, resume_time},
    usage_alerts::{nearly_out, nearly_out_title},
};

enum SendAgain {
    Now,
    OnceItCanRun,
}

enum Alert {
    OnlyWorksInAChat {
        command: &'static str,
    },
    NotSent {
        thread: ThreadId,
        entry: usize,
        trouble: Trouble,
        again: SendAgain,
    },
    UsedUp {
        provider: Provider,
        reason: String,
    },
    NearlyOut {
        provider: Provider,
        limit: Limit,
    },
}

impl Shell {
    pub(super) fn alert_in(&self, thread: &Thread, cx: &Context<Self>) -> Option<AnyElement> {
        if thread.is_asking() {
            return None;
        }
        let not_sent = self.not_sent(thread);
        if not_sent.is_none()
            && let Some(alert) = self.missing_review_file(thread, cx)
        {
            return Some(alert);
        }
        not_sent
            .or_else(|| {
                let provider = thread.defaults.model.subscription;
                (thread.kind == ThreadKind::OnItsOwn)
                    .then(|| {
                        chat_used_up(thread)
                            .or_else(|| {
                                (!thread.is_busy())
                                    .then(|| plan_used_up(provider, cx))
                                    .flatten()
                            })
                            .or_else(|| self.nearly_out(provider, cx))
                    })
                    .flatten()
            })
            .map(|alert| show(alert, cx))
    }

    pub(super) fn alert_on_new_thread(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let provider = self.defaults.model.subscription;
        let kept = self.new_thread.kept_command(cx);
        kept.map(|command| Alert::OnlyWorksInAChat { command })
            .or_else(|| plan_used_up(provider, cx))
            .or_else(|| self.nearly_out(provider, cx))
            .map(|alert| show(alert, cx))
    }

    fn not_sent(&self, thread: &Thread) -> Option<Alert> {
        let (entry, trouble) = thread.unsent()?;
        Some(Alert::NotSent {
            thread: thread.id,
            entry,
            trouble: trouble.clone(),
            again: match self.runner(thread) {
                Runner::Engine => SendAgain::Now,
                Runner::Missing(_) => SendAgain::OnceItCanRun,
            },
        })
    }

    fn nearly_out(&self, provider: Provider, cx: &Context<Self>) -> Option<Alert> {
        let subscription = usage::subscription(provider, cx)?;
        let limit = nearly_out(&subscription, &self.closed_alerts, SystemTime::now())?;
        Some(Alert::NearlyOut {
            provider,
            limit: limit.clone(),
        })
    }

    fn choose_a_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.update(cx, |picker, cx| picker.open(window, cx));
    }
}

fn chat_used_up(thread: &Thread) -> Option<Alert> {
    if thread.awaiting_takeover().is_some() {
        return None;
    }
    let (outage, goes_on) = handing_off::outage(thread)?;
    let now = Local::now();
    let resets_at = outage.resets_at.map(DateTime::<Local>::from);
    let reason = match (goes_on, resets_at) {
        (GoesOn::ByItself, Some(at)) => format!("Chat resumes {}.", resume_time(&at, &now)),
        (GoesOn::ByItself, None) => "Chat resumes when it resets.".to_owned(),
        (GoesOn::WhenYouAsk(_) | GoesOn::WhenYouSend, _) => outage.resets(&now),
    };
    Some(Alert::UsedUp {
        provider: thread.in_charge().model.subscription,
        reason,
    })
}

fn plan_used_up(provider: Provider, cx: &Context<Shell>) -> Option<Alert> {
    let outage = usage::subscription(provider, cx)?.outage(SystemTime::now())?;
    Some(Alert::UsedUp {
        provider,
        reason: outage.resets(&Local::now()),
    })
}

fn show(alert: Alert, cx: &Context<Shell>) -> AnyElement {
    match alert {
        Alert::OnlyWorksInAChat { command } => {
            let reason = SharedString::from("Send a message first.");
            let words = AlertWords {
                title: format!("/{command} works once the chat has started").into(),
                reason: reason.clone(),
                in_full: reason,
            };
            alert_row(Icon::ALERT.render(14., theme::text_muted()), words, None)
        }
        Alert::NotSent {
            thread,
            entry,
            trouble,
            again,
        } => {
            let button = match again {
                SendAgain::Now => Some(
                    ui::primary_button("send-again", "Send again")
                        .debug_selector(|| "send-again".to_owned())
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.retry_turn(thread, entry, cx);
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
                SendAgain::OnceItCanRun => None,
            };
            let words = AlertWords {
                title: trouble.title.into(),
                reason: trouble.line().unwrap_or_default(),
                in_full: trouble.in_full(),
            };
            alert_row(Icon::ALERT.render(14., theme::coral()), words, button)
        }
        Alert::UsedUp { provider, reason } => {
            let title = format!("{} limit reached", provider.name());
            about_usage(provider, title, reason, [choose_button(cx)])
        }
        Alert::NearlyOut { provider, limit } => {
            let title = nearly_out_title(provider, &limit);
            let reason = Outage {
                resets_at: limit.resets_at,
            }
            .resets(&Local::now());
            let close = ui::icon_button("close-alert", 26., 7.)
                .debug_selector(|| "close-alert".to_owned())
                .tooltip(ui::hint("Hide until this limit resets"))
                .on_click(cx.listener(move |shell, _, _, cx| {
                    shell.closed_alerts.close(provider, &limit);
                    shell.save_immediately(cx);
                    cx.notify();
                }))
                .child(Icon::X.render(11., theme::text_muted()))
                .into_any_element();
            about_usage(provider, title, reason, [choose_button(cx), close])
        }
    }
}

fn about_usage<const BUTTONS: usize>(
    provider: Provider,
    title: String,
    reason: String,
    buttons: [AnyElement; BUTTONS],
) -> AnyElement {
    let reason = SharedString::from(reason);
    let words = AlertWords {
        title: title.into(),
        reason: reason.clone(),
        in_full: reason,
    };
    alert_row(provider.logo(14.), words, buttons)
}

fn choose_button(cx: &Context<Shell>) -> AnyElement {
    ui::quiet_button("choose-a-model", "Choose a model")
        .debug_selector(|| "choose-a-model".to_owned())
        .on_click(cx.listener(|shell, _, window, cx| shell.choose_a_model(window, cx)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use kratos_protocol::{
        Continuation, ContinuationState, PauseReason, ThreadEventBody, TurnId, UsageReport,
    };

    use super::*;
    use crate::{
        engine::fake::FakeEngine,
        live::sample_event,
        shell::long_thread::{open_threads, settle},
        threads::{LastSent, Place},
    };

    const MESSAGES: &str = "/api/threads/t/messages";

    fn chat(cx: &mut TestAppContext) -> (Entity<Shell>, FakeEngine, &mut VisualTestContext) {
        cx.executor().allow_parking();
        let engine = FakeEngine::start();
        let (shell, cx) = open_threads(cx, [2]);
        shell.update(cx, |shell, cx| {
            shell.engine.connect(engine.engine());
            let thread = shell.thread_mut(0).expect("the chat");
            thread.backend.last_sent = LastSent::With(thread.defaults);
            cx.notify();
        });
        call_it(&shell, "t", cx);
        (shell, engine, cx)
    }

    fn call_it(shell: &Entity<Shell>, name: &str, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, _| {
            let thread = shell.thread_mut(0).expect("the chat");
            thread.set_remote(kratos_protocol::ThreadId::new(name.to_owned()));
        });
        settle(cx);
    }

    fn send(shell: &Entity<Shell>, text: &'static str, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, cx| {
            shell.send_to_thread(0, text.into(), Vec::new(), cx);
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

    fn is_drawn(name: &'static str, cx: &mut VisualTestContext) -> bool {
        cx.debug_bounds(name).is_some()
    }

    fn report(used: i32, state: &str) -> UsageReport {
        serde_json::from_value(serde_json::json!({ "accounts": [
            { "provider": "claude", "account": null, "plan": "max", "allowance": { "state": state },
              "buckets": [{ "limitId": "unified", "name": null, "reached": null, "secondary": null,
                "primary": { "usedPercent": used, "windowMinutes": 300, "resetsAt": null } }],
              "readAt": "2026-12-12T20:50:11.831Z" }
        ]}))
        .expect("a usage report")
    }

    fn use_up(shell: &Entity<Shell>, used: i32, state: &str, cx: &mut VisualTestContext) {
        let report = report(used, state);
        shell.update(cx, |shell, cx| {
            shell.show_usage(usage::subscriptions(&report), cx);
        });
        settle(cx);
    }

    #[gpui::test]
    fn a_message_that_was_not_sent_waits_above_the_message_box(cx: &mut TestAppContext) {
        let (shell, engine, cx) = chat(cx);
        call_it(&shell, "gone", cx);
        send(&shell, "Now add a test.", cx);
        let alert = cx.debug_bounds("alert").expect("the alert");
        let field = cx.debug_bounds("message-text").expect("the message box");
        assert!(alert.bottom() <= field.top());
        assert!(!is_drawn("trouble", cx), "it is said once");

        call_it(&shell, "t", cx);
        click("send-again", cx);

        let sent = engine.sent_to(MESSAGES);
        assert_eq!(sent.len(), 1);
        assert!(sent[0].contains("Now add a test."), "{}", sent[0]);
        assert!(!is_drawn("alert", cx));
        shell.read_with(cx, |shell, _| {
            let thread = shell.thread(0).expect("the chat");
            assert_eq!(thread.entries.len(), 4, "the message is there once");
        });
    }

    #[gpui::test]
    fn an_older_message_that_was_not_sent_says_so_in_the_chat(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = chat(cx);
        call_it(&shell, "gone", cx);
        send(&shell, "Now add a test.", cx);
        call_it(&shell, "t", cx);
        send(&shell, "And fix the docs.", cx);
        assert!(!is_drawn("alert", cx));
        assert!(is_drawn("trouble", cx));
    }

    #[gpui::test]
    fn send_again_is_offered_once_the_message_can_go(cx: &mut TestAppContext) {
        let engine = FakeEngine::start();
        cx.executor().allow_parking();
        let (shell, cx) = open_threads(cx, [2]);
        send(&shell, "Now add a test.", cx);
        assert!(is_drawn("alert", cx));
        assert!(!is_drawn("send-again", cx));
        shell.update(cx, |shell, cx| {
            shell.engine.connect(engine.engine());
            cx.notify();
        });
        settle(cx);
        assert!(is_drawn("send-again", cx));
    }

    #[gpui::test]
    fn a_used_up_plan_opens_the_model_menu_and_leaves_with_another_company(
        cx: &mut TestAppContext,
    ) {
        let (shell, _engine, cx) = chat(cx);
        use_up(&shell, 100, "blocked", cx);
        assert!(!is_drawn("close-alert", cx), "it still stops the work");
        click("choose-a-model", cx);
        assert!(is_drawn("models", cx));
        shell.update(cx, |shell, cx| {
            let other = Provider::OpenAi.default_model();
            shell.apply_model_choice(crate::picker::Choice::Model(other), cx);
            cx.notify();
        });
        settle(cx);
        assert!(!is_drawn("alert", cx));
    }

    #[gpui::test]
    fn a_nearly_used_up_plan_warns_once(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = chat(cx);
        use_up(&shell, 89, "allowed", cx);
        assert!(!is_drawn("alert", cx));
        use_up(&shell, 90, "allowed", cx);
        click("close-alert", cx);
        assert!(!is_drawn("alert", cx));
        use_up(&shell, 95, "allowed", cx);
        assert!(!is_drawn("alert", cx));
        use_up(&shell, 5, "allowed", cx);
        use_up(&shell, 93, "allowed", cx);
        assert!(is_drawn("alert", cx), "the limit has reset since");
    }

    #[gpui::test]
    fn a_new_thread_warns_about_its_plan_too(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = chat(cx);
        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(Place::Home, window, cx);
        });
        settle(cx);
        assert!(!is_drawn("alert", cx));
        use_up(&shell, 92, "allowed", cx);
        let alert = cx.debug_bounds("alert").expect("the alert");
        let field = cx.debug_bounds("message-text").expect("the message box");
        assert!(alert.bottom() <= field.top());
        click("choose-a-model", cx);
        assert!(is_drawn("models", cx));
    }

    #[gpui::test]
    fn a_message_that_was_not_sent_comes_before_a_plan_running_low(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = chat(cx);
        use_up(&shell, 92, "allowed", cx);
        assert!(is_drawn("choose-a-model", cx));
        call_it(&shell, "gone", cx);
        send(&shell, "Now add a test.", cx);
        assert!(is_drawn("send-again", cx));
        assert!(!is_drawn("choose-a-model", cx), "one alert at a time");
    }

    fn paused_chat(then: ContinuationState) -> Thread {
        let mut thread = Thread::new(0, "t".into(), Provider::Claude.default_model());
        thread.follow(sample_event(ThreadEventBody::ThreadPaused {
            reason: PauseReason::UsageLimit {
                turn_id: TurnId::new("turn".into()),
                resets_at: None,
            },
        }));
        let continuation: Continuation = serde_json::from_value(serde_json::json!({
            "id": "c", "turnId": "turn", "resetsAt": null,
            "waitsOn": { "provider": "claude", "account": null, "limitIds": [] },
            "state": "scheduled"
        }))
        .expect("a continuation");
        thread.follow(sample_event(ThreadEventBody::ContinuationChanged {
            continuation: Continuation {
                state: then,
                ..continuation
            },
        }));
        thread
    }

    #[test]
    fn a_chat_only_promises_to_resume_when_it_will() {
        let reason = |then| match chat_used_up(&paused_chat(then)) {
            Some(Alert::UsedUp { reason, .. }) => reason,
            _ => panic!("the plan is used up"),
        };
        assert_eq!(
            reason(ContinuationState::Scheduled),
            "Chat resumes when it resets."
        );
        let cancelled = ContinuationState::Cancelled {
            reason: "You stopped it".into(),
        };
        assert_eq!(reason(cancelled), "");
    }
}
