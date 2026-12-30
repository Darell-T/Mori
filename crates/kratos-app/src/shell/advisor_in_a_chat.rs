use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use kratos_protocol::{
    AdviceWeight, AdvisorLooks, AdvisorSettings, AdvisorStatus, Helper, HelperId, MessageId,
    MessageInput, MessageOrigin, MessageStatus, Provider, RequiredText, ThreadEventBody,
    TurnChanges, TurnId, TurnOutcome,
};
use serde_json::{Value, json};

use super::{
    Shell,
    long_thread::settle,
    own_helpers::{CHAT, begins_a_turn, click, has, hear, wait_until, with_engine},
};
use crate::{
    advisor::Switch,
    engine::{Started, fake::FakeEngine},
    helpers::{Talk, TalkKind},
    live::Part,
    settings_page::Section,
    threads::{Entry, Place, ProjectPlace},
};

const ADVISOR: &str = "/api/threads/t/advisor";
const SETTINGS: &str = "/api/advisor-settings";

fn watching() -> ThreadEventBody {
    let status = AdvisorStatus::Watching {
        provider: Provider::Codex,
        model: None,
    };
    ThreadEventBody::AdvisorChanged { status }
}

fn advice(weight: AdviceWeight) -> ThreadEventBody {
    ThreadEventBody::MessageQueued {
        message_id: MessageId::new("advice".into()),
        input: vec![MessageInput::Text {
            text: RequiredText::new("The user asked for two.").expect("words"),
        }],
        origin: MessageOrigin::Advisor {
            advisor: kratos_protocol::ThreadId::new("adv".into()),
            weight,
        },
    }
}

fn becomes(status: MessageStatus) -> ThreadEventBody {
    ThreadEventBody::MessageStatusChanged {
        message_id: MessageId::new("advice".into()),
        status,
    }
}

fn accepted() -> ThreadEventBody {
    becomes(MessageStatus::Accepted {
        turn_id: TurnId::new("turn".into()),
    })
}

fn turn_ends() -> ThreadEventBody {
    ThreadEventBody::TurnCompleted {
        turn_id: TurnId::new("turn".into()),
        outcome: TurnOutcome::Completed,
        changes: TurnChanges::default(),
        context: None,
        thought_ms: 0,
    }
}

fn advised(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<Talk> {
    shell.read_with(cx, |shell, _| {
        let entries = shell.thread(CHAT).expect("the chat").entries.iter();
        entries
            .filter_map(|entry| match entry {
                Entry::Agent(turn) => Some(turn.live.parts.iter()),
                _ => None,
            })
            .flatten()
            .filter_map(|part| match part {
                Part::Talk(talk) => Some(talk.clone()),
                _ => None,
            })
            .collect()
    })
}

fn bodies(engine: &FakeEngine, path: &str) -> Vec<String> {
    let sent = engine.sent_to(path).into_iter();
    sent.filter(|body| !body.is_empty()).collect()
}

fn on(status: Value) -> Value {
    json!({ "isOn": true, "status": status })
}

fn off() -> Value {
    json!({ "isOn": false, "status": { "is": "away" } })
}

fn shows_settings(shell: &Entity<Shell>, settings: AdvisorSettings, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| {
        shell.show_advisor_settings(Ok(settings));
        cx.notify();
    });
    settle(cx);
}

#[gpui::test]
fn the_label_shows_only_while_the_chat_works(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    begins_a_turn(&shell, CHAT, cx);
    assert!(!has("advisor-label", cx));
    hear(&shell, CHAT, [watching()], cx);
    assert!(has("advisor-label", cx));
    hear(&shell, CHAT, [turn_ends()], cx);
    assert!(!has("advisor-label", cx));
}

#[gpui::test]
fn a_builders_card_says_when_it_is_watched(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    let builder = HelperId::new("h".into());
    let starts = ThreadEventBody::HelperStarted {
        helper: Helper {
            id: builder.clone(),
            name: RequiredText::new("Widths").expect("a name"),
            launched_by: None,
        },
    };
    hear(&shell, CHAT, [starts], cx);
    wait_until(&shell, cx, |shell| shell.helper_chat(&builder).is_some());
    let chat = shell.read_with(cx, |shell, _| {
        shell.helper_chat(&builder).expect("its chat").id
    });
    begins_a_turn(&shell, chat, cx);
    assert!(!has("tile-advisor", cx));
    hear(&shell, chat, [watching()], cx);
    assert!(has("tile-advisor", cx) && !has("advisor-label", cx));
}

