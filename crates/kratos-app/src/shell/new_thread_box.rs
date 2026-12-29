use std::path::PathBuf;

use gpui::{
    Bounds, Entity, Focusable as _, KeyUpEvent, Keystroke, Modifiers, Pixels, TestAppContext,
    VisualTestContext, point, px, size,
};

use super::{
    Shell,
    long_thread::{open_threads, settle},
};
use crate::{
    access::Access,
    git::RepoState,
    keys,
    threads::{Place, ProjectPlace, WorkspaceTarget},
};

const MENU_BUTTONS: [&str; 4] = ["model-picker", "env-folder", "env-worktree", "access"];

fn open_new_thread(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(keys::bind);
    let (shell, cx) = open_threads(cx, [2]);
    cx.simulate_resize(size(px(1376.), px(1008.)));
    shell.update_in(cx, |shell, window, cx| {
        shell.navigate_to(Place::Home, window, cx);
    });
    settle(cx);
    settle(cx);
    (shell, cx)
}

fn bounds(selector: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is drawn"))
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let button = bounds(selector, cx).center();
    cx.simulate_click(button, Modifiers::default());
    settle(cx);
}

fn press(key: &str, cx: &mut VisualTestContext) {
    let keystroke = Keystroke::parse(key).expect("a key");
    cx.simulate_keystrokes(key);
    cx.simulate_event(KeyUpEvent { keystroke });
    settle(cx);
}

fn typed(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    shell.read_with(cx, |shell, cx| {
        shell.new_thread.message.read(cx).value().to_string()
    })
}

fn is_typing(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    shell.update_in(cx, |shell, window, cx| {
        shell.new_thread.message.focus_handle(cx).is_focused(window)
    })
}

#[gpui::test]
fn settings_rebinds_the_sidebar_without_losing_input_or_the_palette_note(cx: &mut TestAppContext) {
    let (shell, cx) = open_new_thread(cx);
    let sidebar_open =
        |cx: &VisualTestContext| shell.read_with(cx, |shell, _| shell.sidebar.is_open());
    press("secondary-,", cx);
    click("section-Shortcuts", cx);
    click("shortcut-ToggleSidebar", cx);
    press("secondary-shift-j", cx);
    assert!(cx.debug_bounds("reset-ToggleSidebar").is_some());
    press("secondary-n", cx);
    assert!(is_typing(&shell, cx));
    press("secondary-b", cx);
    assert!(sidebar_open(cx));
    press("secondary-shift-j", cx);
    assert!(!sidebar_open(cx));
    press("a", cx);
    press("b", cx);
    press("backspace", cx);
    assert_eq!(typed(&shell, cx), "a");
    press("secondary-k", cx);
    shell.update(cx, |shell, cx| {
        let commands = shell.filtered_commands(cx);
        let sidebar = commands
            .iter()
            .find(|cmd| cmd.run == crate::palette::Run::ToggleSidebar)
            .unwrap();
        assert_eq!(
            sidebar.note.as_ref(),
            if cfg!(target_os = "macos") {
                "⌘⇧J"
            } else {
                "Ctrl Shift J"
            }
        );
    });
    press("escape", cx);
    press("secondary-,", cx);
    click("reset-ToggleSidebar", cx);
    assert!(cx.debug_bounds("reset-all-shortcuts").is_none());
    press("secondary-shift-j", cx);
    assert!(!sidebar_open(cx));
    press("secondary-b", cx);
    assert!(sidebar_open(cx));
}

