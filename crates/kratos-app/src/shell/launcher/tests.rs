use std::{fs, path::Path};

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};

use super::super::{
    long_thread::{open_threads, settle},
    own_helpers::{click, has, wait_until},
    root::open_shell,
    session_card::tests::repo_on,
};
use super::*;
use crate::{
    agent::Turn,
    live::Part,
    plan::{PlanStage, Proposal},
    saved::Saved,
    shell::RunMode,
    side_panel::TabSlot,
    wallpaper::Chosen,
};

const RUST_PROJECT: &str = "[package]\nname = \"demo\"\n";

fn at_home<'a>(
    project: &Path,
    settings: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    cx.update(gpui_base::init);
    cx.update(crate::keys::bind);
    cx.executor().allow_parking();
    let (project, settings) = (project.to_path_buf(), settings.to_path_buf());
    let (shell, cx) = open_shell(cx, move |window, cx| {
        let saved = (Saved::default(), Some(settings));
        Shell::new(RunMode::Test, Chosen::None, project, saved, window, cx)
    });
    cx.simulate_resize(size(px(1440.), px(900.)));
    settle(cx);
    (shell, cx)
}

fn in_project<'a>(
    project: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let (shell, cx) = open_threads(cx, [2]);
    shell.update_in(cx, |shell, window, cx| {
        let chat = shell.thread_mut(0).expect("the chat");
        chat.workspace = WorkspaceTarget::Project {
            name: "Demo".into(),
            folder: project.to_path_buf(),
            place: ProjectPlace::LocalCheckout,
        };
        shell.sync_panes_folder(window, cx);
        cx.notify();
    });
    settle(cx);
    (shell, cx)
}

fn with_plan(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| {
        let mut turn = Turn::live();
        turn.live.parts.push(Part::Plan {
            id: "plan".into(),
            plan: Box::new(Proposal::read("# Keep widths\n\n1. Do it".into())),
            stage: PlanStage::Proposed,
        });
        turn.live.end = Some(crate::live::End::Done);
        let chat = shell.thread_mut(0).expect("the chat");
        chat.entries.push(Entry::Agent(turn));
        cx.notify();
    });
    settle(cx);
}

fn press(keys: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(keys);
    settle(cx);
}

