use gpui::{Bounds, Entity, Pixels, TestAppContext, VisualTestContext, point, px, size};
use gpui_base::input::TextareaState;

use super::{
    Shell,
    long_thread::{open_threads, settle},
    own_helpers::click,
};
use crate::{
    access::Access,
    agent::Turn,
    dictation::{Backend, Event},
    git::RepoState,
    side_panel::PanelTab,
    terminal_panel::TerminalEvent,
    threads::{Entry, Place, ProjectPlace},
};

const LONG: &str = "Write a very short plan to add a docstring to the module and ask questions first, \
then fix the converter so that Kelvin works as well as Celsius does, add a test for each one of them, \
and finally verify the rounding behavior at the boundary values to make sure nothing is off by one";

fn text_height(cx: &mut VisualTestContext) -> Pixels {
    cx.debug_bounds("message-text")
        .expect("the message box is drawn")
        .size
        .height
}

fn add(text: &str, input: &Entity<TextareaState>, cx: &mut VisualTestContext) {
    input.update_in(cx, |state, window, cx| {
        state.insert(text.to_owned(), window, cx);
    });
    settle(cx);
}

fn change(shell: &Entity<Shell>, cx: &mut VisualTestContext, act: impl FnOnce(&mut Shell)) {
    shell.update(cx, |shell, cx| {
        act(shell);
        cx.notify();
    });
    settle(cx);
    settle(cx);
}

#[gpui::test]
fn the_new_thread_box_grows_with_a_long_message(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2]);
    cx.simulate_resize(size(px(1360.), px(1000.)));
    shell.update_in(cx, |shell, window, cx| {
        shell.navigate_to(Place::Home, window, cx);
    });
    settle(cx);
    let message = shell.read_with(cx, |shell, _| shell.new_thread.message.clone());
    let one_line = text_height(cx);

    add(LONG, &message, cx);
    let beside_nothing = text_height(cx);
    assert!(beside_nothing > one_line);

    change(&shell, cx, |shell| shell.show_tab(PanelTab::Changes));
    assert!(text_height(cx) > beside_nothing);
}

#[gpui::test]
fn the_message_box_wraps_to_its_width_after_the_panel_covered_the_chat(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2]);
    cx.simulate_resize(size(px(1360.), px(1000.)));
    change(&shell, cx, |shell| shell.show_tab(PanelTab::Changes));
    let reply = shell.read_with(cx, |shell, _| shell.reply.clone());
    add(LONG, &reply, cx);
    let before = text_height(cx);

    change(&shell, cx, |shell| shell.panes.dock.toggle_panel_full());
    assert!(cx.debug_bounds("reply-box").is_none());
    let (pill, text) = ("reply-pill", "message-text");
    let [pill, text] = [pill, text].map(|name| cx.debug_bounds(name).expect(name));
    assert!(pill.contains(&text.center()), "the pill has the words now");
    change(&shell, cx, |shell| shell.panes.dock.toggle_panel_full());
    add(".", &reply, cx);
    assert_eq!(text_height(cx), before);
}

fn send_from_terminal(text: &str, shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    let terminal = shell.read_with(cx, |shell, _| shell.panes.terminal.clone());
    terminal.update(cx, |_, cx| {
        cx.emit(TerminalEvent::SendToChat(text.to_owned()));
    });
    settle(cx);
}

#[gpui::test]
fn words_typed_after_send_to_chat_go_below_the_code(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2]);
    let reply = shell.read_with(cx, |shell, _| shell.reply.clone());
    add("Look", &reply, cx);
    reply.update_in(cx, |input, window, cx| {
        input.set_cursor_position(gpui_base::input::Position::new(0, 0), window, cx);
    });
    send_from_terminal("2 failed", &shell, cx);
    cx.simulate_input("why?");
    let text = reply.read_with(cx, |reply, _| reply.value());
    assert_eq!(text.as_ref(), "Look\n\n```\n2 failed\n```\nwhy?");
}

#[gpui::test]
fn the_line_below_sent_terminal_text_is_in_view(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2]);
    cx.simulate_resize(size(px(1360.), px(1000.)));
    change(&shell, cx, |shell| shell.show_tab(PanelTab::Changes));
    let reply = shell.read_with(cx, |shell, _| shell.reply.clone());
    send_from_terminal(&"a line of terminal text\n".repeat(30), &shell, cx);
    reply.read_with(cx, |reply, _| {
        let scroll = reply.scroll_offset().y;
        let (caret, _) = reply.cursor_layout().expect("a caret");
        let text = reply.text_bounds().expect("the text is drawn");
        let caret = caret + point(px(0.), scroll);
        let text = text - point(px(0.), scroll);
        assert!(
            caret.top() >= text.top() && caret.bottom() <= text.bottom(),
            "{caret:?} is outside {text:?}"
        );
    });
}