#[gpui::test]
fn settings_shortcut_conflicts_cancel_and_reset_all(cx: &mut TestAppContext) {
    let (shell, cx) = open_new_thread(cx);
    press("secondary-,", cx);
    click("section-Shortcuts", cx);
    click("shortcut-NewThread", cx);
    press("shift", cx);
    press("secondary-b", cx);
    assert!(cx.debug_bounds("shortcut-conflict").is_some());
    assert!(shell.read_with(cx, |shell, _| shell.sidebar.is_open()));
    press("escape", cx);
    assert!(cx.debug_bounds("shortcut-conflict").is_none());
    assert!(shell.read_with(cx, |shell, _| shell.settings.recording.is_none()));
    assert!(shell.read_with(cx, |shell, _| shell.settings.shortcuts.is_empty()));
    click("shortcut-NewThread", cx);
    press("alt-j", cx);
    click("shortcut-NewTab", cx);
    press("alt-j", cx);
    assert!(cx.debug_bounds("shortcut-conflict").is_some());
    press("alt-u", cx);
    click("reset-all-shortcuts", cx);
    assert!(shell.read_with(cx, |shell, _| shell.settings.shortcuts.is_empty()));
    click("shortcut-NewThread", cx);
    click("section-Agents", cx);
    assert!(shell.read_with(cx, |shell, _| shell.settings.recording.is_none()));
    click("section-Shortcuts", cx);
    click("shortcut-NewThread", cx);
    shell.update_in(cx, |shell, window, cx| {
        shell.navigate_to(Place::Home, window, cx)
    });
    settle(cx);
    press("x", cx);
    assert_eq!(typed(&shell, cx), "x");
}

fn show_repo(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| {
        shell.environment.update(cx, |environment, cx| {
            environment.show_repo(
                PathBuf::from("C:/work/temp-checker"),
                RepoState::Git {
                    branch: "main".into(),
                    worktrees: Vec::new(),
                },
                ProjectPlace::NewWorktree,
                cx,
            );
        });
    });
    settle(cx);
}

#[gpui::test]
fn no_menu_covers_the_message(cx: &mut TestAppContext) {
    let (_, cx) = open_new_thread(cx);
    let message = bounds("message-text", cx);
    for button in MENU_BUTTONS {
        click(button, cx);
        let menu = bounds("menu", cx);
        assert!(menu.top() >= message.bottom(), "{button} opens {menu:?}");
        press("escape", cx);
        assert!(cx.debug_bounds("menu").is_none(), "{button} closes");
    }
}

#[gpui::test]
fn a_second_press_on_a_button_closes_its_menu_and_keeps_you_typing(cx: &mut TestAppContext) {
    let (shell, cx) = open_new_thread(cx);
    for button in MENU_BUTTONS {
        click(button, cx);
        assert!(cx.debug_bounds("menu").is_some(), "{button} opens");
        click(button, cx);
        assert!(cx.debug_bounds("menu").is_none(), "{button} closes");
        assert!(is_typing(&shell, cx), "after {button}");
    }
}

#[gpui::test]
fn tab_goes_through_the_box_from_top_to_bottom(cx: &mut TestAppContext) {
    let (shell, cx) = open_new_thread(cx);
    let from_attach_to_picker = 2;
    let folder = from_attach_to_picker + 1;
    for (tabs, button) in [
        (from_attach_to_picker, "model-picker"),
        (folder, "env-folder"),
        (folder + 1, "env-worktree"),
        (folder + 2, "access"),
    ] {
        for _ in 0..tabs {
            press("tab", cx);
        }
        press("enter", cx);
        let menu = bounds("menu", cx);
        let opener = bounds(button, cx);
        assert!(
            menu.left() <= opener.right() && menu.right() >= opener.left(),
            "{tabs} presses of Tab open {menu:?}, not under {button} at {opener:?}"
        );
        assert_eq!(typed(&shell, cx), "");
        press("escape", cx);
        assert!(is_typing(&shell, cx), "after {button}");
    }
}

#[gpui::test]
fn the_keyboard_picks_a_permission_and_returns_to_the_message(cx: &mut TestAppContext) {
    let (shell, cx) = open_new_thread(cx);
    assert_eq!(
        shell.read_with(cx, |shell, _| shell.defaults.access),
        Access::Yolo
    );
    click("access", cx);
    for key in ["up", "down", "down", "up", "enter"] {
        press(key, cx);
    }
    assert_eq!(
        shell.read_with(cx, |shell, _| shell.defaults.access),
        Access::Ask
    );
    assert!(cx.debug_bounds("menu").is_none());
    cx.simulate_input("go");
    assert_eq!(typed(&shell, cx), "go");
}

