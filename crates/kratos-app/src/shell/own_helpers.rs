use std::time::Duration;

use gpui::{Entity, Focusable as _, Modifiers, TestAppContext, VisualTestContext, px, size};
use kratos_protocol::{
    AccessLimit, AgentItem, ApprovalDecision, ApprovalId, AskedIn, CappedText, CodeWriter,
    FileChange, FileChangeKind, Helper, HelperEnd, HelperId, HelperKind, HelperMessageDirection,
    HelperModel, HelperModels, ItemStatus, MessageId, MessageInput, MessageOrigin, PauseReason,
    Permission, Question, QuestionId, RequiredText, ThreadEventBody, TurnChanges, TurnId,
    TurnOrigin, TurnOutcome,
};
use serde_json::json;

use super::{
    Shell,
    long_thread::{open_threads, settle},
};
use crate::{
    agent::Turn,
    answers::sample_item,
    approval_box::sample_command,
    engine::fake::{FakeEngine, thread_details},
    helper_tiles::Tile,
    helpers::{Run, TalkKind},
    kept::Kept,
    live::{Lines, Part, sample_event},
    provider::{Maker, ModelIcon, Provider},
    side_panel::PanelTab,
    threads::{Entry, Place, ThreadId},
    usage::{Group, Limit, Subscription},
};

pub(super) const CHAT: ThreadId = 0;
const HELPER: &str = "h";

fn id() -> HelperId {
    HelperId::new(HELPER.to_owned())
}

fn started() -> ThreadEventBody {
    ThreadEventBody::HelperStarted {
        helper: Helper {
            id: id(),
            name: RequiredText::new("Widths").expect("a name"),
            launched_by: None,
        },
    }
}

fn said(direction: HelperMessageDirection, text: &str) -> ThreadEventBody {
    ThreadEventBody::HelperMessaged {
        helper_id: id(),
        direction,
        text: CappedText::new(text, 4096),
    }
}

fn ended(end: HelperEnd) -> ThreadEventBody {
    ThreadEventBody::HelperEnded {
        helper_id: id(),
        end,
    }
}

fn queued(text: &str, origin: MessageOrigin) -> ThreadEventBody {
    ThreadEventBody::MessageQueued {
        message_id: MessageId::new("m".into()),
        input: vec![MessageInput::Text {
            text: RequiredText::new(text).expect("words"),
        }],
        origin,
    }
}

fn report(text: &str) -> ThreadEventBody {
    let helper = kratos_protocol::ThreadId::new(HELPER.into());
    queued(text, MessageOrigin::HelperReport { helper })
}

fn asks_to_run(command: &str) -> ThreadEventBody {
    ThreadEventBody::ApprovalRequested {
        approval: sample_command(command),
    }
}

pub(super) fn hear(
    shell: &Entity<Shell>,
    id: ThreadId,
    events: impl IntoIterator<Item = ThreadEventBody>,
    cx: &mut VisualTestContext,
) {
    shell.update(cx, |shell, cx| {
        let events = events.into_iter().map(sample_event).collect();
        shell.apply_live_events(id, events, cx);
        cx.notify();
    });
    settle(cx);
}

pub(super) fn click(name: &'static str, cx: &mut VisualTestContext) {
    let place = cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("{name} is drawn"));
    cx.simulate_click(place.center(), Modifiers::none());
    settle(cx);
}

pub(super) fn has(name: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(name).is_some()
}