fn slots(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<TabSlot> {
    shell.read_with(cx, |shell, _| shell.panes.panel.slots.clone())
}

fn launcher_now(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Launcher {
    shell.read_with(cx, |shell, _| shell.panes.panel.launcher)
}

fn is_composer_focused(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    shell.update_in(cx, |shell, window, cx| {
        shell.active_input().focus_handle(cx).is_focused(window)
    })
}

fn saved_actions(settings: &Path, project: &Path, cx: &mut VisualTestContext) -> Vec<String> {
    settle(cx);
    let text = fs::read_to_string(settings).unwrap_or_default();
    let saved: Saved = serde_json::from_str(&text).unwrap_or_default();
    let actions = saved.panel_actions.of(project);
    actions.iter().map(|action| action.name.clone()).collect()
}

#[gpui::test]
fn the_home_launcher_has_actions_and_only_what_a_project_has(cx: &mut TestAppContext) {
    let project = repo_on("side-work");
    let settings = tempfile::tempdir().expect("a folder");
    let (shell, cx) = at_home(project.path(), &settings.path().join("settings.json"), cx);
    press("secondary-.", cx);
    assert!(!has("launcher-context", cx), "no device, folder or branch");
    for there in [
        "launcher-actions",
        "add-action",
        "open-panel-files",
        "open-panel-terminal",
        "open-panel-search",
    ] {
        assert!(has(there, cx), "{there} is offered at Home");
    }
    for missing in [
        "open-panel-changes",
        "open-panel-plan",
        "open-panel-side-chat",
        "open-panel-helpers",
        "open-panel-follow",
    ] {
        assert!(!has(missing, cx), "{missing} has nothing to show");
    }

    for name in ["one.txt", "two.txt"] {
        fs::write(project.path().join(name), "a line\n").expect("a new file");
    }
    shell.update(cx, |shell, cx| {
        shell
            .panes
            .git
            .update(cx, |git, cx| git.files_were_edited(cx));
    });
    settle(cx);
    let changes = shell.read_with(cx, |shell, cx| {
        let offers = shell.offers(cx);
        offers.into_iter().find(|offer| offer.key == "C")
    });
    let note = changes.expect("the project has changes").note;
    assert_eq!(note, Note::Quiet("2 files changed".into()));
    assert!(has("open-panel-changes", cx));
    press("c", cx);
    assert_eq!(slots(&shell, cx), [TabSlot::One(PanelTab::Changes)]);
    let shown = shell.read_with(cx, |shell, cx| shell.panes.git.read(cx).count());
    assert_eq!(shown, Some(2), "they are the project's, not a chat's");
}

#[gpui::test]
fn the_chat_launcher_says_where_it_works_and_leaves_out_what_is_missing(cx: &mut TestAppContext) {
    let project = repo_on("side-work");
    let (shell, cx) = in_project(project.path(), cx);
    press("secondary-.", cx);
    assert!(has("launcher-context", cx));
    let lines: Vec<SharedString> = shell.read_with(cx, |shell, cx| {
        let lines = shell.works_where(cx);
        lines.into_iter().map(|(_, words)| words).collect()
    });
    let folder = ui::file_name(project.path());
    assert_eq!(lines, ["Local".into(), folder, "side-work".into()]);
    assert!(has("launcher-actions", cx) && has("open-panel-follow", cx));
    for missing in [
        "open-panel-changes",
        "open-panel-plan",
        "open-panel-helpers",
    ] {
        assert!(!has(missing, cx), "{missing} has nothing to show");
    }
    with_plan(&shell, cx);
    assert!(has("open-panel-plan", cx));
}

#[gpui::test]
fn launcher_actions_are_added_removed_and_put_back_for_good(cx: &mut TestAppContext) {
    let project = repo_on("side-work");
    fs::write(project.path().join("Cargo.toml"), RUST_PROJECT).expect("a project file");
    let settings = tempfile::tempdir().expect("a folder");
    let settings = settings.path().join("settings.json");
    let (_shell, cx) = at_home(project.path(), &settings, cx);
    press("secondary-.", cx);
    click("add-action", cx);
    assert!(has("add-action-form", cx) && has("preset-1", cx));
    click("preset-0", cx);
    assert!(!has("add-action-form", cx), "the form closes by itself");
    assert_eq!(saved_actions(&settings, project.path(), cx), ["Run tests"]);

    click("add-action", cx);
    assert!(!has("preset-1", cx), "a saved preset is not offered again");
    cx.simulate_input("cargo doc");
    click("keep-action", cx);
    assert_eq!(
        saved_actions(&settings, project.path(), cx),
        ["Run tests", "cargo doc"],
        "without a name the command is the name"
    );

    click("remove-action-0", cx);
    assert!(has("action-removed", cx));
    assert_eq!(saved_actions(&settings, project.path(), cx), ["cargo doc"]);
    click("undo-remove-action", cx);
    assert!(!has("action-removed", cx));
    assert_eq!(
        saved_actions(&settings, project.path(), cx),
        ["Run tests", "cargo doc"]
    );
}

#[gpui::test]
fn enter_saves_a_launcher_action_and_escape_only_closes_the_form(cx: &mut TestAppContext) {
    let project = repo_on("side-work");
    let settings = tempfile::tempdir().expect("a folder");
    let settings = settings.path().join("settings.json");
    let (shell, cx) = at_home(project.path(), &settings, cx);
    press("secondary-.", cx);
    click("add-action", cx);
    press("enter", cx);
    assert!(has("add-action-form", cx), "there is no command to save");
    press("escape", cx);
    assert!(!has("add-action-form", cx));
    assert_eq!(launcher_now(&shell, cx), Launcher::Open);
    click("add-action", cx);
    cx.simulate_input("cargo fmt");
    press("enter", cx);
    assert_eq!(saved_actions(&settings, project.path(), cx), ["cargo fmt"]);
}

#[gpui::test]
fn single_letters_open_things_while_the_launcher_listens(cx: &mut TestAppContext) {
    let project = repo_on("side-work");
    fs::write(project.path().join("one.txt"), "a line\n").expect("a new file");
    let (shell, cx) = in_project(project.path(), cx);
    with_plan(&shell, cx);
    for (key, tab) in [
        ("c", PanelTab::Changes),
        ("f", PanelTab::Files),
        ("p", PanelTab::Plan),
        ("a", PanelTab::Follow),
    ] {
        press("secondary-.", cx);
        press(key, cx);
        shell.read_with(cx, |shell, _| {
            assert!(shell.panes.panel.shows(tab), "{key} opens its tab");
            assert_eq!(shell.panes.panel.launcher, Launcher::Closed);
        });
        assert!(
            is_composer_focused(&shell, cx),
            "typing goes on after {key}"
        );
    }
    press("secondary-.", cx);
    press("/", cx);
    assert_eq!(launcher_now(&shell, cx), Launcher::Search);
    assert!(has("launcher-search", cx));
}

#[gpui::test]
fn launcher_letters_rest_while_you_type_a_message(cx: &mut TestAppContext) {
    let project = repo_on("side-work");
    let (shell, cx) = in_project(project.path(), cx);
    press("secondary-.", cx);
    let keys = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.update_in(cx, |shell, window, cx| {
            shell.launcher_contents(window, cx).keys
        })
    };
    assert_eq!(keys(&shell, cx), Keys::Live);
    shell.update_in(cx, |shell, window, cx| shell.focus_typing(window, cx));
    settle(cx);
    assert_eq!(keys(&shell, cx), Keys::Resting);
    cx.simulate_input("fcp/");
    settle(cx);
    assert!(slots(&shell, cx).is_empty());
    let typed = shell.read_with(cx, |shell, cx| shell.reply.read(cx).value());
    assert_eq!(typed, "fcp/");
}

#[gpui::test]
fn holding_ctrl_in_the_launcher_opens_beside(cx: &mut TestAppContext) {
    let project = repo_on("side-work");
    fs::write(project.path().join("one.txt"), "a line\n").expect("a new file");
    let (shell, cx) = in_project(project.path(), cx);
    press("secondary-.", cx);
    press("secondary-c", cx);
    assert_eq!(launcher_now(&shell, cx), Launcher::Half);
    assert!(has("launcher", cx) && has("panel-changes", cx));
    assert!(!has("open-panel-changes", cx), "it is already on the left");
    press("f", cx);
    let pair = TabSlot::Pair(PanelTab::Changes, PanelTab::Files);
    assert_eq!(slots(&shell, cx), [pair]);
    assert!(has("panel-pair", cx));
    click("close-panel-changes", cx);
    assert_eq!(slots(&shell, cx), [TabSlot::One(PanelTab::Files)]);
}

#[gpui::test]
fn the_plus_opens_the_launcher_over_the_view_and_escape_goes_back(cx: &mut TestAppContext) {
    let project = repo_on("side-work");
    let (shell, cx) = in_project(project.path(), cx);
    press("secondary-.", cx);
    press("f", cx);
    let before = slots(&shell, cx);
    click("panel-launcher", cx);
    assert!(has("launcher-sheet", cx) && has("panel-files", cx));
    let sheet = cx.debug_bounds("launcher-sheet").expect("the sheet");
    let strip = cx.debug_bounds("panel-strip").expect("the tabs");
    assert_eq!(sheet.top(), strip.bottom(), "the tabs stay in reach");
    press("/", cx);
    press("escape", cx);
    assert_eq!(
        launcher_now(&shell, cx),
        Launcher::Open,
        "search steps back"
    );
    press("escape", cx);
    assert!(!has("launcher-sheet", cx));
    assert_eq!(slots(&shell, cx), before);
    assert!(shell.read_with(cx, |shell, _| shell.panes.dock.is_panel_open()));
    assert!(is_composer_focused(&shell, cx));
    press("escape", cx);
    assert!(!has("side-panel", cx), "one more closes the panel");
}

#[gpui::test]
fn launcher_search_finds_files_and_opens_them(cx: &mut TestAppContext) {
    let project = repo_on("side-work");
    fs::create_dir(project.path().join("src")).expect("a folder");
    for name in ["src/panes.rs", "src/palette.rs", "notes.md"] {
        fs::write(project.path().join(name), "a line\n").expect("a file");
    }
    let (shell, cx) = in_project(project.path(), cx);
    press("secondary-.", cx);
    press("/", cx);
    wait_until(
        &shell,
        cx,
        |shell| matches!(&shell.panes.launching.writing, Writing::Search(search) if search.files.len() == 3),
    );
    cx.simulate_input("pane");
    settle(cx);
    let found = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |shell, cx| {
            let found = shell.found(cx).into_iter();
            found.map(|offer| offer.name).collect::<Vec<_>>()
        })
    };
    assert_eq!(found(&shell, cx), ["panes.rs"]);
    press("enter", cx);
    shell.read_with(cx, |shell, _| {
        assert!(shell.panes.files.contains_key("src/panes.rs"));
        assert_eq!(shell.panes.panel.launcher, Launcher::Closed);
    });

    press("secondary-.", cx);
    press("/", cx);
    cx.simulate_input("notes");
    settle(cx);
    press("secondary-enter", cx);
    shell.read_with(cx, |shell, _| {
        assert!(matches!(
            shell.panes.panel.current(),
            Some(TabSlot::Pair(..))
        ));
        assert_eq!(shell.panes.files.len(), 2, "both halves have their file");
    });
}