#[gpui::test]
fn picking_a_worktree_returns_to_the_message(cx: &mut TestAppContext) {
    let (shell, cx) = open_new_thread(cx);
    show_repo(&shell, cx);
    click("env-worktree", cx);
    for key in ["down", "down", "enter"] {
        press(key, cx);
    }
    let choice = shell.read_with(cx, |shell, cx| shell.environment.read(cx).choice.clone());
    assert_eq!(choice, ProjectPlace::LocalCheckout);
    assert!(is_typing(&shell, cx));

    click("env-folder", cx);
    click("env-no-project", cx);
    assert!(is_typing(&shell, cx));
}

#[gpui::test]
fn where_the_agent_works_sits_left_and_how_it_works_sits_right(cx: &mut TestAppContext) {
    let (shell, cx) = open_new_thread(cx);
    show_repo(&shell, cx);
    cx.simulate_input("Fix it");
    settle(cx);
    let [
        composer,
        message,
        picker,
        send,
        tray,
        folder,
        worktree,
        access,
    ] = [
        "composer",
        "message-text",
        "model-picker",
        "send",
        "tray",
        "env-folder",
        "env-worktree",
        "tray-access",
    ]
    .map(|selector| bounds(selector, cx));
    assert!(composer.size.width <= px(736.), "{composer:?}");
    assert!(message.bottom() <= tray.top());
    assert!(picker.right() <= folder.left());
    assert!(folder.right() <= worktree.left());
    assert!(worktree.right() <= access.left());
    assert!(access.right() < send.left() && send.right() <= tray.right());
}

#[gpui::test]
fn the_first_line_stays_in_place_while_the_message_grows(cx: &mut TestAppContext) {
    let (_, cx) = open_new_thread(cx);
    let before = bounds("message-text", cx);
    let tray = bounds("tray", cx);
    cx.simulate_input(&"a longer message ".repeat(30));
    settle(cx);
    let after = bounds("message-text", cx);
    assert_eq!(after.origin, before.origin);
    let grown = after.size.height - before.size.height;
    assert!(grown > px(0.));
    assert_eq!(
        bounds("tray", cx).origin,
        tray.origin + point(px(0.), grown)
    );
}

#[gpui::test]
fn the_box_fits_a_small_window_with_a_long_message(cx: &mut TestAppContext) {
    let (_, cx) = open_new_thread(cx);
    cx.simulate_resize(size(px(907.), px(560.)));
    cx.simulate_input(&"a longer message ".repeat(80));
    settle(cx);
    settle(cx);
    let composer = bounds("composer", cx);
    assert!(composer.bottom() <= px(560.), "{composer:?}");
}

#[gpui::test]
fn the_picker_keeps_its_place_when_its_arrow_shows(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let (_, cx) = open_new_thread(cx);
    let before = bounds("model-picker", cx);
    cx.simulate_mouse_move(before.center(), None, Modifiers::default());
    settle(cx);
    assert_eq!(bounds("model-picker", cx), before);
}

#[gpui::test]
fn long_folder_and_worktree_names_share_a_narrow_box(cx: &mut TestAppContext) {
    let (shell, cx) = open_new_thread(cx);
    let long = "keep-every-pane-column-sheet-and-terminal-in-its-own-place";
    shell.update(cx, |shell, cx| {
        shell.environment.update(cx, |environment, cx| {
            let choice = ProjectPlace::ExistingWorktree {
                path: long.into(),
                label: long.into(),
            };
            let repo = RepoState::Git {
                branch: "main".into(),
                worktrees: Vec::new(),
            };
            environment.show_repo(long.into(), repo, choice, cx);
        });
    });
    cx.simulate_resize(size(px(760.), px(1008.)));
    settle(cx);
    let (folder, worktree) = (bounds("env-folder", cx), bounds("env-worktree", cx));
    assert!(worktree.size.width > px(100.), "{worktree:?}");
    assert!(folder.size.width > px(100.), "{folder:?}");
}