#[gpui::test]
fn the_newest_reply_stays_above_a_growing_message_box(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [8]);
    let reply = shell.read_with(cx, |shell, _| shell.reply.clone());
    let gap = |cx: &mut VisualTestContext| {
        let newest = cx.debug_bounds("entry-7").expect("the newest reply");
        let message = cx.debug_bounds("message-text").expect("the message box");
        f32::from(message.top() - newest.bottom())
    };
    add("one\ntwo", &reply, cx);
    let before = gap(cx);
    assert!(before > 0., "the reply ends above the box");
    add("\nthree\nfour\nfive", &reply, cx);
    assert!((gap(cx) - before).abs() <= 1., "{} was {before}", gap(cx));

    let transcript = cx.debug_bounds("entry-7").expect("the newest reply");
    super::long_thread::scroll_at(point(transcript.center().x, px(300.)), 400., cx);
    let read =
        |cx: &mut VisualTestContext| cx.debug_bounds("entry-7").expect("the newest reply").top();
    let reading = read(cx);
    add("\nsix", &reply, cx);
    let moved = f32::from(read(cx) - reading).abs();
    assert!(moved <= 1., "scrolled up, the chat moved {moved}");
}

#[gpui::test]
fn nothing_on_the_new_thread_page_covers_anything_beside_the_panel(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2]);
    cx.simulate_resize(size(px(1360.), px(1000.)));
    shell.update_in(cx, |shell, window, cx| {
        shell.navigate_to(Place::Home, window, cx);
        shell
            .updates
            .update(cx, |updates, _| updates.show_samples());
        shell.environment.update(cx, |environment, cx| {
            environment.set_folder("C:/work/temp-checker".into(), cx);
        });
        shell.set_plan(true, cx);
    });
    change(&shell, cx, |shell| shell.show_tab(PanelTab::Changes));
    let bounds = |selector: &'static str, cx: &mut VisualTestContext| {
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is drawn"))
    };
    let panel = bounds("side-panel", cx);
    assert!(bounds("updates", cx).right() <= panel.left());
    assert!(bounds("env-folder", cx).size.width > px(90.));
    let chips = ["env-folder", "env-worktree", "tray-access"].map(|chip| bounds(chip, cx));
    for (index, chip) in chips.iter().enumerate() {
        assert!(chip.right() <= panel.left());
        for other in &chips[index + 1..] {
            assert!(!chip.intersects(other), "{chip:?} covers {other:?}");
        }
    }

    change(&shell, cx, |shell| shell.panes.dock.toggle_panel_full());
    assert!(cx.debug_bounds("updates").is_none());
}

#[gpui::test]
fn the_new_thread_box_holds_its_controls_at_every_width(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2]);
    shell.update_in(cx, |shell, window, cx| {
        shell.navigate_to(Place::Home, window, cx);
        shell.environment.update(cx, |environment, cx| {
            environment.set_folder("C:/work/temp-checker".into(), cx);
        });
    });
    for (width, height) in [(1360., 1000.), (1088., 800.), (907., 667.), (2560., 1400.)] {
        cx.simulate_resize(size(px(width), px(height)));
        for access in Access::ALL {
            for plan in [false, true] {
                shell.update(cx, |shell, cx| {
                    shell.set_access(access, cx);
                    shell.set_plan(plan, cx);
                });
                settle(cx);
                settle(cx);
                let tray = cx.debug_bounds("tray").expect("the tray is drawn");
                for chip in ["env-folder", "env-worktree", "tray-access"] {
                    let chip_bounds = cx.debug_bounds(chip).expect("the chip is drawn");
                    assert!(
                        chip_bounds.left() >= tray.left() && chip_bounds.right() <= tray.right(),
                        "{chip} {chip_bounds:?} leaves {tray:?} at {width} with {access:?}, plan {plan}"
                    );
                }
            }
        }
    }
}

fn actions(cx: &mut VisualTestContext) -> Vec<&'static str> {
    ["dictate", "send", "send-dimmed", "stop"]
        .into_iter()
        .filter(|button| cx.debug_bounds(button).is_some())
        .collect()
}