pub(super) fn wait_until(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    is_done: impl Fn(&Shell) -> bool,
) {
    for _ in 0..200 {
        cx.run_until_parked();
        if shell.read_with(cx, |shell, _| is_done(shell)) {
            settle(cx);
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the shell never got there");
}

fn helper_details() -> serde_json::Value {
    let mut details = thread_details(HELPER);
    details["title"] = "Widths".into();
    details["provider"] = "antigravity".into();
    details["helperOf"] = json!({ "parent": "t", "kind": "reader" });
    details
}

pub(super) fn with_engine(
    cx: &mut TestAppContext,
) -> (Entity<Shell>, FakeEngine, &mut VisualTestContext) {
    cx.executor().allow_parking();
    let engine = FakeEngine::start();
    engine.answer("/api/threads/h", 200, &helper_details());
    engine.answer(
        "/api/workspaces",
        200,
        &json!([{
            "id": "w", "name": "kratos", "path": "C:/kratos",
            "createdAt": "2026-12-23T00:00:00.000Z",
        }]),
    );
    let (shell, cx) = open_threads(cx, [2, 2]);
    cx.simulate_resize(size(px(1400.), px(900.)));
    shell.update(cx, |shell, cx| {
        shell.engine.connect(engine.engine());
        let chat = shell.thread_mut(CHAT).expect("the chat");
        chat.set_remote(kratos_protocol::ThreadId::new("t".into()));
        chat.entries.push(Entry::Agent(Turn::live()));
        cx.notify();
    });
    settle(cx);
    (shell, engine, cx)
}

fn helper_thread(shell: &Shell) -> Option<ThreadId> {
    shell.helper_chat(&id()).map(|chat| chat.id)
}

fn with_helper(
    cx: &mut TestAppContext,
) -> (Entity<Shell>, FakeEngine, ThreadId, &mut VisualTestContext) {
    let (shell, engine, cx) = with_engine(cx);
    let asked = said(HelperMessageDirection::ToHelper, "Find every width.");
    hear(&shell, CHAT, [started(), asked], cx);
    wait_until(&shell, cx, |shell| helper_thread(shell).is_some());
    let helper = shell.read_with(cx, |shell, _| helper_thread(shell).expect("its chat"));
    (shell, engine, helper, cx)
}

pub(super) fn begins_a_turn(shell: &Entity<Shell>, id: ThreadId, cx: &mut VisualTestContext) {
    let begins = ThreadEventBody::TurnStarted {
        turn_id: TurnId::new("turn".into()),
        origin: TurnOrigin::Messages,
    };
    hear(shell, id, [begins], cx);
}

fn lines(
    shell: &Entity<Shell>,
    id: ThreadId,
    cx: &mut VisualTestContext,
) -> Vec<(TalkKind, String)> {
    shell.read_with(cx, |shell, _| {
        let thread = shell.thread(id).expect("the chat");
        let turns = thread.entries.iter().filter_map(|entry| match entry {
            Entry::Agent(turn) => Some(turn),
            _ => None,
        });
        turns
            .flat_map(|turn| &turn.live.parts)
            .filter_map(|part| match part {
                Part::Talk(talk) => Some((talk.kind, talk.text.to_string())),
                _ => None,
            })
            .collect()
    })
}

fn yours(shell: &Entity<Shell>, id: ThreadId, cx: &mut VisualTestContext) -> usize {
    shell.read_with(cx, |shell, _| {
        let entries = &shell.thread(id).expect("the chat").entries;
        let is_yours = |entry: &&Entry| matches!(entry, Entry::You { .. });
        entries.iter().filter(is_yours).count()
    })
}

#[gpui::test]
fn a_helpers_chat_loads_but_stays_out_of_the_list(cx: &mut TestAppContext) {
    let (shell, _engine, helper, cx) = with_helper(cx);
    shell.read_with(cx, |shell, _| {
        assert!(shell.threads.listed().all(|thread| thread.id != helper));
        assert_eq!(shell.threads.listed().count(), 2);
        assert!(shell.side_chat().is_none(), "it is no side chat either");
    });
    shell.update(cx, |shell, _| {
        shell.threads.take(CHAT);
        assert_eq!(shell.threads.listed().count(), 1, "even without its chat");
    });
}

#[gpui::test]
fn a_helper_inside_the_agent_has_no_chat_of_its_own(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    engine.answer("/api/threads/h", 404, &json!({ "error": "no such thread" }));
    hear(&shell, CHAT, [started()], cx);
    click("helper-h", cx);
    wait_until(&shell, cx, |_| engine.heard("GET", "/api/threads/h") >= 1);
    settle(cx);
    assert!(has("helper-talk", cx) && !has("helper-chat", cx));
}

#[gpui::test]
fn a_helper_shows_the_agent_it_runs_on(cx: &mut TestAppContext) {
    let (shell, _engine, _helper, cx) = with_helper(cx);
    shell.update(cx, |shell, _| {
        let folder = shell.panes.folder.clone();
        let chat = shell.thread_mut(CHAT).expect("the chat");
        assert_eq!(chat.helpers.all(&folder)[0].agent, Provider::Antigravity);
        let parts = &chat.last_turn().expect("a turn").live.parts;
        assert!(matches!(&parts[0], Part::Talk(talk) if talk.agent == Provider::Antigravity));
    });
}

#[gpui::test]
fn you_read_and_write_to_a_helper_in_the_side_panel(cx: &mut TestAppContext) {
    let (shell, engine, helper, cx) = with_helper(cx);
    shell.update(cx, |shell, _| {
        let chat = shell.thread_mut(CHAT).expect("the chat");
        chat.unsent_side_chat = "for the side chat".into();
    });
    click("helper-h", cx);
    assert!(has("helper-chat", cx) && !has("helper-talk", cx));
    let input = shell.read_with(cx, |shell, _| shell.side_reply.clone());
    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            assert_eq!(input.value(), "", "the side chat keeps its own words");
            input.insert("Look at the tabs too", window, cx);
            crate::text_box::type_in(input, window, cx);
        });
    });
    settle(cx);
    shell.read_with(cx, |shell, _| {
        let chat = shell.thread(CHAT).expect("the chat");
        assert_eq!(chat.unsent_side_chat, "for the side chat");
        let draft = &shell.thread(helper).expect("the helper").draft.text;
        assert_eq!(draft, "Look at the tabs too");
    });
    cx.update(|window, cx| assert!(input.focus_handle(cx).is_focused(window)));
    cx.simulate_keystrokes("enter");
    settle(cx);
    let path = "/api/threads/h/messages";
    wait_until(&shell, cx, |_| !engine.sent_to(path).is_empty());
    assert!(engine.sent_to(path)[0].contains("Look at the tabs too"));
    assert_eq!(yours(&shell, helper, cx), 1);
}

#[gpui::test]
fn a_paired_helper_and_side_chat_keep_their_own_drafts(cx: &mut TestAppContext) {
    let (shell, _engine, helper, cx) = with_helper(cx);
    click("helper-h", cx);
    shell.update(cx, |shell, cx| {
        shell.thread_mut(CHAT).expect("parent").unsent_side_chat = "aside".into();
        shell.panes.panel.open_beside(PanelTab::SideChat);
        cx.notify();
    });
    settle(cx);
    assert!(has("helper-chat", cx) && has("side-chat", cx));
    click("reply-here", cx);
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.side_reply.read(cx).value(), "aside");
        assert!(shell.helper_chat_on_screen().is_none());
    });
    click("reply-here", cx);
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.side_reply.read(cx).value(), "");
        assert_eq!(shell.chat_in_panel().map(|thread| thread.id), Some(helper));
    });
}

