use gpui::{Entity, TestAppContext, VisualTestContext};
use kratos_api_client::Followed;
use kratos_protocol::{
    AgentItem, CappedText, CommandPurpose, ItemStatus, LiveUpdate, MessageId, MessageInput,
    MessageOrigin, RequiredText, TestProof, TestRunEnd, TestRunId, ThreadEventBody, TurnId,
    UnclearResult, WorkProof,
};
use serde_json::json;

use super::{
    Shell,
    keeping_focus::tests::{assert_keyboard_works, assert_shortcuts_work},
    long_thread::settle,
    own_helpers::{CHAT, begins_a_turn, click, has, hear, wait_until, with_engine},
};
use crate::{
    live::End,
    proof::samples::{proof_with, run_of},
    settings_page::Section,
    side_panel::PanelTab,
    test_runs::samples::started,
    threads::{Entry, Place, ProjectPlace, ThreadId, WorkspaceTarget},
};

const TESTS: &str = "/api/threads/t/tests";
const LINE: &str = "proof-line-3";

fn turn() -> TurnId {
    TurnId::new("turn".into())
}

fn proven(tests: TestProof) -> ThreadEventBody {
    ThreadEventBody::WorkProven {
        proof: WorkProof {
            turn_id: turn(),
            ..proof_with(tests)
        },
    }
}

fn not_run() -> TestProof {
    TestProof::NotRun {
        command: "cargo test".into(),
    }
}

fn see(shell: &Entity<Shell>, updates: Vec<LiveUpdate>, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| {
        let batch = updates.into_iter().map(Followed::Live).collect();
        shell.apply_live_events(CHAT, batch, cx);
        cx.notify();
    });
    settle(cx);
}

fn finished_work(
    shell: &Entity<Shell>,
    chat: ThreadId,
    tests: TestProof,
    cx: &mut VisualTestContext,
) {
    begins_a_turn(shell, chat, cx);
    shell.update(cx, |shell, _| {
        let thread = shell.thread_mut(chat).expect("the chat");
        thread.last_turn().expect("a turn").live.end = Some(End::Done);
    });
    hear(shell, chat, [proven(tests)], cx);
}

fn run_starts(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    see(
        shell,
        vec![
            LiveUpdate::TestsStarted {
                run: started("run-1"),
            },
            LiveUpdate::TestOutput {
                run_id: TestRunId::new("run-1".into()),
                delta: "test a ... ok\ntest b ... FAILED\n".into(),
            },
        ],
        cx,
    );
}

fn run_ends(shell: &Entity<Shell>, end: TestRunEnd, cx: &mut VisualTestContext) {
    let run_id = TestRunId::new("run-1".into());
    see(shell, vec![LiveUpdate::TestsEnded { run_id, end }], cx);
}

fn agent_runs(id: &str, command: &str) -> LiveUpdate {
    LiveUpdate::ItemStarted {
        turn_id: turn(),
        item: AgentItem::Command {
            id: id.into(),
            command: command.into(),
            cwd: None,
            tests: None,
            purpose: CommandPurpose::Run,
            status: ItemStatus::InProgress,
            exit_code: None,
            output: CappedText::new("", 4096),
        },
        reason: None,
    }
}

#[gpui::test]
fn the_line_opens_and_a_file_leads_to_its_change(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    let run = run_of("cargo test", 178, 0);
    finished_work(&shell, CHAT, TestProof::Passed { run }, cx);
    assert!(has(LINE, cx) && !has("proof-open-3", cx) && !has("run-tests", cx));
    click(LINE, cx);
    assert!(has("proof-open-3", cx) && !has("test-output-text", cx));
    click("test-output", cx);
    assert!(has("test-output-text", cx));
    click("proof-file-src/split.rs", cx);
    shell.read_with(cx, |shell, _| {
        assert!(shell.panes.dock.is_panel_open());
        assert!(
            shell.panes.panel.shows(PanelTab::File {
                path: "src/split.rs".into(),
                kept: crate::side_panel::FileKeep::Preview
            }),
            "no git here"
        );
        let file = &shell.panes.files.get("src/split.rs").expect("a file").view;
        assert_eq!(file.path, "src/split.rs");
    });
}