fn beside_microphone(main: &'static str) -> Vec<&'static str> {
    let microphone = crate::dictation::AVAILABLE.then_some("dictate");
    microphone.into_iter().chain([main]).collect()
}

type Speech = (async_channel::Sender<Event>, async_channel::Receiver<()>);

fn scripted_speech(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
) -> async_channel::Receiver<Speech> {
    let (start, sessions) = async_channel::unbounded();
    change(shell, cx, |shell| shell.speech = Backend::Scripted(start));
    sessions
}

#[gpui::test]
fn dictation_previews_then_appends_at_the_end_and_enables_send(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2]);
    let sessions = scripted_speech(&shell, cx);
    for place in [Place::Home, Place::Thread(0)] {
        shell.update_in(cx, |shell, window, cx| shell.navigate_to(place, window, cx));
        settle(cx);
        let input = shell.read_with(cx, |shell, _| shell.active_input().clone());
        click("dictate", cx);
        let (speech, stop) = sessions.try_recv().expect("microphone starts");
        speech.try_send(Event::Listening).unwrap();
        speech.try_send(Event::Interim("hel".into())).unwrap();
        settle(cx);
        assert!(cx.debug_bounds("dictation-listening").is_some());
        assert!(shell.read_with(cx, |shell, _| matches!(
            &shell.dictation, super::Dictation::Listening { preview, .. } if preview == "hel"
        )));
        assert!(cx.debug_bounds("send-dimmed").is_some());
        assert_eq!(input.read_with(cx, |input, _| input.value()), "");
        speech.try_send(Event::Final("Héllo".into())).unwrap();
        settle(cx);
        assert!(cx.debug_bounds("send").is_some());
        input.update(cx, |state, cx| state.set_selected_range(0..0, cx));
        speech.try_send(Event::Final(" world ".into())).unwrap();
        settle(cx);
        cx.simulate_input("!");
        assert_eq!(
            input.read_with(cx, |input, _| input.value()),
            "Héllo world!"
        );
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(stop.is_closed());
        assert!(cx.debug_bounds("dictation-listening").is_none());
    }
}

#[gpui::test]
fn dictation_stops_on_toggle_send_and_navigation(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2, 2]);
    let sessions = scripted_speech(&shell, cx);
    click("dictate", cx);
    let (_speech, stop) = sessions.try_recv().unwrap();
    click("dictate", cx);
    assert!(stop.is_closed());
    click("dictate", cx);
    let (speech, stop) = sessions.try_recv().unwrap();
    speech.try_send(Event::Final("Send this".into())).unwrap();
    settle(cx);
    click("send", cx);
    assert!(stop.is_closed());
    click("dictate", cx);
    let (speech, stop) = sessions.try_recv().unwrap();
    shell.update_in(cx, |shell, window, cx| {
        speech.try_send(Event::Final("late".into())).unwrap();
        shell.navigate_to(Place::Thread(1), window, cx);
    });
    settle(cx);
    assert!(stop.is_closed());
    assert_eq!(
        shell.read_with(cx, |shell, cx| shell.reply.read(cx).value()),
        ""
    );
}

#[gpui::test]
fn dictation_errors_clear_on_edit_or_retry_and_completion_releases_the_mic(
    cx: &mut TestAppContext,
) {
    let (shell, cx) = open_threads(cx, [2]);
    let sessions = scripted_speech(&shell, cx);
    for edit in [true, false] {
        click("dictate", cx);
        let (speech, stop) = sessions.try_recv().unwrap();
        speech.try_send(Event::Failed("Microphone off")).unwrap();
        settle(cx);
        assert!(stop.is_closed());
        assert!(cx.debug_bounds("dictation-error").is_some());
        if edit {
            cx.simulate_input("typed");
            settle(cx);
            assert!(cx.debug_bounds("dictation-error").is_none());
        }
    }
    click("dictate", cx);
    assert!(cx.debug_bounds("dictation-error").is_none());
    let (speech, stop) = sessions.try_recv().unwrap();
    speech.try_send(Event::Stopped).unwrap();
    settle(cx);
    assert!(stop.is_closed());
    assert!(cx.debug_bounds("dictation-listening").is_none());
}

#[gpui::test]
fn dictation_in_the_side_chat_stays_there_and_stops_when_hidden(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2]);
    let sessions = scripted_speech(&shell, cx);
    shell.update_in(cx, |shell, window, cx| {
        shell.open_side_chat(window, cx);
        shell.panes.dock.toggle_panel_full();
    });
    settle(cx);
    click("dictate", cx);
    let (speech, stop) = sessions.try_recv().unwrap();
    speech.try_send(Event::Final("Aside".into())).unwrap();
    settle(cx);
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.side_reply.read(cx).value(), "Aside");
        assert_eq!(shell.reply.read(cx).value(), "");
    });
    change(&shell, cx, Shell::toggle_panel);
    assert!(stop.is_closed());
}

