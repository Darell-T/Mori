use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use gpui::{Entity, KeyUpEvent, Keystroke, Modifiers, TestAppContext, VisualTestContext};

use super::{
    Shell,
    connecting::{MESSAGE_HINT, ModelPick},
    long_thread::{open_threads, settle},
};
use crate::{
    agent_check::{Readiness, Step},
    connect::{SetUp, made_up},
    effort::Effort,
    provider::{Model, Provider},
    threads::Place,
};

type Answers = Arc<Mutex<Vec<(Provider, Readiness)>>>;

fn offer<'a>(
    cx: &'a mut TestAppContext,
    answers: &[(Provider, Readiness)],
) -> (Entity<Shell>, Answers, &'a mut VisualTestContext) {
    let (shell, cx) = open_threads(cx, [2]);
    let answers: Answers = Arc::new(Mutex::new(answers.to_vec()));
    let asked = answers.clone();
    shell.update_in(cx, |shell, window, cx| {
        shell.navigate_to(Place::Home, window, cx);
        let connections = asked
            .lock()
            .unwrap()
            .iter()
            .map(|(provider, _)| made_up(*provider))
            .collect();
        shell.connect.update(cx, |connect, cx| {
            connect.offer_fakes(
                connections,
                move |connection| {
                    let answers = asked.lock().unwrap();
                    let (_, readiness) = answers
                        .iter()
                        .find(|(provider, _)| *provider == connection.provider)
                        .unwrap();
                    *readiness
                },
                cx,
            );
        });
    });
    settle(cx);
    (shell, answers, cx)
}

fn answer(answers: &Answers, provider: Provider, readiness: Readiness) {
    for (asked, answer) in answers.lock().unwrap().iter_mut() {
        if *asked == provider {
            *answer = readiness;
        }
    }
}

fn cards(cx: &mut VisualTestContext) -> usize {
    (0..4)
        .filter(|index| {
            let name = format!("connect-card-{index}");
            cx.debug_bounds(name.leak()).is_some()
        })
        .count()
}

fn hint(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    shell.update(cx, |shell, cx| shell.message_hint(cx).to_string())
}

fn picked(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Provider {
    shell.read_with(cx, |shell, _| shell.defaults.model.subscription)
}

fn pick_yourself(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| {
        shell.model_pick = ModelPick::Yours;
        shell.defaults.set_model(Provider::Claude.default_model());
        cx.notify();
    });
}

fn click(name: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name}"));
    cx.simulate_click(at.center(), Modifiers::default());
    settle(cx);
}

fn press(key: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(key);
    let keystroke = Keystroke::parse(key).unwrap();
    cx.simulate_event(KeyUpEvent { keystroke });
    settle(cx);
}

fn terminal_hint(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<&'static str> {
    shell.read_with(cx, |shell, cx| shell.panes.terminal.read(cx).set_up_hint())
}

fn wait_for_hint(shell: &Entity<Shell>, wanted: Option<&str>, cx: &mut VisualTestContext) {
    let started = Instant::now();
    while terminal_hint(shell, cx) != wanted {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "waited for {wanted:?}, it says {:?}",
            terminal_hint(shell, cx)
        );
        std::thread::sleep(Duration::from_millis(50));
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(50));
    }
}

#[gpui::test]
fn with_no_agent_that_works_every_agent_has_a_card(cx: &mut TestAppContext) {
    for readiness in [Readiness::NotInstalled, Readiness::SignedOut] {
        let (shell, _, cx) = offer(
            cx,
            &[(Provider::Claude, readiness), (Provider::OpenAi, readiness)],
        );
        assert_eq!(cards(cx), 2);
        assert_eq!(hint(&shell, cx), "Connect an agent to start");
    }
}

#[gpui::test]
fn only_the_agent_you_picked_has_a_card_when_another_works(cx: &mut TestAppContext) {
    for (readiness, words) in [
        (Readiness::SignedOut, "Sign in to Claude to start"),
        (Readiness::NotInstalled, "Install Claude to start"),
    ] {
        let (shell, _, cx) = offer(
            cx,
            &[
                (Provider::Claude, readiness),
                (Provider::OpenAi, Readiness::Connected),
            ],
        );
        pick_yourself(&shell, cx);
        settle(cx);
        assert_eq!(cards(cx), 1);
        assert_eq!(hint(&shell, cx), words);
    }
}

#[gpui::test]
fn a_new_thread_starts_with_an_agent_that_works(cx: &mut TestAppContext) {
    let (shell, _, cx) = offer(
        cx,
        &[
            (Provider::Claude, Readiness::SignedOut),
            (Provider::OpenAi, Readiness::Connected),
        ],
    );
    assert_eq!(picked(&shell, cx), Provider::OpenAi);
    assert_eq!(cards(cx), 0);
    assert_eq!(hint(&shell, cx), MESSAGE_HINT);
}

#[gpui::test]
fn nothing_shows_when_all_work_or_a_check_failed(cx: &mut TestAppContext) {
    for readiness in [Readiness::Connected, Readiness::Unclear] {
        let (shell, _, cx) = offer(
            cx,
            &[(Provider::Claude, readiness), (Provider::OpenAi, readiness)],
        );
        assert_eq!(cards(cx), 0);
        assert_eq!(hint(&shell, cx), MESSAGE_HINT);
        assert_eq!(picked(&shell, cx), Provider::Claude);
    }
}