#[gpui::test]
fn a_message_sent_while_a_project_is_looked_at_waits_and_goes_to_that_project(
    cx: &mut TestAppContext,
) {
    cx.executor().allow_parking();
    let folder = crate::shell::session_card::tests::repo_on("side-work");
    let (shell, cx) = open_new_thread(cx);
    show_repo(&shell, cx);
    let before = shell.read_with(cx, |shell, _| shell.threads.len());
    shell.update_in(cx, |shell, window, cx| {
        shell.environment.update(cx, |environment, cx| {
            environment.choice = ProjectPlace::ExistingWorktree {
                path: "C:/work/other-worktree".into(),
                label: "other-worktree".into(),
            };
            environment.set_folder(folder.path().to_path_buf(), cx);
            assert_eq!(environment.workspace_target(), None);
        });
        shell
            .new_thread
            .message
            .update(cx, |message, cx| message.set_value("Fix it", window, cx));
    });
    press("enter", cx);
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.threads.len(), before + 1);
        let WorkspaceTarget::Project {
            folder: works_in,
            place,
            ..
        } = &shell.threads[0].workspace
        else {
            panic!("the chat has a project");
        };
        assert_eq!(works_in, folder.path());
        assert_eq!(*place, ProjectPlace::NewWorktree);
    });
    assert_eq!(typed(&shell, cx), "");
}

#[gpui::test]
fn a_message_still_waiting_is_not_sent_to_a_project_you_switch_to(cx: &mut TestAppContext) {
    let (shell, cx) = open_new_thread(cx);
    let before = shell.read_with(cx, |shell, _| shell.threads.len());
    shell.update_in(cx, |shell, window, cx| {
        shell.set_project("C:/work/first".into(), cx);
        shell
            .new_thread
            .message
            .update(cx, |message, cx| message.set_value("Fix it", window, cx));
    });
    shell.update_in(cx, |shell, window, cx| {
        shell.send_new_thread(window, cx);
        shell.set_project("C:/work/second".into(), cx);
    });
    cx.executor().allow_parking();
    settle(cx);
    assert_eq!(shell.read_with(cx, |shell, _| shell.threads.len()), before);
    assert_eq!(typed(&shell, cx), "Fix it");
}

#[gpui::test]
fn a_command_for_a_running_chat_is_kept_and_never_sent(cx: &mut TestAppContext) {
    let (shell, cx) = open_new_thread(cx);
    let before = shell.read_with(cx, |shell, _| shell.threads.len());
    let send = |text: &'static str, cx: &mut VisualTestContext| {
        shell.update_in(cx, |shell, window, cx| {
            let message = shell.new_thread.message.clone();
            message.update(cx, |message, cx| message.set_value(text, window, cx));
            shell.send_new_thread(window, cx);
        });
        settle(cx);
        shell.read_with(cx, |shell, _| shell.threads.len())
    };
    for command in ["/advisor", " /advisor ", "/btw", "/btw why?"] {
        assert_eq!(send(command, cx), before, "{command} starts no chat");
        assert_eq!(typed(&shell, cx), command);
        assert!(cx.debug_bounds("alert").is_some(), "it says why");
    }
    shell.update_in(cx, |shell, window, cx| {
        let message = shell.new_thread.message.clone();
        message.update(cx, |message, cx| message.set_value("Hi", window, cx));
        cx.notify();
    });
    settle(cx);
    assert!(cx.debug_bounds("alert").is_none(), "gone once you type on");
    assert_eq!(send("/advisor is broken", cx), before + 1);
}