fn places(main: &'static str, cx: &mut VisualTestContext) -> Vec<Bounds<Pixels>> {
    let mut place = |button| cx.debug_bounds(button).expect("the button is drawn");
    beside_microphone(main)
        .into_iter()
        .map(&mut place)
        .collect()
}

fn type_and_see(
    text: &'static str,
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
) -> Vec<&'static str> {
    shell.update_in(cx, |shell, window, cx| {
        let input = shell.active_input().clone();
        input.update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    });
    settle(cx);
    actions(cx)
}

#[gpui::test]
fn the_message_box_has_one_action_at_a_time(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2]);
    let dimmed = beside_microphone("send-dimmed");
    let send = beside_microphone("send");
    for place in [Place::Home, Place::Thread(0)] {
        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(place, window, cx);
        });
        assert_eq!(type_and_see("", &shell, cx), dimmed);
        let empty = places("send-dimmed", cx);
        click("send-dimmed", cx);
        shell.read_with(cx, |shell, _| {
            assert!(shell.place() == place, "a dimmed Send does nothing");
            assert_eq!(shell.threads.len(), 1);
            assert!(shell.thread(0).is_some_and(|thread| !thread.is_busy()));
        });
        assert_eq!(type_and_see("Fix it", &shell, cx), send);
        assert_eq!(places("send", cx), empty, "nothing jumps while typing");
        assert_eq!(type_and_see("", &shell, cx), dimmed);
        change(&shell, cx, |shell| {
            shell.attached_files_mut().push("stats.py:3".into());
        });
        assert_eq!(actions(cx), send, "an attachment alone can go");
        change(&shell, cx, |shell| shell.attached_files_mut().clear());
    }
    let empty = places("send-dimmed", cx);
    change(&shell, cx, |shell| {
        let turn = Entry::Agent(Turn::live());
        shell.thread_mut(0).expect("the chat").entries.push(turn);
    });
    assert_eq!(actions(cx), beside_microphone("stop"));
    let on_the_right =
        |places: Vec<Bounds<Pixels>>| -> Vec<Pixels> { places.iter().map(Bounds::right).collect() };
    let expected = on_the_right(empty);
    assert_eq!(on_the_right(places("stop", cx)), expected);
    assert_eq!(type_and_see("And this", &shell, cx), send);
    assert_eq!(on_the_right(places("send", cx)), expected);
    assert_eq!(type_and_see("", &shell, cx), beside_microphone("stop"));
    click("stop", cx);
    shell.read_with(cx, |shell, _| {
        assert!(shell.thread(0).is_some_and(|thread| !thread.is_busy()));
    });
    assert_eq!(actions(cx), dimmed);
}

#[gpui::test]
fn home_has_the_glass_box_and_an_open_chat_the_compact_one(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2]);
    let holds = |outer: Bounds<Pixels>, inner: Bounds<Pixels>| {
        outer.contains(&inner.origin) && outer.contains(&inner.center())
    };
    let drawn = |name: &'static str, cx: &mut VisualTestContext| cx.debug_bounds(name).expect(name);
    assert!(cx.debug_bounds("message-box").is_none());
    assert!(cx.debug_bounds("tray").is_none());
    let reply_box = drawn("reply-box", cx);
    let field = drawn("reply-field", cx);
    let tray = drawn("reply-tray", cx);
    assert!(reply_box.size.height <= px(90.), "{reply_box:?}");
    assert!(holds(reply_box, tray), "tray lives inside the reply card");
    assert!(holds(tray, drawn("model-picker", cx)));
    assert!(holds(tray, drawn("access", cx)));
    assert!(cx.debug_bounds("reply-context").is_none());
    let context_meter = drawn("context-meter", cx);
    assert!(
        context_meter.bottom() <= reply_box.top(),
        "context-meter sits above the reply-box"
    );
    for action in places("send-dimmed", cx) {
        assert!(holds(tray, action), "{action:?} is not in {tray:?}");
    }

    shell.update_in(cx, |shell, window, cx| {
        shell.navigate_to(Place::Home, window, cx);
    });
    settle(cx);
    assert!(cx.debug_bounds("reply-box").is_none());
    assert!(cx.debug_bounds("reply-tray").is_none());
    let message_box = drawn("message-box", cx);
    let toolbar = drawn("tray", cx);
    assert!(message_box.size.height > field.size.height * 2.);
    assert!(holds(message_box, toolbar));
    assert!(holds(toolbar, drawn("model-picker", cx)));
    assert!(holds(toolbar, drawn("access", cx)));
    for action in places("send-dimmed", cx) {
        assert!(holds(toolbar, action));
    }
    assert!(cx.debug_bounds("block-row").is_none());
}