#[gpui::test]
fn it_shows_after_the_work_when_it_looks_at_the_end(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    let settings = AdvisorSettings {
        looks: kratos_protocol::AdvisorLooks::WhenTaskEnds,
        ..AdvisorSettings::default()
    };
    shows_settings(&shell, settings, cx);
    begins_a_turn(&shell, CHAT, cx);
    hear(&shell, CHAT, [turn_ends(), watching()], cx);
    assert!(has("advisor-label", cx));
}

#[gpui::test]
fn its_menu_turns_it_off_in_this_chat(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    engine.answer(ADVISOR, 200, &off());
    begins_a_turn(&shell, CHAT, cx);
    hear(&shell, CHAT, [watching()], cx);
    click("advisor-label", cx);
    click("turn-advisor-off", cx);
    wait_until(&shell, cx, |_| bodies(&engine, ADVISOR).len() == 1);
    assert_eq!(bodies(&engine, ADVISOR), [r#"{"isOn":false}"#]);
    wait_until(&shell, cx, |shell| {
        let chat = shell.thread(CHAT).expect("the chat");
        chat.advisor.status == AdvisorStatus::Away
    });
    settle(cx);
    assert!(!has("advisor-label", cx));
}

#[gpui::test]
fn the_command_switches_it_and_is_not_sent_to_the_agent(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    engine.answer(ADVISOR, 200, &off());
    shell.update_in(cx, |shell, window, cx| {
        shell
            .reply
            .update(cx, |reply, cx| crate::text_box::type_in(reply, window, cx));
    });
    cx.simulate_input("/adv");
    settle(cx);
    assert!(has("mention-advisor", cx));
    engine.answer(ADVISOR, 200, &on(json!({ "is": "away" })));
    cx.simulate_keystrokes("enter enter");
    shell.read_with(cx, |shell, cx| {
        assert!(shell.reply.read(cx).value().is_empty());
    });
    wait_until(&shell, cx, |shell| {
        let chat = shell.thread(CHAT).expect("the chat");
        chat.advisor.switched.hint() == Some("The advisor is on in this chat")
    });
    assert_eq!(bodies(&engine, ADVISOR), [r#"{"isOn":true}"#]);
    assert!(bodies(&engine, "/api/threads/t/messages").is_empty());
}

#[gpui::test]
fn the_command_turns_it_off_in_a_chat_that_just_began(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    engine.answer(ADVISOR, 200, &on(json!({ "is": "away" })));
    let started = Started {
        title: "A chat".into(),
        thread: kratos_protocol::ThreadId::new("t".into()),
        place: ProjectPlace::LocalCheckout,
    };
    shell.update(cx, |shell, cx| {
        shell.sent_live(CHAT, Ok(Some(started)), cx);
    });
    wait_until(&shell, cx, |shell| {
        shell.thread(CHAT).expect("the chat").advisor.switch == Switch::On
    });
    shell.update_in(cx, |shell, window, cx| {
        shell
            .reply
            .update(cx, |reply, cx| reply.set_value("/advisor", window, cx));
        assert!(shell.switch_advisor_from_composer(window, cx));
    });
    wait_until(&shell, cx, |_| !bodies(&engine, ADVISOR).is_empty());
    assert_eq!(bodies(&engine, ADVISOR), [r#"{"isOn":false}"#]);
}

#[gpui::test]
fn its_message_shows_as_its_own_bubble_once_the_agent_gets_it(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    begins_a_turn(&shell, CHAT, cx);
    let before = shell.read_with(cx, |shell, _| shell.thread(CHAT).map(|c| c.entries.len()));
    hear(
        &shell,
        CHAT,
        [watching(), advice(AdviceWeight::Concern)],
        cx,
    );
    assert!(advised(&shell, cx).is_empty() && !has("advisor-bubble", cx));
    hear(&shell, CHAT, [accepted()], cx);
    let names_itself = |cx: &mut VisualTestContext| {
        let name = cx.debug_bounds("sent-by-Advisor");
        has("advisor-bubble", cx) && name.is_some_and(|name| name.size.width > gpui::px(20.))
    };
    assert!(names_itself(cx));
    let said = advised(&shell, cx);
    assert_eq!(said.len(), 1);
    assert_eq!(said[0].kind, TalkKind::Advised(AdviceWeight::Concern));
    assert_eq!(said[0].name, "Advisor");
    assert_eq!(said[0].text, "The user asked for two.");
    assert_eq!(
        said[0].agent,
        crate::engine::subscription_of(Provider::Codex)
    );
    let after = shell.read_with(cx, |shell, _| shell.thread(CHAT).map(|c| c.entries.len()));
    assert_eq!(before, after, "it was shown as the user's words");
    assert!(!has("stopped-the-agent", cx));
    hear(&shell, CHAT, [turn_ends()], cx);
    assert!(names_itself(cx), "it stays once the work is over");
    assert_eq!(advised(&shell, cx).len(), 1);
}

#[gpui::test]
fn a_stop_says_so(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    begins_a_turn(&shell, CHAT, cx);
    hear(&shell, CHAT, [advice(AdviceWeight::Stop), accepted()], cx);
    assert!(has("stopped-the-agent", cx));
}

#[gpui::test]
fn a_note_that_came_too_late_is_never_shown(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    begins_a_turn(&shell, CHAT, cx);
    let late = [
        advice(AdviceWeight::Note),
        becomes(MessageStatus::Cancelled),
        accepted(),
    ];
    hear(&shell, CHAT, late, cx);
    assert!(advised(&shell, cx).is_empty());
}

#[gpui::test]
fn its_settings_are_saved(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    let turned_on = AdvisorSettings {
        is_on: true,
        ..AdvisorSettings::default()
    };
    engine.answer(SETTINGS, 200, &json!(turned_on));
    shell.update_in(cx, |shell, window, cx| {
        shell.show_helper_models(Ok(kratos_protocol::HelperModels::default()));
        shell.settings.section = Section::Agents;
        shell.navigate_to(Place::Settings, window, cx);
    });
    shows_settings(&shell, AdvisorSettings::default(), cx);
    click("advisor", cx);
    assert!(has("advisor-off", cx) && !has("advisor-watches-chat", cx));
    click("advisor-every-step", cx);
    wait_until(&shell, cx, |_| bodies(&engine, SETTINGS).len() == 1);
    settle(cx);
    click("advisor-watches-chat", cx);
    click("advisor-watches-builders", cx);
    wait_until(&shell, cx, |_| bodies(&engine, SETTINGS).len() == 2);
    let sent: AdvisorSettings =
        serde_json::from_str(&bodies(&engine, SETTINGS)[1]).expect("settings");
    assert!(sent.watches.includes_chat() && sent.watches.includes_builders());
}

#[gpui::test]
fn each_advisor_control_saves_its_own_setting(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    let on = AdvisorSettings {
        is_on: true,
        looks: AdvisorLooks::AfterEveryStep,
        ..AdvisorSettings::default()
    };
    cx.simulate_resize(size(px(1400.), px(1800.)));
    shell.update_in(cx, |shell, window, cx| {
        shell.show_helper_models(Ok(kratos_protocol::HelperModels::default()));
        shell.settings.section = Section::Agents;
        shell.navigate_to(Place::Settings, window, cx);
    });
    shows_settings(&shell, on, cx);
    engine.answer(SETTINGS, 200, &json!(on));
    click("advisor", cx);
    let wanted = [
        (
            "advisor-watches-readers",
            AdvisorSettings {
                also_watches: on.also_watches.with_readers(true),
                ..on
            },
        ),
        (
            "advisor-watches-reviewers",
            AdvisorSettings {
                also_watches: on.also_watches.with_reviewers(true),
                ..on
            },
        ),
        (
            "advisor-interval-10",
            AdvisorSettings {
                review_interval: 10,
                ..on
            },
        ),
        (
            "advisor-restart-stop",
            AdvisorSettings {
                continue_severity: AdviceWeight::Stop,
                ..on
            },
        ),
        (
            "advisor-quiet-0",
            AdvisorSettings {
                immune_turns: 0,
                ..on
            },
        ),
        (
            "advisor-notes-5",
            AdvisorSettings {
                max_notes_per_update: 5,
                ..on
            },
        ),
    ];
    for (saved, (button, wanted)) in wanted.into_iter().enumerate() {
        click(button, cx);
        wait_until(&shell, cx, |_| bodies(&engine, SETTINGS).len() == saved + 1);
        let sent: AdvisorSettings =
            serde_json::from_str(&bodies(&engine, SETTINGS)[saved]).expect("settings");
        assert_eq!(sent, wanted, "{button}");
    }
    assert!(has("advisor-rules-file", cx));
    let at_the_end = AdvisorSettings {
        looks: AdvisorLooks::WhenTaskEnds,
        ..on
    };
    shows_settings(&shell, at_the_end, cx);
    assert!(!has("advisor-interval-10", cx), "it looks once");
}