fn writes_files_then_tests() -> String {
    let file = format!("@'\n{}'@ | Set-Content a.py\n", "x = 1\n".repeat(40));
    let run = format!("python -m unittest {}", "tests.some_long_name ".repeat(40));
    format!("{file}{file}{run}\necho one\necho two\necho three")
}

fn height(selector: &'static str, cx: &mut VisualTestContext) -> gpui::Pixels {
    let bounds = cx.debug_bounds(selector);
    let bounds = bounds.unwrap_or_else(|| panic!("{selector} is drawn"));
    bounds.size.height
}

fn heights_of_the_line(tests: TestProof, cx: &mut TestAppContext) -> [gpui::Pixels; 2] {
    let (shell, _engine, cx) = with_engine(cx);
    finished_work(&shell, CHAT, tests, cx);
    let line = height("proof-3", cx);
    click(LINE, cx);
    [line, height("proof-command", cx)]
}

#[gpui::test]
fn a_command_of_many_lines_keeps_the_test_line_to_one_row(cx: &mut TestAppContext) {
    let passed = |command: &str| TestProof::Passed {
        run: run_of(command, 178, 0),
    };
    let asked = |command: &str| TestProof::CannotTell {
        run: run_of(command, 0, 0),
        why: UnclearResult::MayNotBeATest,
    };
    let long = writes_files_then_tests();
    for tests in [passed as fn(&str) -> TestProof, asked] {
        let [one_row, one_step] = heights_of_the_line(tests("cargo test"), cx);
        let [line, steps] = heights_of_the_line(tests(&long), cx);
        assert_eq!(line, one_row);
        assert!(steps <= one_step * 3., "{steps:?} for three lines");
    }
}

#[gpui::test]
fn a_command_of_many_lines_keeps_the_running_row_and_run_button_low(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    let command = writes_files_then_tests();
    finished_work(
        &shell,
        CHAT,
        TestProof::NotRun {
            command: command.clone(),
        },
        cx,
    );
    assert!(height("run-tests", cx) <= gpui::px(36.));
    let run = kratos_protocol::RunningTests {
        command,
        ..started("run-1")
    };
    see(&shell, vec![LiveUpdate::TestsStarted { run }], cx);
    let words = shell.read_with(cx, |shell, _| {
        shell.thread(CHAT).expect("the chat").running_tests()[0]
            .command
            .clone()
    });
    assert!(
        !words.contains('\n') && words.starts_with("python"),
        "{words}"
    );
    assert!(height("test-row", cx) <= gpui::px(40.));
}

#[gpui::test]
fn a_projects_command_of_many_lines_stays_on_its_row(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    let command = writes_files_then_tests();
    projects(&engine, &json!({ "from": "user", "command": command }));
    shell.update_in(cx, |shell, window, cx| shell.show_projects(window, cx));
    for _ in 0..200 {
        settle(cx);
        if has("project-0", cx) {
            break;
        }
    }
    assert!(height("project-command", cx) <= gpui::px(24.));
}

#[gpui::test]
fn a_stop_that_fails_says_so_until_you_try_again(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    finished_work(&shell, CHAT, not_run(), cx);
    run_starts(&shell, cx);
    engine.answer(TESTS, 500, &json!({ "error": "The disk is full" }));
    click("stop-tests", cx);
    let why = |shell: &Shell| {
        let runs = shell.thread(CHAT).expect("the chat").running_tests();
        runs[0].why_not_stopped.clone()
    };
    wait_until(&shell, cx, |shell| why(shell).is_some());
    assert_eq!(
        shell.read_with(cx, |shell, _| why(shell)).as_deref(),
        Some("The disk is full")
    );
    assert!(has("tests-not-stopped", cx) && has("stop-tests", cx));
    engine.answer(TESTS, 200, &json!(null));
    click("stop-tests", cx);
    wait_until(&shell, cx, |_| engine.heard("DELETE", TESTS) == 2);
    assert!(!has("tests-not-stopped", cx));
}