#[gpui::test]
fn files_wait_above_the_compact_box_and_it_stops_growing(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2]);
    assert!(cx.debug_bounds("reply-attachments").is_none());
    let before = cx.debug_bounds("reply-field").expect("the box");
    change(&shell, cx, |shell| {
        shell.attached_files_mut().push("stats.py:3".into());
    });
    let files = cx.debug_bounds("reply-attachments").expect("the file");
    assert_eq!(cx.debug_bounds("reply-field"), Some(before));
    assert!(files.bottom() <= before.top(), "{files:?} {before:?}");

    let reply = shell.read_with(cx, |shell, _| shell.reply.clone());
    add("one\ntwo\nthree\nfour\nfive\nsix", &reply, cx);
    let six_lines = text_height(cx);
    add("\nseven\neight", &reply, cx);
    assert_eq!(text_height(cx), six_lines);
}

#[gpui::test]
fn sending_from_home_opens_the_chat_with_a_clean_live_line(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let engine = crate::engine::fake::FakeEngine::start();
    let (shell, cx) = open_threads(cx, [2]);
    shell.update_in(cx, |shell, window, cx| {
        shell.engine.connect(engine.engine());
        shell.navigate_to(Place::Home, window, cx);
    });
    settle(cx);
    assert!(cx.debug_bounds("block-row").is_none());
    shell.update(cx, |shell, cx| {
        shell.environment.update(cx, |environment, cx| {
            let repo = RepoState::Git {
                branch: "main".into(),
                worktrees: Vec::new(),
            };
            let folder = "C:/work/temp-checker".into();
            environment.show_repo(folder, repo, ProjectPlace::NewWorktree, cx);
        });
    });
    type_and_see("Fix it", &shell, cx);
    shell.update_in(cx, |shell, window, cx| {
        shell.send_new_thread(window, cx);
        assert!(matches!(shell.place(), Place::Thread(_)));
    });
    settle(cx);
    settle(cx);
    assert!(cx.debug_bounds("reply-box").is_some());
    assert!(cx.debug_bounds("block-row").is_none());
    assert!(cx.debug_bounds("live-blocks").is_none());
}

#[gpui::test]
fn quota_strip_follows_setting_and_active_antigravity_model(cx: &mut TestAppContext) {
    use crate::{
        provider::Provider,
        saved::ComposerQuota,
        usage::{Group, Limit, Subscription},
    };

    let (shell, cx) = open_threads(cx, [2]);
    let agy = Provider::Antigravity;
    let opus = agy.model_known_as("claude-opus-5-5");
    let neon = agy.custom_or_listed("gemini-4-neon", "Gemini Neon");
    let group_limit = |group: &str, period: &str, used: f32| Limit {
        group: Group::Named(group.to_owned()),
        period: period.to_owned(),
        used,
        resets_at: None,
    };
    let sub = Subscription {
        provider: agy,
        plan: "Pro".into(),
        blocked: false,
        limits: vec![
            group_limit("Claude Models", "5-hour", 0.25),
            group_limit("Claude Models", "Weekly", 0.20),
            group_limit("Gemini Models", "5-hour", 0.90),
            group_limit("Gemini Models", "Weekly", 0.80),
        ],
    };
    shell.update(cx, |shell, cx| {
        shell.show_usage(vec![sub], cx);
        shell.thread_mut(0).expect("chat").defaults.model = opus;
        cx.notify();
    });
    settle(cx);
    assert!(cx.debug_bounds("composer-quota-strip").is_some());
    let first_quota = shell.read_with(cx, |shell, cx| {
        let model = shell.thread(0).expect("chat").in_charge().model;
        crate::usage::subscription(model.subscription, cx)
            .and_then(|plan| plan.limits_for(model).0.map(Limit::left_percent))
    });
    assert_eq!(first_quota, Some(75));

    change(&shell, cx, |shell| {
        shell.thread_mut(0).expect("chat").defaults.model = neon;
    });
    let second_quota = shell.read_with(cx, |shell, cx| {
        let model = shell.thread(0).expect("chat").in_charge().model;
        crate::usage::subscription(model.subscription, cx)
            .and_then(|plan| plan.limits_for(model).0.map(Limit::left_percent))
    });
    assert_eq!(second_quota, Some(10));

    change(&shell, cx, |shell| {
        shell.appearance.composer_quota = ComposerQuota::Hidden;
    });
    assert!(cx.debug_bounds("composer-quota-strip").is_none());
}
