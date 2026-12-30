use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use kratos_protocol::{
    AgentItem, CappedText, CommandPurpose, FileChange, FileChangeKind, Helper, HelperEnd, HelperId,
    HelperMessageDirection, ItemStatus, MessageId, MessageInput, MessageOrigin, RequiredText,
    ThreadEventBody, TurnId, TurnOutcome,
};

use super::{
    Shell,
    long_thread::{open_threads, settle},
};
use crate::{
    agent::Turn,
    helpers::TalkKind,
    live::{Part, sample_event},
    side_panel::PanelTab,
    threads::Entry,
};

fn id(name: &str) -> HelperId {
    HelperId::new(name.to_owned())
}

fn started_by(launcher: Option<&str>, name: &str) -> ThreadEventBody {
    ThreadEventBody::HelperStarted {
        helper: Helper {
            id: id(name),
            name: RequiredText::new(name).expect("a name"),
            launched_by: launcher.map(id),
        },
    }
}

fn started(name: &str) -> ThreadEventBody {
    started_by(None, name)
}

fn message(name: &str, direction: HelperMessageDirection, text: &str) -> ThreadEventBody {
    ThreadEventBody::HelperMessaged {
        helper_id: id(name),
        direction,
        text: CappedText::new(text, 4096),
    }
}

fn told(name: &str, text: &str) -> ThreadEventBody {
    message(name, HelperMessageDirection::ToHelper, text)
}

fn replied(name: &str, text: &str) -> ThreadEventBody {
    message(name, HelperMessageDirection::FromHelper, text)
}

fn step(name: &str, item: AgentItem) -> ThreadEventBody {
    ThreadEventBody::HelperStep {
        helper_id: id(name),
        item,
        reason: None,
    }
}

fn uses(call: &str, tool: &str, target: Option<&str>) -> AgentItem {
    AgentItem::Other {
        id: call.into(),
        provider_type: format!("tool_use:{tool}"),
        target: target.map(str::to_owned),
    }
}

fn edits(call: &str, path: &str) -> AgentItem {
    AgentItem::FileChanges {
        id: call.into(),
        status: ItemStatus::Completed,
        changes: vec![FileChange {
            path: path.into(),
            kind: FileChangeKind::Update { move_path: None },
            diff: CappedText::new("@@ -1,1 +1,2 @@\n-old\n+new\n+more\n", 4096),
        }],
    }
}

fn runs(call: &str, command: &str) -> AgentItem {
    AgentItem::Command {
        id: call.into(),
        command: command.into(),
        purpose: CommandPurpose::Run,
        cwd: None,
        status: ItemStatus::Completed,
        output: CappedText::new("ok", 4096),
        exit_code: Some(0),
        tests: None,
    }
}

fn ended(name: &str, end: HelperEnd) -> ThreadEventBody {
    ThreadEventBody::HelperEnded {
        helper_id: id(name),
        end,
    }
}

fn failed(name: &str) -> ThreadEventBody {
    let why = "You've hit your usage limit".into();
    ended(name, HelperEnd::Failed { why })
}

fn main_step(item: AgentItem) -> ThreadEventBody {
    ThreadEventBody::ItemCompleted {
        turn_id: TurnId::new("turn".into()),
        item,
        reason: None,
    }
}

fn turn_ends() -> ThreadEventBody {
    ThreadEventBody::TurnCompleted {
        turn_id: TurnId::new("turn".into()),
        outcome: TurnOutcome::Completed,
        changes: kratos_protocol::TurnChanges::default(),
        context: None,
        thought_ms: 0,
    }
}

fn you_send(text: &str) -> ThreadEventBody {
    ThreadEventBody::MessageQueued {
        message_id: MessageId::new("m".into()),
        input: vec![MessageInput::Text {
            text: RequiredText::new(text).expect("words"),
        }],
        origin: MessageOrigin::User,
    }
}