#[gpui::test]
fn the_running_card_scrolls_instead_of_growing_over_the_chat(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    begins_a_turn(&shell, CHAT, cx);
    for id in ["c1", "c2", "c3"] {
        let delta = (0..60).map(|at| format!("test case_{at} ... FAILED\n"));
        let output = LiveUpdate::OutputDelta {
            turn_id: turn(),
            item_id: id.into(),
            delta: delta.collect(),
        };
        see(&shell, vec![agent_runs(id, "cargo test"), output], cx);
    }
    click("open-tests", cx);
    for command in ["test-command-2", "test-command-1", "test-command-0"] {
        click(command, cx);
    }
    let details = cx.debug_bounds("test-details").expect("the details");
    assert!(details.size.height <= gpui::px(320.), "{details:?}");
    let card = cx.debug_bounds("test-row").expect("the card");
    assert!(card.size.height <= gpui::px(360.), "{card:?}");
}

#[gpui::test]
fn clearing_your_command_shows_the_one_kratos_found(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    projects(&engine, &json!({ "from": "user", "command": "make old" }));
    shell.update_in(cx, |shell, window, cx| shell.show_projects(window, cx));
    for _ in 0..200 {
        settle(cx);
        if has("project-0", cx) {
            break;
        }
    }
    click("project-0", cx);
    projects(
        &engine,
        &json!({ "from": "project", "command": "cargo test" }),
    );
    shell.update_in(cx, |shell, window, cx| {
        let input = shell.settings.test_command.clone();
        input.update(cx, |input, cx| input.set_value("", window, cx));
    });
    click("project-test-command", cx);
    cx.simulate_keystrokes("enter");
    wait_until(&shell, cx, |_| {
        engine.heard("PUT", "/api/workspaces/w/tests") == 1
    });
    settle(cx);
    shell.read_with(cx, |shell, cx| {
        let shown = shell.settings.test_command.read(cx).value();
        assert_eq!(shown, "cargo test");
    });
}

#[gpui::test]
fn opening_settings_again_never_saves_an_old_test_command(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    let open_settings = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(Place::Thread(CHAT), window, cx);
            shell.show_projects(window, cx);
        });
        for _ in 0..200 {
            settle(cx);
            std::thread::sleep(std::time::Duration::from_millis(2));
            if has("project-0", cx) && !has("project-test-command", cx) {
                break;
            }
        }
    };
    projects(&engine, &json!({ "from": "user", "command": "make old" }));
    open_settings(cx);
    click("project-0", cx);
    projects(&engine, &json!({ "from": "user", "command": "make new" }));
    let reads = engine.heard("GET", "/api/project-tests");
    open_settings(cx);
    wait_until(&shell, cx, |_| {
        engine.heard("GET", "/api/project-tests") > reads
    });
    settle(cx);
    click("project-0", cx);
    click("project-0", cx);
    settle(cx);
    assert_eq!(engine.heard("PUT", "/api/workspaces/w/tests"), 0);
    click("project-0", cx);
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.settings.test_command.read(cx).value(), "make new");
    });
}