fn finish_checking(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    settle(cx);
    let target = shell.read_with(cx, |shell, cx| {
        shell.environment.read(cx).workspace_target()
    });
    assert!(target.is_some(), "the project was checked");
}

fn waiting_new_thread(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.executor().allow_parking();
    let (shell, cx) = open_new_thread(cx);
    shell.update_in(cx, |shell, window, cx| {
        shell.set_project("C:/work/first".into(), cx);
        shell
            .new_thread
            .message
            .update(cx, |message, cx| message.set_value("Fix it", window, cx));
    });
    shell.update_in(cx, |shell, window, cx| {
        shell.send_new_thread(window, cx);
        assert!(shell.new_thread.is_waiting(cx));
    });
    (shell, cx)
}

#[gpui::test]
fn a_message_changed_while_it_waits_is_not_sent(cx: &mut TestAppContext) {
    let (shell, cx) = waiting_new_thread(cx);
    let before = shell.read_with(cx, |shell, _| shell.threads.len());
    shell.update_in(cx, |shell, window, cx| {
        shell
            .new_thread
            .message
            .update(cx, |message, cx| message.set_value("Fix", window, cx));
    });
    finish_checking(&shell, cx);
    assert_eq!(shell.read_with(cx, |shell, _| shell.threads.len()), before);
    assert_eq!(typed(&shell, cx), "Fix");
}

#[gpui::test]
fn a_file_added_while_a_message_waits_stops_it(cx: &mut TestAppContext) {
    let (shell, cx) = waiting_new_thread(cx);
    let before = shell.read_with(cx, |shell, _| shell.threads.len());
    shell.update(cx, |shell, _| {
        shell.new_thread.files.push("notes.md".into());
    });
    finish_checking(&shell, cx);
    assert_eq!(shell.read_with(cx, |shell, _| shell.threads.len()), before);
    assert_eq!(typed(&shell, cx), "Fix it");
}

#[gpui::test]
fn leaving_the_new_thread_page_stops_a_waiting_message(cx: &mut TestAppContext) {
    let (shell, cx) = waiting_new_thread(cx);
    shell.update_in(cx, |shell, window, cx| {
        shell.navigate_to(Place::PullRequests, window, cx);
        shell.navigate_to(Place::Home, window, cx);
        assert!(!shell.new_thread.is_waiting(cx));
    });
}

#[gpui::test]
fn the_send_button_shows_that_a_message_waits(cx: &mut TestAppContext) {
    let (shell, cx) = waiting_new_thread(cx);
    cx.update(|window, cx| {
        window.draw(cx).clear();
    });
    assert!(cx.debug_bounds("send-waiting").is_some());
    drop(shell);
}

#[gpui::test]
fn home_mark_resets_and_reaches_the_first_order(cx: &mut TestAppContext) {
    let (shell, cx) = open_new_thread(cx);
    let model = crate::provider::Provider::Claude.default_model();
    shell.update(cx, |shell, cx| {
        shell.defaults.set_model(model);
        cx.notify();
    });
    settle(cx);
    click("context-hairline", cx);
    click("compacts-at-mark", cx);
    press("left", cx);
    click("reset-mark", cx);
    assert!(cx.debug_bounds("reset-mark").is_none());
    click("compacts-at-mark", cx);
    press("left", cx);
    shell.update_in(cx, |shell, window, cx| {
        let limit = shell.new_thread.limit_for(model).expect("home limit");
        assert_eq!(
            i64::from(limit),
            model.max_context_tokens().unwrap() - 10_000
        );
        shell
            .new_thread
            .message
            .update(cx, |message, cx| message.set_value("Hello", window, cx));
        shell.send_new_thread(window, cx);
        let chat = shell.current().expect("new chat");
        assert_eq!(chat.backend.own_limit.tokens(), Some(limit.into()));
        assert_eq!(
            crate::engine::order(chat)
                .unwrap()
                .settings
                .context_limit_tokens,
            Some(limit)
        );
        assert!(shell.new_thread.limit.is_none());
    });
}