#[gpui::test]
fn the_main_agents_words_are_not_yours_and_leave_out_the_rules(cx: &mut TestAppContext) {
    let (shell, _engine, helper, cx) = with_helper(cx);
    let given = queued(
        "[You are a reader helper. You change nothing.]\n\nFind every width.",
        MessageOrigin::Thread {
            thread_id: kratos_protocol::ThreadId::new("t".into()),
            limit: AccessLimit {
                permission: Permission::FullAccess,
                plan_mode: true,
            },
        },
    );
    hear(&shell, helper, [given], cx);
    begins_a_turn(&shell, helper, cx);
    assert_eq!(yours(&shell, helper, cx), 0);
    assert_eq!(
        lines(&shell, helper, cx),
        [(TalkKind::Heard, "Find every width.".to_owned())]
    );
}

#[gpui::test]
fn a_report_never_looks_like_you_or_repeats_the_answer(cx: &mut TestAppContext) {
    let (shell, _engine, _helper, cx) = with_helper(cx);
    let before = yours(&shell, CHAT, cx);
    let done = [
        said(HelperMessageDirection::FromHelper, "There are 6."),
        ended(HelperEnd::Done),
        report("[Your helper \"Widths\" (thread h) finished.]\n\nThere are 6."),
    ];
    hear(&shell, CHAT, done, cx);
    assert_eq!(yours(&shell, CHAT, cx), before);
    let heard = lines(&shell, CHAT, cx);
    assert_eq!(heard.len(), 2, "{heard:?}");
    assert_eq!(heard[1], (TalkKind::Finished, "There are 6.".to_owned()));
}

#[gpui::test]
fn a_failed_helper_is_told_once_and_keeps_its_tile(cx: &mut TestAppContext) {
    let (shell, _engine, _helper, cx) = with_helper(cx);
    let why = "It ran out of time".to_owned();
    let failed = [
        ended(HelperEnd::Failed { why: why.clone() }),
        report("[Your helper \"Widths\" (thread h) failed: x.]\n\nIt left no message."),
    ];
    hear(&shell, CHAT, failed, cx);
    let heard = lines(&shell, CHAT, cx);
    assert_eq!(heard.last(), Some(&(TalkKind::Failed, why)));
    assert!(has("helper-h", cx), "only your own message clears it");
}

#[gpui::test]
fn a_helper_that_asks_shows_its_question_and_waits(cx: &mut TestAppContext) {
    let (shell, _engine, helper, cx) = with_helper(cx);
    begins_a_turn(&shell, helper, cx);
    let question = Question {
        id: QuestionId::new("q".into()),
        turn_id: TurnId::new("turn".into()),
        items: vec![sample_item("api", "Which API?", &["Old", "New"])],
        blocking: true,
        asked_in: AskedIn::Request,
    };
    hear(
        &shell,
        helper,
        [ThreadEventBody::QuestionAsked { question }],
        cx,
    );
    hear(
        &shell,
        CHAT,
        [report("[Your helper \"Widths\" waits.]\n\nWhich API?")],
        cx,
    );
    let heard = lines(&shell, CHAT, cx);
    assert_eq!(
        heard.last(),
        Some(&(TalkKind::Wondered, "Which API?".to_owned()))
    );
    shell.read_with(cx, |shell, _| {
        let chat = shell.thread(helper).expect("the helper");
        assert!(!shell.needs_you_from(chat), "the main agent answers first");
    });
    click("helper-h", cx);
    assert!(has("helper-chat", cx) && has("question-box", cx));
}

#[gpui::test]
fn an_approval_is_answered_from_the_tile(cx: &mut TestAppContext) {
    let (shell, engine, helper, cx) = with_helper(cx);
    begins_a_turn(&shell, helper, cx);
    assert!(!has("helper-h-Allow", cx));
    hear(&shell, helper, [asks_to_run("cargo publish")], cx);
    assert!(has("helper-wants", cx) && has("helper-h-Deny", cx));
    click("helper-h-Allow", cx);
    wait_until(&shell, cx, |_| {
        !engine.sent_to("/api/approvals/a1").is_empty()
    });
    let decided = ThreadEventBody::ApprovalDecided {
        approval_id: ApprovalId::new("a1".into()),
        decision: ApprovalDecision::Accept,
    };
    hear(&shell, helper, [decided], cx);
    assert!(!has("helper-h-Allow", cx) && has("helper-h", cx));
    shell.read_with(cx, |shell, _| {
        assert!(!shell.panes.dock.is_panel_open(), "nothing else opened");
    });
}

#[gpui::test]
fn an_approval_open_in_the_side_panel_is_not_shown_twice(cx: &mut TestAppContext) {
    let (shell, _engine, helper, cx) = with_helper(cx);
    begins_a_turn(&shell, helper, cx);
    hear(&shell, helper, [asks_to_run("cargo publish")], cx);
    assert!(has("helper-h-Allow", cx));
    shell.update_in(cx, |shell, window, cx| {
        shell.show_helpers(PanelTab::Helper(id()), window, cx);
    });
    settle(cx);
    assert!(has("approval-box", cx) && has("helper-h", cx));
    assert!(!has("helper-h-Allow", cx), "the side panel asks");
}

#[gpui::test]
fn an_approval_can_be_answered_in_a_small_window(cx: &mut TestAppContext) {
    let (shell, _engine, helper, cx) = with_helper(cx);
    begins_a_turn(&shell, helper, cx);
    hear(&shell, helper, [asks_to_run("cargo publish")], cx);
    cx.simulate_resize(size(px(700.), px(620.)));
    settle(cx);
    let tile = cx.debug_bounds("helper-h").expect("the tile");
    for button in ["helper-h-Deny", "helper-h-Allow"] {
        let button = cx.debug_bounds(button).expect("the button");
        assert!(tile.contains(&button.center()), "{button:?} in {tile:?}");
    }
}