#[gpui::test]
fn run_starts_the_named_command_and_stop_goes_back_to_the_line_before(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    finished_work(&shell, CHAT, not_run(), cx);
    assert!(!has("test-row", cx));
    let before = engine.sent_to(TESTS).len();
    let reply = serde_json::to_value(started("run-1")).expect("a run");
    engine.answer(TESTS, 200, &reply);
    click("run-tests", cx);
    wait_until(&shell, cx, |shell| {
        shell.thread(CHAT).expect("the chat").running_tests().len() == 1
    });
    assert!(engine.sent_to(TESTS)[before].contains(r#""command":"cargo test""#));
    run_starts(&shell, cx);
    assert!(has("test-row", cx) && has(LINE, cx) && !has("run-tests", cx));
    assert!(has("tests-failed-so-far", cx) && !has("test-output-text", cx));
    click("open-tests", cx);
    assert!(has("test-output-text", cx) && has("names-failed-so-far", cx));
    assert_eq!(engine.heard("DELETE", TESTS), 0);
    click("stop-tests", cx);
    wait_until(&shell, cx, |_| engine.heard("DELETE", TESTS) == 1);
    run_ends(&shell, TestRunEnd::Stopped, cx);
    assert!(!has("test-row", cx) && has("run-tests", cx));
    assert!(!has("proof-problem-3", cx));
    assert_keyboard_works(&shell, "Stop", cx);
    assert_shortcuts_work(&shell, "Stop", cx);
}

#[gpui::test]
fn tests_that_cannot_start_say_why_under_the_line(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    finished_work(&shell, CHAT, not_run(), cx);
    let why = "Tests are already running in this chat";
    engine.answer(TESTS, 409, &json!({ "error": why }));
    click("run-tests", cx);
    wait_until(&shell, cx, |shell| {
        let tests = &shell.thread(CHAT).expect("the chat").tests;
        tests.why_no_result().is_some_and(|said| said == why)
    });
    assert!(has("proof-problem-3", cx) && has("run-tests", cx));
}

#[gpui::test]
fn the_agents_tests_share_one_row_without_stop(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    begins_a_turn(&shell, CHAT, cx);
    see(&shell, vec![agent_runs("c0", "cargo build")], cx);
    assert!(!has("test-row", cx), "a build is no test");
    see(&shell, vec![agent_runs("c1", "cargo test")], cx);
    let output = LiveUpdate::OutputDelta {
        turn_id: turn(),
        item_id: "c1".into(),
        delta: "test a ... ok\n".into(),
    };
    see(&shell, vec![output], cx);
    assert!(has("test-row", cx) && !has("stop-tests", cx));
    see(&shell, vec![agent_runs("c2", "npm test")], cx);
    let runs = shell.read_with(cx, |shell, _| {
        shell.thread(CHAT).expect("the chat").running_tests()
    });
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].counts.passed, 1);
    click("open-tests", cx);
    assert!(has("test-command-0", cx) && has("test-command-1", cx));
    click("test-command-0", cx);
    assert!(has("test-output-text", cx));
}

#[gpui::test]
fn a_project_without_tests_says_so_once_and_leads_to_settings(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    shell.update(cx, |shell, _| {
        for chat in [CHAT, 1] {
            shell.thread_mut(chat).expect("a chat").workspace = WorkspaceTarget::Project {
                name: "kratos".into(),
                folder: "C:/kratos".into(),
                place: ProjectPlace::LocalCheckout,
            };
        }
    });
    finished_work(&shell, CHAT, TestProof::NoneInProject, cx);
    assert!(has(LINE, cx) && has("set-test-command", cx));
    shell.update(cx, |shell, _| {
        let thread = shell.thread_mut(1).expect("the other chat");
        let mut turn = crate::agent::Turn::live();
        turn.live.turn = Some(TurnId::new("later".into()));
        turn.live.end = Some(End::Done);
        thread.entries.push(Entry::Agent(turn));
    });
    let mut later = proof_with(TestProof::NoneInProject);
    later.turn_id = TurnId::new("later".into());
    hear(
        &shell,
        1,
        [ThreadEventBody::WorkProven { proof: later }],
        cx,
    );
    shell.update_in(cx, |shell, window, cx| {
        shell.navigate_to(Place::Thread(1), window, cx);
    });
    settle(cx);
    assert!(!has(LINE, cx), "said once for the whole project");
    shell.update_in(cx, |shell, window, cx| {
        shell.navigate_to(Place::Thread(CHAT), window, cx);
    });
    settle(cx);
    click("set-test-command", cx);
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.place(), Place::Settings);
        assert_eq!(shell.settings.section, Section::Projects);
    });
}

fn projects(engine: &crate::engine::fake::FakeEngine, test_command: &serde_json::Value) {
    let project = json!({ "workspaceId": "w", "testCommand": test_command, "runWhen": "asked" });
    engine.answer("/api/project-tests", 200, &json!([project]));
    engine.answer("/api/workspaces/w/tests", 200, &project);
}