#[gpui::test]
fn the_terminal_fills_an_empty_panel_and_docks_and_folds_below_tabs(cx: &mut TestAppContext) {
    let project = repo_on("side-work");
    let (shell, cx) = in_project(project.path(), cx);
    press("secondary-.", cx);
    press("t", cx);
    assert!(has("terminal", cx) && !has("side-panel", cx));
    assert!(
        !has("fold-terminal", cx),
        "alone it has nothing to fold for"
    );
    let filling = cx.debug_bounds("terminal").expect("the terminal");

    shell.update(cx, |shell, cx| {
        shell.show_tab(PanelTab::Files);
        cx.notify();
    });
    settle(cx);
    let docked = cx.debug_bounds("terminal").expect("the terminal");
    let panel = cx.debug_bounds("side-panel").expect("the tabs");
    assert_eq!(docked.top(), panel.bottom());
    assert_eq!(docked.bottom(), filling.bottom());

    click("fold-terminal", cx);
    let folded = cx.debug_bounds("terminal").expect("one line");
    assert_eq!(folded.size.height, px(crate::terminal_panel::FOLDED));
    assert!(has("folded-terminal", cx) && !has("terminal-edge", cx));
    click("fold-terminal", cx);
    assert_eq!(cx.debug_bounds("terminal"), Some(docked));
    click("close-terminal-panel", cx);
    assert!(!has("terminal", cx) && has("side-panel", cx));
}