fn hear(
    shell: &Entity<Shell>,
    events: impl IntoIterator<Item = ThreadEventBody>,
    cx: &mut VisualTestContext,
) {
    shell.update(cx, |shell, cx| {
        for event in events {
            shell.threads[0].follow(sample_event(event));
        }
        cx.notify();
    });
    settle(cx);
}

fn working(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = open_threads(cx, [2, 2]);
    shell.update(cx, |shell, cx| {
        shell.threads[0].entries.push(Entry::Agent(Turn::live()));
        cx.notify();
    });
    cx.simulate_resize(size(px(1400.), px(900.)));
    settle(cx);
    (shell, cx)
}

fn has(name: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(name).is_some()
}

fn click(name: &'static str, cx: &mut VisualTestContext) {
    let place = cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("{name} is drawn"));
    cx.simulate_click(place.center(), Modifiers::none());
    settle(cx);
}

fn talks(parts: &[Part]) -> Vec<String> {
    parts
        .iter()
        .filter_map(|part| match part {
            Part::Talk(talk) => Some(match talk.kind {
                TalkKind::Asked => format!("Asked {}: {}", talk.name, talk.text),
                TalkKind::Told => format!("Told {}: {}", talk.name, talk.text),
                TalkKind::Replied => format!("{} replied: {}", talk.name, talk.text),
                TalkKind::Wondered => format!("{} has a question: {}", talk.name, talk.text),
                TalkKind::Finished => format!("{} finished", talk.name),
                TalkKind::Failed => format!("{} failed: {}", talk.name, talk.text),
                TalkKind::Advised(_) => format!("Advice: {}", talk.text),
                TalkKind::Heard => format!("From {}: {}", talk.name, talk.text),
            }),
            Part::Reply { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn in_chat(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<String> {
    shell.update(cx, |shell, _| {
        talks(&shell.threads[0].last_turn().expect("a turn").live.parts)
    })
}

fn with_helper(shell: &Entity<Shell>, name: &str, cx: &mut VisualTestContext) -> Vec<String> {
    shell.update(cx, |shell, _| {
        let helper = shell.threads[0].helpers.get(&id(name)).expect("a helper");
        talks(&helper.turn.live.parts)
    })
}

#[gpui::test]
fn the_chat_says_what_was_asked_told_and_replied(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    let events = [
        started("Widths"),
        told("Widths", "Find every width."),
        step("Widths", uses("r", "Read", Some("panes.rs"))),
        replied("Widths", "There are 6."),
        ended("Widths", HelperEnd::Done),
        told("Widths", "Which are saved?"),
        started("Widths"),
        replied("Widths", "Only one."),
    ];
    hear(&shell, events, cx);
    assert_eq!(
        in_chat(&shell, cx),
        [
            "Asked Widths: Find every width.",
            "Widths replied: There are 6.",
            "Told Widths: Which are saved?",
            "Widths replied: Only one."
        ]
    );
    assert_eq!(
        with_helper(&shell, "Widths", cx),
        [
            "From Main agent: Find every width.",
            "There are 6.",
            "From Main agent: Which are saved?",
            "Only one."
        ]
    );
}

#[gpui::test]
fn a_helper_whose_task_is_not_sent_shows_only_its_name(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    let works = step("Widths", runs("c", "cargo test"));
    hear(
        &shell,
        [started("Widths"), works, told("Widths", "Go on.")],
        cx,
    );
    assert_eq!(
        in_chat(&shell, cx),
        ["Asked Widths: ", "Told Widths: Go on."]
    );
}

#[gpui::test]
fn a_helper_named_after_its_task_does_not_say_it_twice(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    let task = "Find the bug";
    hear(
        &shell,
        [started(task), told(task, "Find the bug in it")],
        cx,
    );
    assert!(has("talk-2-0", cx) && !has("talk-words-2-0", cx));
    hear(&shell, [told(task, "Find the bug again")], cx);
    assert!(has("talk-words-2-1", cx));
}

#[gpui::test]
fn a_helpers_own_helper_is_talked_about_in_its_side_only(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    let events = [
        started("Widths"),
        told("Widths", "Find every width."),
        started_by(Some("Widths"), "Tabs"),
        told("Tabs", "Look at the tabs."),
        replied("Tabs", "None there."),
    ];
    hear(&shell, events, cx);
    assert_eq!(in_chat(&shell, cx), ["Asked Widths: Find every width."]);
    assert_eq!(
        with_helper(&shell, "Widths", cx)[1..],
        ["Asked Tabs: Look at the tabs.", "Tabs replied: None there."]
    );
    assert_eq!(
        with_helper(&shell, "Tabs", cx)[0],
        "From Widths: Look at the tabs."
    );
    assert!(has("helper-Tabs", cx), "it still works, so it has a tile");
}

#[gpui::test]
fn the_call_that_starts_a_helper_is_not_shown_twice(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    let call = |id: &str| main_step(uses(id, "Agent", None));
    let read = main_step(uses("read", "Read", Some("a.rs")));
    hear(&shell, [call("one"), call("two"), read], cx);
    assert!(has("call-2-0", cx), "nothing else says it yet");
    hear(
        &shell,
        [started("Widths"), told("Widths", "Find them.")],
        cx,
    );
    assert!(!has("call-2-0", cx), "its message says it now");
    let last = main_step(uses("three", "Agent", None));
    let asked = ["Tabs", "Icons"].map(|name| [started(name), told(name, "Go.")]);
    hear(&shell, [last], cx);
    assert!(has("work-on-now", cx), "nothing else says it yet");
    hear(&shell, asked.into_iter().flatten(), cx);
    assert!(!has("work-on-now", cx), "its message says it now");
    assert!(!has("call-2-1", cx));
}

#[gpui::test]
fn the_live_line_names_the_helper_the_agent_waits_for(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    let words = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |shell, _| {
            let step = shell.threads[0].live_step(&shell.panes.folder);
            step.expect("the agent works").words
        })
    };
    let call = |id: &str| main_step(uses(id, "Agent", None));
    hear(
        &shell,
        [call("one"), started("Widths"), told("Widths", "Go.")],
        cx,
    );
    assert_eq!(words(cx), "Waiting for Widths");
    hear(
        &shell,
        [call("two"), started("Tabs"), told("Tabs", "Go.")],
        cx,
    );
    assert_eq!(words(cx), "Waiting for 2 helpers");
    hear(&shell, [replied("Widths", "Done.")], cx);
    assert_eq!(words(cx), "Waiting for Tabs");
}

#[gpui::test]
fn done_helpers_keep_their_tile_until_all_are_finished(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    hear(&shell, [started("Widths"), started("Tabs")], cx);
    hear(&shell, [ended("Widths", HelperEnd::Done)], cx);
    assert!(has("helper-Widths", cx) && has("helper-Tabs", cx));
    hear(&shell, [ended("Tabs", HelperEnd::Done)], cx);
    assert!(!has("helper-tiles", cx), "all done, so they go away");
    hear(&shell, [started("Icons")], cx);
    assert!(has("helper-Icons", cx));
    assert!(!has("helper-Widths", cx), "earlier helpers stay away");
}

#[gpui::test]
fn only_the_helper_that_failed_stays_until_you_write_again(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    hear(&shell, [started("Widths"), started("Tabs")], cx);
    hear(
        &shell,
        [failed("Tabs"), ended("Widths", HelperEnd::Done)],
        cx,
    );
    assert!(has("helper-Tabs", cx) && !has("helper-Widths", cx));
    let tile = cx.debug_bounds("helper-Tabs").expect("the tile");
    let bar = cx.debug_bounds("reply-field").expect("the message box");
    assert!(tile.size.width < bar.size.width / 2.5, "one third wide");
    hear(&shell, [turn_ends()], cx);
    assert!(has("helper-Tabs", cx));
    hear(&shell, [you_send("Try again")], cx);
    assert!(!has("helper-tiles", cx));
}

#[gpui::test]
fn a_helper_given_more_work_goes_back_to_its_own_tile(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    let events = [
        started("Widths"),
        started("Tabs"),
        ended("Widths", HelperEnd::Done),
        started("Widths"),
        ended("Tabs", HelperEnd::Done),
    ];
    hear(&shell, events, cx);
    let tiles = shell.read_with(cx, |shell, _| {
        let tiles = shell.threads[0]
            .helpers
            .above_message_box(&shell.panes.folder);
        tiles.into_iter().map(|tile| tile.name).collect::<Vec<_>>()
    });
    assert_eq!(tiles, ["Widths", "Tabs"]);
}

#[gpui::test]
fn a_helper_can_work_and_reply_after_the_turn_ended(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    hear(
        &shell,
        [started("Widths"), told("Widths", "Go."), turn_ends()],
        cx,
    );
    assert!(has("helper-Widths", cx) && !has("live-line", cx));
    hear(&shell, [replied("Widths", "Found 6.")], cx);
    assert_eq!(
        in_chat(&shell, cx),
        ["Asked Widths: Go.", "Widths replied: Found 6."]
    );
    assert!(has("talk-2-1", cx));
}

#[gpui::test]
fn ten_helpers_take_two_rows_and_the_rest_opens_the_list(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    let names = ["a", "b", "c", "d", "e", "f"];
    hear(&shell, names.map(started), cx);
    assert!(has("helper-f", cx) && !has("helpers-rest", cx), "six fit");
    hear(&shell, ["g", "h", "i", "j"].map(started), cx);
    hear(&shell, [failed("j"), ended("a", HelperEnd::Done)], cx);
    assert!(has("helper-j", cx), "the one that failed comes first");
    assert!(!has("helper-a", cx), "the one that is done comes last");
    let tiles = cx.debug_bounds("helper-tiles").expect("the tiles");
    assert!(tiles.size.height < px(80.), "{tiles:?}");
    click("helpers-rest", cx);
    assert!(has("helper-list", cx) && has("helper-row-a", cx));
    click("helper-row-a", cx);
    assert!(has("helper-talk", cx) && !has("helper-list", cx));
    click("all-helpers", cx);
    assert!(has("helper-list", cx));
    assert!(!has("close-panel", cx), "tabs close, not the panel");
    click("close-panel-helpers", cx);
    click("close-panel-helper-a", cx);
    shell.read_with(cx, |shell, _| {
        assert!(!shell.panes.dock.is_panel_open());
    });
}

#[gpui::test]
fn the_side_panel_goes_back_to_its_tabs(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    hear(&shell, [started("Widths")], cx);
    click("helper-Widths", cx);
    assert!(has("helper-talk", cx) && !has("panel-changes", cx));
    shell.update(cx, |shell, cx| {
        shell.show_tab(PanelTab::Files);
        cx.notify();
    });
    settle(cx);
    assert!(has("panel-files", cx) && !has("helper-talk", cx));
    assert!(has("panel-helper-Widths", cx) && !has("panel-changes", cx));
    shell.update_in(cx, |shell, window, cx| {
        shell.show_helpers(PanelTab::Helper(id("Widths")), window, cx);
        shell.toggle_panel();
        shell.toggle_panel();
    });
    settle(cx);
    assert!(
        has("helper-talk", cx) && has("panel-files", cx),
        "the active helper and the other tabs survive toggling"
    );
    click("close-panel-helper-Widths", cx);
    assert!(has("panel-files", cx) && !has("helper-talk", cx));
}

#[gpui::test]
fn tiles_get_small_when_there_is_little_room(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    let reads = step("Widths", uses("r", "Read", Some("panes.rs")));
    hear(&shell, [started("Widths"), reads], cx);
    let height = |cx: &mut VisualTestContext| {
        let tile = cx.debug_bounds("helper-Widths").expect("the tile");
        f32::from(tile.size.height)
    };
    assert!(height(cx) > 60.);
    cx.simulate_resize(size(px(1400.), px(600.)));
    settle(cx);
    assert!(height(cx) < 34. && has("helper-says", cx));
    cx.simulate_resize(size(px(700.), px(900.)));
    settle(cx);
    assert!(height(cx) < 34. && !has("helper-says", cx), "only its name");
    cx.simulate_resize(size(px(1400.), px(900.)));
    settle(cx);
    click("helper-Widths", cx);
    assert!(height(cx) < 34., "the side panel is open");
}

#[gpui::test]
fn a_tile_says_the_file_name_and_the_full_reason(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    let doing = |cx: &mut VisualTestContext| {
        shell.read_with(cx, |shell, _| {
            let words = shell.threads[0].helpers.all(&shell.panes.folder)[0]
                .words
                .clone();
            (words.now, words.target)
        })
    };
    let reads = uses("r", "Read", Some("src/shell/panes.rs"));
    hear(&shell, [started("Widths"), step("Widths", reads)], cx);
    assert_eq!(doing(cx), ("Reading panes.rs".into(), "panes.rs".into()));
    let because = ThreadEventBody::HelperStep {
        helper_id: id("Widths"),
        item: runs("c", "cargo test"),
        reason: Some("Run the tests".into()),
    };
    hear(&shell, [because], cx);
    assert_eq!(doing(cx).0, "Run the tests");
}

#[gpui::test]
fn tiles_fold_behind_the_message_box_while_you_are_asked(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    let works = [
        started("Widths"),
        started("Sidebar"),
        step("Sidebar", edits("e", "sidebar.rs")),
    ];
    hear(&shell, works, cx);
    let approval = crate::approval_box::sample_command("git push");
    hear(
        &shell,
        [ThreadEventBody::ApprovalRequested { approval }],
        cx,
    );
    assert!(!has("helper-tiles", cx) && has("helpers-tucked", cx));
    let ends = ["Widths", "Sidebar"].map(|name| ended(name, HelperEnd::Done));
    hear(&shell, ends, cx);
    assert!(!has("helpers-tucked", cx), "no helper works any more");
}

fn see_the_end(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| {
        let chat = shell.thread(0).expect("the chat");
        chat.transcript.scroll_to_bottom();
        cx.notify();
    });
    settle(cx);
}

#[gpui::test]
fn the_live_line_says_thinking_once_an_opened_message_pushes_the_note_away(
    cx: &mut TestAppContext,
) {
    let (shell, cx) = working(cx);
    let asked = told("Widths", "Find them.\n\nAll of them.");
    hear(&shell, [started("Widths"), asked], cx);
    assert!(has("thinking", cx) && !has("live-words", cx));
    click("talk-2-0", cx);
    crate::motion::let_a_beat_pass(cx);
    assert!(has("live-words", cx), "the note is below the view");
    see_the_end(&shell, cx);
    crate::motion::let_a_beat_pass(cx);
    assert!(has("thinking", cx) && !has("live-words", cx));
}

#[gpui::test]
fn a_line_opens_its_whole_message_and_the_helper(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    hear(
        &shell,
        [
            started("Widths"),
            told("Widths", "Find them.\n\nAll of them."),
        ],
        cx,
    );
    assert!(has("talk-words-2-0", cx) && !has("talk-whole-2-0", cx));
    click("talk-2-0", cx);
    assert!(!has("talk-words-2-0", cx) && has("talk-whole-2-0", cx));
    see_the_end(&shell, cx);
    let link = cx.debug_bounds("open-helper-2-0").expect("the link");
    let line = cx.debug_bounds("live-line").expect("the live line");
    assert!(link.bottom() < line.top(), "{link:?} is in view");
    click("open-helper-2-0", cx);
    assert!(has("helper-talk", cx));
    click("talk-2-0", cx);
    assert!(!has("talk-whole-2-0", cx));
}