#[gpui::test]
fn another_provider_shows_in_the_cards_the_list_and_settings(cx: &mut TestAppContext) {
    let (shell, _, cx) = offer(
        cx,
        &[
            (Provider::Claude, Readiness::SignedOut),
            (Provider::OpenAi, Readiness::SignedOut),
            (Provider::GrokBuild, Readiness::NotInstalled),
        ],
    );
    assert_eq!(cards(cx), 3);
    click("connect-cards", cx);
    assert!(cx.debug_bounds("connect-Grok Build").is_some());
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("connect-Grok Build").is_none());
    assert!(shell.update_in(cx, |shell, window, cx| {
        shell.is_on_connect_cards(window, cx)
    }));

    shell.update_in(cx, |shell, window, cx| {
        shell.navigate_to(Place::Settings, window, cx);
    });
    settle(cx);
    assert!(cx.debug_bounds("agent-Grok Build").is_some());
    assert!(cx.debug_bounds("set-up-Grok Build").is_some());
}

#[gpui::test]
fn the_keyboard_opens_the_list_and_picks_an_agent(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (shell, _, cx) = offer(
        cx,
        &[
            (Provider::Claude, Readiness::SignedOut),
            (Provider::OpenAi, Readiness::SignedOut),
        ],
    );
    let reached = (0..60).any(|_| {
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        shell.update_in(cx, |shell, window, cx| {
            shell.is_on_connect_cards(window, cx)
        })
    });
    assert!(reached, "Tab gets to the cards");
    press("enter", cx);
    assert!(cx.debug_bounds("connect-ChatGPT").is_some());
    cx.simulate_keystrokes("down down");
    press("enter", cx);
    assert!(cx.debug_bounds("connect-ChatGPT").is_none());
    assert_eq!(picked(&shell, cx), Provider::OpenAi);
    wait_for_hint(&shell, Some("Press Enter to sign in"), cx);
}

#[gpui::test]
fn installing_leads_to_signing_in_and_then_to_your_draft(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (shell, answers, cx) = offer(
        cx,
        &[
            (Provider::Claude, Readiness::NotInstalled),
            (Provider::OpenAi, Readiness::Connected),
        ],
    );
    pick_yourself(&shell, cx);
    cx.simulate_input("my draft");
    settle(cx);
    click("connect-cards", cx);
    wait_for_hint(&shell, Some("Press Enter to install"), cx);

    answer(&answers, Provider::Claude, Readiness::SignedOut);
    cx.simulate_keystrokes("enter");
    wait_for_hint(&shell, Some("Press Enter to sign in"), cx);
    assert_eq!(cards(cx), 1);

    answer(&answers, Provider::Claude, Readiness::Connected);
    cx.simulate_keystrokes("enter");
    wait_for_hint(&shell, None, cx);
    settle(cx);
    assert_eq!(cards(cx), 0);
    assert_eq!(picked(&shell, cx), Provider::Claude);
    let draft = shell.read_with(cx, |shell, cx| shell.new_thread.message.read(cx).value());
    assert_eq!(draft.as_ref(), "my draft");
}

#[gpui::test]
fn coming_back_to_the_window_looks_again(cx: &mut TestAppContext) {
    let (shell, answers, cx) = offer(
        cx,
        &[
            (Provider::Claude, Readiness::SignedOut),
            (Provider::OpenAi, Readiness::SignedOut),
        ],
    );
    answer(&answers, Provider::OpenAi, Readiness::Connected);
    settle(cx);
    assert_eq!(cards(cx), 2, "it does not keep checking");
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    assert_eq!(cards(cx), 0);
    assert_eq!(picked(&shell, cx), Provider::OpenAi);
}

#[gpui::test]
fn a_shell_that_cannot_run_the_line_is_swapped_for_one_that_can(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (shell, _, cx) = offer(cx, &[(Provider::Claude, Readiness::NotInstalled)]);
    let terminal = shell.read_with(cx, |shell, _| shell.panes.terminal.clone());
    let shells = terminal.read_with(cx, |terminal, _| terminal.shell_names());
    for index in 0..shells.len() {
        for step in [Step::SignIn, Step::Install] {
            terminal.update_in(cx, |terminal, window, cx| {
                terminal.set_default(index);
                let connection = made_up(Provider::Claude);
                terminal.begin(SetUp { connection, step }, window, cx);
            });
            let words = match step {
                Step::SignIn => "Press Enter to sign in",
                Step::Install => "Press Enter to install",
            };
            wait_for_hint(&shell, Some(words), cx);
        }
    }
}

#[gpui::test]
fn a_new_model_list_reaches_every_place_that_keeps_a_model(cx: &mut TestAppContext) {
    let (shell, _, cx) = offer(cx, &[(Provider::Claude, Readiness::Connected)]);
    let listed = Provider::Claude.default_model();
    let stored = Model {
        efforts: &[Effort::High],
        ..listed
    };
    shell.update(cx, |shell, cx| {
        shell.defaults.set_model(stored);
        shell.threads[0].defaults.set_model(stored);
        shell.picker.update(cx, |picker, _| {
            picker.favorites = vec![stored];
            picker.recent = vec![stored];
        });
        shell.use_listed_models(cx);
        let picker = shell.picker.read(cx);
        for model in [
            shell.defaults.model,
            shell.threads[0].defaults.model,
            picker.favorites[0],
            picker.recent[0],
        ] {
            assert_eq!(model.efforts, listed.efforts);
        }
        assert_eq!(shell.threads[0].defaults.effort(), Effort::High);
    });
}