#[gpui::test]
fn counting_a_command_as_a_test_saves_it_and_offers_to_run_it(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    projects(&engine, &json!({ "from": "unknown" }));
    let unclear = TestProof::CannotTell {
        run: run_of("make check", 0, 0),
        why: UnclearResult::MayNotBeATest,
    };
    finished_work(&shell, CHAT, unclear, cx);
    projects(&engine, &json!({ "from": "user", "command": "make check" }));
    click("count-as-test", cx);
    wait_until(&shell, cx, |_| {
        !engine.sent_to("/api/workspaces/w/tests").is_empty()
    });
    let sent = engine.sent_to("/api/workspaces/w/tests");
    assert!(
        sent[0].contains(r#""testCommand":"make check""#),
        "{sent:?}"
    );
    settle(cx);
    assert!(!has("count-as-test", cx) && has("run-tests", cx));
    assert_keyboard_works(&shell, "Count it as a test", cx);
    assert_shortcuts_work(&shell, "Count it as a test", cx);
}

#[gpui::test]
fn a_command_already_saved_as_a_test_is_not_asked_about_again(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    let unclear = TestProof::CannotTell {
        run: run_of("bash -lc 'make check'", 0, 0),
        why: UnclearResult::MayNotBeATest,
    };
    finished_work(&shell, CHAT, unclear, cx);
    assert!(has("count-as-test", cx));
    projects(&engine, &json!({ "from": "user", "command": "make check" }));
    shell.update(cx, Shell::ask_about_tests);
    wait_until(&shell, cx, |shell| {
        let chat = shell.thread(CHAT).expect("the chat");
        chat.projects_test_command.is_some()
    });
    assert!(!has("count-as-test", cx) && has("run-tests", cx));
}

#[gpui::test]
fn a_projects_command_and_when_it_runs_are_saved(cx: &mut TestAppContext) {
    let (shell, engine, cx) = with_engine(cx);
    projects(
        &engine,
        &json!({ "from": "project", "command": "cargo test" }),
    );
    shell.update_in(cx, |shell, window, cx| shell.show_projects(window, cx));
    for _ in 0..200 {
        settle(cx);
        if has("project-0", cx) {
            break;
        }
    }
    click("project-0", cx);
    click("run-tests-filesChanged", cx);
    let path = "/api/workspaces/w/tests";
    wait_until(&shell, cx, |_| engine.sent_to(path).len() == 1);
    let sent = engine.sent_to(path);
    assert_eq!(
        sent[0], r#"{"runWhen":"filesChanged"}"#,
        "still found, not chosen"
    );
    click("project-test-command", cx);
    cx.simulate_input(" --all");
    let saved = json!({ "from": "project", "command": "cargo test --all" });
    projects(&engine, &saved);
    cx.dispatch_action(gpui_base::input::Enter {
        secondary: false,
        shift: false,
    });
    wait_until(&shell, cx, |_| engine.sent_to(path).len() == 2);
    settle(cx);
    let shown = shell.read_with(cx, |shell, cx| shell.settings.test_command.read(cx).value());
    assert_eq!(shown, "cargo test --all", "Enter adds no line");
    assert!(engine.sent_to(path)[1].contains("--all"));
}

#[gpui::test]
fn what_kratos_tells_the_agent_is_not_shown_as_your_words(cx: &mut TestAppContext) {
    let (shell, _engine, cx) = with_engine(cx);
    let text = |text: &str| MessageInput::Text {
        text: RequiredText::new(text).expect("words"),
    };
    let message = ThreadEventBody::MessageQueued {
        message_id: MessageId::new("m".into()),
        input: vec![
            text("[Kratos ran `cargo test` after your last work. It passed.]"),
            text("Now the title bar."),
        ],
        origin: MessageOrigin::User,
    };
    hear(&shell, CHAT, [message], cx);
    shell.read_with(cx, |shell, _| {
        let entries = &shell.thread(CHAT).expect("the chat").entries;
        let yours = entries.iter().rev().find_map(|entry| match entry {
            Entry::You { text, .. } => Some(text.to_string()),
            _ => None,
        });
        let said = yours.expect("your message");
        assert!(said.contains("Now the title bar."), "{said}");
        assert!(!said.contains("[Kratos ran"), "{said}");
    });
}