#[gpui::test]
fn a_waiting_helper_is_found_from_another_chat(cx: &mut TestAppContext) {
    let (shell, _engine, helper, cx) = with_helper(cx);
    begins_a_turn(&shell, helper, cx);
    hear(&shell, helper, [asks_to_run("cargo publish")], cx);
    assert!(!has("waiting", cx), "its tile is in front of you");
    shell.update_in(cx, |shell, window, cx| {
        shell.navigate_to(Place::Thread(1), window, cx);
    });
    settle(cx);
    click("waiting", cx);
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.place(), Place::Thread(CHAT));
    });
    assert!(has("helper-chat", cx) && has("approval-box", cx));
}

#[gpui::test]
fn settings_choose_what_helpers_run_on(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    let path = "/api/helper-models";
    let sonnet = json!({
        "reader": { "use": "chosen", "provider": "claude", "model": "claude-sonnet-5-5" },
        "builder": { "use": "sameAsChat" },
    });
    engine.answer(path, 200, &sonnet);
    shell.update_in(cx, |shell, window, cx| {
        shell.settings.helpers.models = Kept::Read(HelperModels::default());
        shell.navigate_to(Place::Settings, window, cx);
    });
    settle(cx);
    click("reader-own-model", cx);
    cx.simulate_keystrokes("down enter");
    settle(cx);
    wait_until(&shell, cx, |_| !engine.sent_to(path).is_empty());
    let sent = engine.sent_to(path);
    assert!(sent[0].contains(r#""kind":"reader""#), "{sent:?}");
    assert!(sent[0].contains(r#""use":"chosen""#), "{sent:?}");
    let is_chosen = |shell: &Shell| match &shell.settings.helpers.models {
        Kept::Read(saved) => *saved.of(HelperKind::Reader) != HelperModel::SameAsChat,
        _ => false,
    };
    wait_until(&shell, cx, is_chosen);
    click("reader-same-as-chat", cx);
    wait_until(&shell, cx, |_| engine.sent_to(path).len() == 2);
    assert!(engine.sent_to(path)[1].contains(r#""use":"sameAsChat""#));
}

#[gpui::test]
fn a_model_that_was_not_saved_goes_back_and_says_so(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    engine.answer("/api/helper-models", 409, &json!({ "error": "no" }));
    let model = HelperModel::Chosen(kratos_protocol::ChosenModel {
        provider: kratos_protocol::Provider::Claude,
        model: None,
        effort: None,
    });
    shell.update(cx, |shell, cx| {
        shell.settings.helpers.models = Kept::Read(HelperModels::default());
        shell.save_helper_model(HelperKind::Builder, model, cx);
    });
    wait_until(&shell, cx, |shell| {
        matches!(&shell.settings.helpers.models, Kept::NotSaved { saved, .. }
            if *saved == HelperModels::default())
    });
}

fn tile(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Tile {
    shell.read_with(cx, |shell, _| {
        let chat = shell.thread(CHAT).expect("the chat");
        chat.helpers.all(&shell.panes.folder).remove(0)
    })
}

fn finishes_with(answer: &str) -> [ThreadEventBody; 3] {
    [
        said(HelperMessageDirection::FromHelper, answer),
        ended(HelperEnd::Done),
        report(&format!("[Your helper finished.]\n\n{answer}")),
    ]
}

#[gpui::test]
fn a_helper_that_failed_or_stopped_works_again_and_is_told_once_per_result(
    cx: &mut TestAppContext,
) {
    let (shell, _engine, _helper, cx) = with_helper(cx);
    let why = "It ran out of time".to_owned();
    let failed = [
        ended(HelperEnd::Failed { why: why.clone() }),
        report("[Your helper failed.]\n\nIt left no message."),
    ];
    hear(&shell, CHAT, failed, cx);
    assert!(matches!(tile(&shell, cx).run, Run::Failed { .. }));

    hear(&shell, CHAT, [started()], cx);
    assert_eq!(tile(&shell, cx).run, Run::Working);
    assert!(has("helper-h", cx));
    hear(&shell, CHAT, finishes_with("There are 6."), cx);
    assert_eq!(tile(&shell, cx).run, Run::Done);
    assert_eq!(tile(&shell, cx).found, "There are 6.");

    hear(&shell, CHAT, [started(), ended(HelperEnd::Stopped)], cx);
    assert_eq!(tile(&shell, cx).run, Run::Stopped);
    hear(&shell, CHAT, [started()], cx);
    assert_eq!(tile(&shell, cx).run, Run::Working);
    hear(&shell, CHAT, finishes_with("There are 7."), cx);
    assert_eq!(tile(&shell, cx).run, Run::Done);

    let heard = lines(&shell, CHAT, cx);
    assert_eq!(
        heard[1..],
        [
            (TalkKind::Failed, why),
            (TalkKind::Finished, "There are 6.".to_owned()),
            (TalkKind::Finished, "There are 7.".to_owned()),
        ]
    );
}

#[gpui::test]
fn a_second_run_without_an_answer_does_not_repeat_the_first(cx: &mut TestAppContext) {
    let (shell, _engine, _helper, cx) = with_helper(cx);
    hear(&shell, CHAT, finishes_with("There are 6."), cx);
    let again = [
        started(),
        ended(HelperEnd::Done),
        report("[Your helper finished.]\n\nIt left no message."),
    ];
    hear(&shell, CHAT, again, cx);
    assert_eq!(tile(&shell, cx).found, "");
    let last = lines(&shell, CHAT, cx).pop();
    assert_eq!(last, Some((TalkKind::Finished, String::new())));
}

#[gpui::test]
fn a_helper_handed_to_another_provider_shows_its_new_agent_and_model(cx: &mut TestAppContext) {
    let (shell, _engine, helper, cx) = with_helper(cx);
    let moved = ThreadEventBody::HandedOff {
        from: kratos_protocol::Provider::Antigravity,
        to: kratos_protocol::Provider::Claude,
        from_model: None,
        to_model: RequiredText::new("sonnet"),
    };
    hear(&shell, helper, [moved], cx);
    let tile = tile(&shell, cx);
    assert_eq!(tile.agent, Provider::Claude);
    assert_eq!(
        tile.model.map(|model| model.label()),
        Some("Sonnet 5.6".into())
    );
}

#[gpui::test]
fn a_helper_shows_who_made_its_model_once_that_is_known(cx: &mut TestAppContext) {
    let (shell, _engine, _helper, cx) = with_helper(cx);
    let icons = |cx: &mut VisualTestContext| {
        let tile = tile(&shell, cx).icon();
        let asked = shell.update(cx, |shell, _| {
            let chat = shell.thread_mut(CHAT).expect("the chat");
            match &chat.last_turn().expect("a turn").live.parts[0] {
                Part::Talk(talk) => talk.icon(),
                other => panic!("{other:?} is no talk"),
            }
        });
        (tile, asked)
    };
    let known = |model| ThreadEventBody::HelperModelKnown {
        helper_id: id(),
        model: RequiredText::new(model).expect("a model"),
    };
    let antigravity = ModelIcon::Harness(Provider::Antigravity);
    assert_eq!(icons(cx), (antigravity, antigravity));
    hear(&shell, CHAT, [known("claude-opus-5-5")], cx);
    let claude = ModelIcon::Maker(Maker::Claude);
    assert_eq!(icons(cx), (claude, claude));
    let tile = tile(&shell, cx);
    assert_eq!(tile.agent, Provider::Antigravity);
    let label = tile.model.map(|model| model.label());
    assert_eq!(label, Some("Opus 5.5".into()));
}

fn beside_an_open_panel(
    cx: &mut TestAppContext,
) -> (Entity<Shell>, FakeEngine, ThreadId, &mut VisualTestContext) {
    let (shell, engine, helper, cx) = with_helper(cx);
    begins_a_turn(&shell, helper, cx);
    shell.update(cx, |shell, cx| {
        shell.show_tab(PanelTab::Files);
        cx.notify();
    });
    settle(cx);
    (shell, engine, helper, cx)
}

fn is_steering(shell: &Entity<Shell>, helper: ThreadId, cx: &mut VisualTestContext) -> bool {
    shell.update_in(cx, |shell, window, cx| {
        shell.chat_in_panel().map(|chat| chat.id) == Some(helper)
            && shell.side_reply.focus_handle(cx).is_focused(window)
    })
}

#[gpui::test]
fn a_click_on_the_helper_bar_opens_the_helper_ready_for_your_words(cx: &mut TestAppContext) {
    let (shell, _engine, helper, cx) = beside_an_open_panel(cx);
    let bar = cx.debug_bounds("helper-bar").expect("the helper works");
    let panel = cx.debug_bounds("side-panel").expect("the panel");
    assert_eq!(bar.bottom(), panel.bottom(), "it is the panel's last line");
    assert_eq!(bar.size.width, panel.size.width);
    for gone in ["helper-bar-show", "helper-bar-follow", "helper-bar-allow"] {
        assert!(!has(gone, cx), "{gone} is no button here");
    }
    assert!(!has("helper-bar-needs-you", cx), "it only works");
    click("helper-bar", cx);
    shell.read_with(cx, |shell, _| {
        assert!(shell.panes.panel.shows(PanelTab::Helper(id())));
    });
    assert!(is_steering(&shell, helper, cx));
    assert!(!has("helper-bar", cx), "you are looking at that helper");
    cx.simulate_input("Look at the tabs too");
    cx.simulate_keystrokes("enter");
    settle(cx);
    shell.read_with(cx, |shell, _| {
        let helper = shell.thread(helper).expect("the helper");
        let (words, _) = &helper.reply_mode.queued()[0];
        assert_eq!(words, "Look at the tabs too");
        let chat = shell.thread(CHAT).expect("the chat");
        assert!(chat.reply_mode.queued().is_empty(), "the helper hears it");
    });

    shell.update(cx, |shell, cx| {
        shell.show_tab(PanelTab::Files);
        cx.notify();
    });
    settle(cx);
    assert!(has("helper-bar", cx), "it is back once you look elsewhere");
}

#[gpui::test]
fn the_helper_bar_allows_in_place_and_opens_from_anywhere_else(cx: &mut TestAppContext) {
    let (shell, engine, helper, cx) = beside_an_open_panel(cx);
    hear(&shell, helper, [asks_to_run("cargo publish")], cx);
    assert!(has("helper-bar-needs-you", cx));
    click("helper-bar-allow", cx);
    wait_until(&shell, cx, |_| {
        !engine.sent_to("/api/approvals/a1").is_empty()
    });
    shell.read_with(cx, |shell, _| {
        let panel = &shell.panes.panel;
        assert!(!panel.has(&PanelTab::Helper(id())), "nothing else opened");
    });
    click("helper-bar", cx);
    assert!(has("approval-box", cx) && is_steering(&shell, helper, cx));
}

#[gpui::test]
fn a_helper_that_ended_leaves_the_bar(cx: &mut TestAppContext) {
    let (shell, _engine, _helper, cx) = beside_an_open_panel(cx);
    assert!(has("helper-bar", cx));
    hear(&shell, CHAT, [ended(HelperEnd::Done)], cx);
    assert!(!has("helper-bar", cx));
}

#[gpui::test]
fn a_helper_tile_is_ready_for_your_words_even_before_its_chat_is_read(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    shell.update(cx, |shell, cx| {
        shell.apply_live_events(CHAT, vec![sample_event(started())], cx);
        cx.notify();
    });
    shell.update_in(cx, |shell, window, cx| {
        assert!(shell.helper_chat(&id()).is_none(), "it is still being read");
        shell.show_helpers(PanelTab::Helper(id()), window, cx);
    });
    wait_until(&shell, cx, |shell| helper_thread(shell).is_some());
    let helper = shell.read_with(cx, |shell, _| helper_thread(shell).expect("its chat"));
    assert!(is_steering(&shell, helper, cx));
}

const STOP_HELPER: &str = "/api/threads/h/stop";
const STOP_CHAT: &str = "/api/threads/t/stop";

fn point_at(name: &'static str, cx: &mut VisualTestContext) {
    let place = cx.debug_bounds(name).expect("it is drawn");
    cx.simulate_mouse_move(place.center(), None, Modifiers::none());
    settle(cx);
}

fn only_the_helper_stopped(shell: &Entity<Shell>, engine: &FakeEngine, cx: &mut VisualTestContext) {
    wait_until(shell, cx, |_| engine.heard("POST", STOP_HELPER) == 1);
    assert_eq!(engine.heard("POST", STOP_CHAT), 0);
    shell.read_with(cx, |shell, _| {
        assert!(shell.thread(CHAT).expect("the chat").is_busy());
    });
}

#[gpui::test]
fn stop_on_a_column_stops_only_that_helper(cx: &mut TestAppContext) {
    let (shell, engine, helper, cx) = with_helper(cx);
    begins_a_turn(&shell, helper, cx);
    click("helper-stop-h", cx);
    assert_eq!(
        engine.heard("POST", STOP_HELPER),
        0,
        "it waits for a pointer"
    );
    shell.update(cx, |shell, cx| {
        shell.toggle_panel();
        cx.notify();
    });
    settle(cx);
    point_at("helper-h", cx);
    click("helper-stop-h", cx);
    only_the_helper_stopped(&shell, &engine, cx);
    shell.read_with(cx, |shell, _| {
        assert!(!shell.panes.dock.is_panel_open(), "nothing else opened");
    });
    hear(&shell, CHAT, [ended(HelperEnd::Stopped)], cx);
    assert!(!has("helper-stop-h", cx), "it is over");
}

#[gpui::test]
fn a_helper_can_be_stopped_before_its_chat_is_read(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    engine.answer("/api/threads/h", 503, &json!({ "error": "try again" }));
    shell.update(cx, |shell, _| {
        let chat = shell.thread_mut(CHAT).expect("the chat");
        chat.helper_runs_on(&id(), Provider::Antigravity);
    });
    hear(&shell, CHAT, [started()], cx);
    point_at("helper-h", cx);
    shell.read_with(cx, |shell, _| assert!(shell.helper_chat(&id()).is_none()));
    click("helper-stop-h", cx);
    only_the_helper_stopped(&shell, &engine, cx);
}

#[gpui::test]
fn a_helper_inside_the_agent_offers_no_stop(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    engine.answer("/api/threads/h", 404, &json!({ "error": "no such thread" }));
    hear(&shell, CHAT, [started()], cx);
    wait_until(&shell, cx, |_| engine.heard("GET", "/api/threads/h") >= 1);
    point_at("helper-h", cx);
    assert!(!has("helper-stop-h", cx));
    for (view, shown, button) in [
        (PanelTab::Helper(id()), "helper-talk", "helper-panel-stop"),
        (PanelTab::Helpers, "helper-row-h", "helper-row-stop-h"),
    ] {
        shell.update_in(cx, |shell, window, cx| {
            shell.show_helpers(view, window, cx);
        });
        settle(cx);
        assert!(has(shown, cx) && !has(button, cx), "{button}");
    }
    shell.update(cx, |shell, cx| shell.stop_helper(&id(), cx));
    settle(cx);
    assert_eq!(engine.heard("POST", STOP_HELPER), 0);
}

fn shows_quota(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    let agy = Provider::Antigravity;
    let limit = |period: &str| Limit {
        group: Group::Named("Claude Models".to_owned()),
        period: period.to_owned(),
        used: 0.2,
        resets_at: None,
    };
    let plan = Subscription {
        provider: agy,
        plan: "Pro".into(),
        blocked: false,
        limits: vec![limit("5-hour"), limit("Weekly")],
    };
    shell.update(cx, |shell, cx| {
        shell.show_usage(vec![plan], cx);
        let chat = shell.thread_mut(CHAT).expect("the chat");
        chat.defaults.model = agy.model_known_as("claude-opus-5-5");
        cx.notify();
    });
    settle(cx);
}

#[gpui::test]
fn the_deck_tucks_under_the_box_and_covers_no_limits(cx: &mut TestAppContext) {
    let (shell, _engine, helper, cx) = with_helper(cx);
    shows_quota(&shell, cx);
    let assert_stacked = |names: &[&'static str], cx: &mut VisualTestContext| {
        let places: Vec<_> = names
            .iter()
            .map(|name| cx.debug_bounds(name).expect(name))
            .collect();
        for (pair, names) in places.windows(2).zip(names.windows(2)) {
            assert!(pair[0].bottom() <= pair[1].top(), "{names:?}: {pair:?}");
        }
        let deck = cx.debug_bounds("helper-deck").expect("the deck");
        let seam = cx.debug_bounds("helper-counts").expect("its seam");
        let reply_box = cx.debug_bounds("reply-box").expect("the box");
        assert_eq!(deck.bottom() - reply_box.top(), px(16.), "it is tucked");
        assert!(seam.bottom() <= reply_box.top(), "its words stay in sight");
    };
    let strips = ["composer-quota-strip", "context-hairline", "helper-deck"];
    assert_stacked(&strips, cx);

    let native = ThreadEventBody::HelperStarted {
        helper: Helper {
            id: HelperId::new("n".to_owned()),
            name: RequiredText::new("Tabs").expect("a name"),
            launched_by: None,
        },
    };
    hear(&shell, CHAT, [native], cx);
    begins_a_turn(&shell, helper, cx);
    hear(&shell, helper, [asks_to_run("cargo publish")], cx);
    let [quota, context, deck] = strips;
    assert_stacked(&[quota, context, "helper-h", deck], cx);
}

#[gpui::test]
fn stop_in_the_side_panel_stops_only_that_helper(cx: &mut TestAppContext) {
    for (view, button) in [
        (PanelTab::Helper(id()), "helper-panel-stop"),
        (PanelTab::Helpers, "helper-row-stop-h"),
    ] {
        let (shell, engine, helper, cx) = with_helper(cx);
        begins_a_turn(&shell, helper, cx);
        shell.update_in(cx, |shell, window, cx| {
            shell.show_helpers(view.clone(), window, cx);
        });
        settle(cx);
        click(button, cx);
        only_the_helper_stopped(&shell, &engine, cx);
        shell.read_with(cx, |shell, _| {
            assert!(
                shell.panes.panel.shows(view.clone()),
                "it stays where it was"
            );
        });
        hear(&shell, CHAT, [ended(HelperEnd::Stopped)], cx);
        assert!(!has(button, cx), "it is over");
    }
}

#[gpui::test]
fn a_finished_helper_leaves_a_receipt_in_one_line(cx: &mut TestAppContext) {
    let (shell, _engine, _helper, cx) = with_helper(cx);
    let edits = ThreadEventBody::HelperStep {
        helper_id: id(),
        item: AgentItem::FileChanges {
            id: "e".into(),
            status: ItemStatus::Completed,
            changes: vec![FileChange {
                path: "panes.rs".into(),
                kind: FileChangeKind::Update { move_path: None },
                diff: CappedText::new("@@ -1,1 +1,2 @@\n-old\n+new\n+more\n", 4096),
            }],
        },
        reason: None,
    };
    hear(&shell, CHAT, [edits], cx);
    assert_eq!(tile(&shell, cx).telemetry.steps, 1);
    hear(
        &shell,
        CHAT,
        finishes_with("There are 6.\n\nAll in panes.rs."),
        cx,
    );
    let receipt = shell.update(cx, |shell, _| {
        let turn = shell.thread_mut(CHAT).and_then(|chat| chat.last_turn());
        match turn.expect("a turn").live.parts.last() {
            Some(Part::Talk(talk)) => talk.receipt,
            other => panic!("{other:?} is no talk"),
        }
    });
    let edited = Lines::Counted {
        added: 2,
        removed: 1,
    };
    assert_eq!(receipt.edited, edited);
    assert!(receipt.took.is_some());
    shell.update(cx, |shell, cx| {
        let chat = shell.thread(CHAT).expect("the chat");
        chat.transcript.scroll_to_bottom();
        cx.notify();
    });
    settle(cx);
    assert!(has("talk-receipt-2-1", cx) && has("talk-words-2-1", cx));
    assert!(!has("talk-whole-2-1", cx));
    click("talk-2-1", cx);
    assert!(has("talk-whole-2-1", cx) && has("open-helper-2-1", cx));
}

fn used_up() -> ThreadEventBody {
    ThreadEventBody::ThreadPaused {
        reason: PauseReason::UsageLimit {
            turn_id: TurnId::new("turn".into()),
            resets_at: None,
        },
    }
}

fn continuation(state: serde_json::Value) -> serde_json::Value {
    let mut continuation = json!({
        "id": "c", "turnId": "turn", "resetsAt": null,
        "waitsOn": { "provider": "antigravity", "account": null, "limitIds": [] },
    });
    for (key, value) in state.as_object().expect("a state") {
        continuation[key] = value.clone();
    }
    continuation
}

fn goes_on(state: serde_json::Value) -> ThreadEventBody {
    let continuation = serde_json::from_value(continuation(state)).expect("a continuation");
    ThreadEventBody::ContinuationChanged { continuation }
}

fn out_of_usage(
    cx: &mut TestAppContext,
) -> (Entity<Shell>, FakeEngine, ThreadId, &mut VisualTestContext) {
    let (shell, engine, helper, cx) = with_helper(cx);
    begins_a_turn(&shell, helper, cx);
    click("helper-h", cx);
    let fails = ThreadEventBody::TurnCompleted {
        turn_id: TurnId::new("turn".into()),
        outcome: TurnOutcome::Failed {
            error: "usage limit".into(),
        },
        changes: TurnChanges::default(),
        context: None,
        thought_ms: 0,
    };
    let asks = goes_on(json!({ "state": "awaitingUser", "why": "no other builder" }));
    hear(&shell, helper, [fails, used_up(), asks], cx);
    (shell, engine, helper, cx)
}

#[gpui::test]
fn a_helper_out_of_usage_can_be_stopped(cx: &mut TestAppContext) {
    let (shell, engine, helper, cx) = out_of_usage(cx);
    let card = cx.debug_bounds("choice-card").expect("the choices");
    for choice in [
        "helper-usage-pick",
        "helper-usage-wait",
        "helper-usage-stop",
    ] {
        let choice = cx.debug_bounds(choice).expect("a choice");
        assert!(card.contains(&choice.center()));
    }
    assert!(!has("alert", cx), "it is said once");
    click("helper-usage-stop", cx);
    only_the_helper_stopped(&shell, &engine, cx);
    let interrupted = ThreadEventBody::ThreadPaused {
        reason: PauseReason::Interrupted,
    };
    hear(&shell, helper, [interrupted], cx);
    assert!(!has("choice-card", cx));
}

#[gpui::test]
fn a_helper_out_of_usage_can_wait_until_the_reset(cx: &mut TestAppContext) {
    let (shell, engine, helper, cx) = out_of_usage(cx);
    let path = "/api/continuations/c/schedule";
    let scheduled = json!({ "state": "scheduled" });
    engine.answer(path, 200, &continuation(scheduled.clone()));
    click("helper-usage-wait", cx);
    wait_until(&shell, cx, |_| engine.heard("POST", path) == 1);
    hear(&shell, helper, [goes_on(scheduled)], cx);
    click("helper-usage-wait", cx);
    assert_eq!(engine.heard("POST", path), 1, "it already waits");
}

#[gpui::test]
fn a_helper_out_of_usage_goes_on_with_the_builder_you_pick(cx: &mut TestAppContext) {
    let (shell, engine, helper, cx) = out_of_usage(cx);
    let path = "/api/threads/h/handoff";
    engine.answer(path, 200, &helper_details());
    click("helper-usage-pick", cx);
    assert!(has("models", cx));
    cx.simulate_keystrokes("enter");
    settle(cx);
    wait_until(&shell, cx, |_| engine.heard("POST", path) == 1);
    let sent = &engine.sent_to(path)[0];
    assert!(!sent.contains("antigravity"), "its limit is hit: {sent}");
    assert_eq!(engine.heard("POST", "/api/threads/t/handoff"), 0);
    shell.read_with(cx, |shell, _| {
        let chat = shell.thread(CHAT).expect("the chat");
        assert_eq!(chat.awaiting_takeover(), None, "the chat keeps its model");
        assert!(shell.thread(helper).expect("the helper").is_busy());
    });
    assert!(!has("choice-card", cx));
}

#[gpui::test]
fn a_helper_that_moved_by_itself_says_so_quietly(cx: &mut TestAppContext) {
    let (shell, _engine, helper, cx) = with_helper(cx);
    let moved = ThreadEventBody::HandedOff {
        from: kratos_protocol::Provider::Antigravity,
        to: kratos_protocol::Provider::Claude,
        from_model: RequiredText::new("claude-opus-4-6-thinking"),
        to_model: RequiredText::new("claude-opus-4-6"),
    };
    hear(&shell, helper, [moved], cx);
    shell.read_with(cx, |shell, _| {
        let chat = shell.thread(helper).expect("the helper");
        let said = chat.entries.iter().find_map(|entry| match entry {
            Entry::TookOver(takeover) => Some(takeover.headline()),
            _ => None,
        });
        assert_eq!(
            said,
            Some("Continued with Opus 4.6 on Claude after Antigravity hit its limit".into())
        );
        assert_eq!(chat.in_charge().model.subscription, Provider::Claude);
        assert_eq!(chat.awaiting_takeover(), None);
    });
}

const CODE_WRITER: &str = "/api/helper-models/code-writer";

fn shows_helper_settings(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update_in(cx, |shell, window, cx| {
        shell.settings.helpers.models = Kept::Read(HelperModels::default());
        shell.navigate_to(Place::Settings, window, cx);
    });
    settle(cx);
}

#[gpui::test]
fn settings_choose_who_writes_the_code(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    let builders = HelperModels {
        code_writer: CodeWriter::Builders,
        ..HelperModels::default()
    };
    engine.answer(CODE_WRITER, 200, &json!(builders));
    shows_helper_settings(&shell, cx);
    assert!(has("code-writer-lead-decides", cx));
    click("code-writer-builders", cx);
    wait_until(&shell, cx, |_| engine.heard("PUT", CODE_WRITER) == 1);
    assert_eq!(
        engine.sent_to(CODE_WRITER),
        [r#"{"codeWriter":"builders"}"#]
    );
    wait_until(
        &shell,
        cx,
        |shell| matches!(&shell.settings.helpers.models, Kept::Read(saved) if *saved == builders),
    );
}

#[gpui::test]
fn a_code_writer_that_was_not_saved_goes_back(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    engine.answer(CODE_WRITER, 409, &json!({ "error": "no" }));
    shows_helper_settings(&shell, cx);
    shell.update(cx, |shell, cx| {
        shell.save_code_writer(CodeWriter::Builders, cx);
        let models = &shell.settings.helpers.models;
        let shown = models.saved().map(|saved| saved.code_writer);
        assert_eq!(shown, Some(CodeWriter::Builders), "shown at once");
    });
    wait_until(&shell, cx, |shell| {
        matches!(&shell.settings.helpers.models, Kept::NotSaved { saved, .. }
            if saved.code_writer == CodeWriter::LeadDecides)
    });
}