#[gpui::test]
fn number_keys_run_launcher_actions_in_the_terminal(cx: &mut TestAppContext) {
    let project = repo_on("side-work");
    let (shell, cx) = in_project(project.path(), cx);
    shell.update(cx, |shell, _| {
        let action = PanelAction {
            name: "Say hello".into(),
            command: "echo hello".into(),
        };
        shell.panel_actions.add(project.path(), action);
    });
    press("secondary-.", cx);
    assert!(has("run-action-0", cx));
    press("2", cx);
    assert!(!has("terminal", cx), "there is no second action");
    press("1", cx);
    assert!(has("terminal", cx) && !has("side-panel", cx));
}

#[gpui::test]
fn a_ctrl_click_on_a_launcher_row_opens_it_beside(cx: &mut TestAppContext) {
    let project = repo_on("side-work");
    let (shell, cx) = in_project(project.path(), cx);
    press("secondary-.", cx);
    press("f", cx);
    click("panel-launcher", cx);
    let row = cx.debug_bounds("open-panel-follow").expect("the row");
    cx.simulate_click(
        row.origin + gpui::point(px(20.), px(8.)),
        Modifiers::secondary_key(),
    );
    settle(cx);
    let pair = TabSlot::Pair(PanelTab::Files, PanelTab::Follow);
    assert_eq!(slots(&shell, cx), [pair]);
}

#[gpui::test]
fn the_launcher_keeps_the_keyboard_from_its_first_frame(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2]);
    for _ in 0..3 {
        shell.update_in(cx, |shell, window, cx| {
            shell.toggle_launcher(window, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        settle(cx);
        let is_focused = shell.update_in(cx, |shell, window, _| {
            shell.panes.launching.focus.is_focused(window)
        });
        assert!(is_focused, "sliding in does not lose it");
        press("secondary-.", cx);
        assert!(is_composer_focused(&shell, cx));
    }
}
