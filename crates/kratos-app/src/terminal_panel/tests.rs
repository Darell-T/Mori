use std::{
    thread,
    time::{Duration, Instant},
};

use alacritty_terminal::{
    grid::Dimensions as _,
    index::{Column, Line, Point as GridPoint},
};
use std::{cell::RefCell, rc::Rc};

use gpui::{
    Entity, EntityInputHandler as _, Modifiers, MouseButton, TestAppContext, VisualTestContext,
    point, px,
};

use super::{TerminalEvent, TerminalPanel};
use crate::{
    code::CodeStyle,
    terminal::{self, ShellKind},
    theme::Appearance,
};

#[gpui::test]
fn changing_terminal_style_updates_colors_and_hit_testing(cx: &mut TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_, cx| {
        TerminalPanel::new(Default::default(), &CodeStyle::kratos(Appearance::Dark), cx)
    });
    panel.update(cx, |panel, _| {
        let mut light = CodeStyle::kratos(Appearance::Light);
        light.terminal_size = 20.;
        panel.grid.set(gpui::Bounds::new(
            point(px(0.), px(0.)),
            gpui::size(px(160.), px(120.)),
        ));
        let position = point(px(8.), px(40.));
        assert_eq!(panel.cell_at(position, 0).0.line, Line(2));
        panel.set_style(&light);
        assert_eq!(panel.style.palette, light.palette);
        assert_eq!(panel.cell_at(position, 0).0.line, Line(1));
    });
}

fn shell() -> ShellKind {
    terminal::shells()
        .into_iter()
        .find(|shell| ["Command Prompt", "bash", "sh", "zsh"].contains(&shell.name))
        .expect("a test machine has cmd or a POSIX shell")
}

fn screen(panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext) -> String {
    panel.read_with(cx, |panel, _| {
        let session = panel.session().expect("the shell runs");
        let session = session.borrow();
        let term = session.term.lock();
        let bottom = term.screen_lines() as i32 - 1;
        term.bounds_to_string(
            GridPoint::new(Line(-(term.history_size() as i32)), Column(0)),
            GridPoint::new(Line(bottom), term.last_column()),
        )
    })
}

fn wait_for(
    panel: &Entity<TerminalPanel>,
    cx: &mut VisualTestContext,
    what: &str,
    done: impl Fn(&str) -> bool,
) {
    let started = Instant::now();
    loop {
        cx.run_until_parked();
        let shown = screen(panel, cx);
        if done(&shown) {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "waited for {what}; the terminal shows:\n{shown}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

fn open(cx: &mut TestAppContext) -> (Entity<TerminalPanel>, &mut VisualTestContext) {
    let folder = std::env::current_dir().expect("the tests run in a folder");
    cx.executor().allow_parking();
    let (panel, cx) = cx.add_window_view(|_, cx| {
        let mut panel = TerminalPanel::new(folder, &CodeStyle::kratos(Appearance::Dark), cx);
        panel.start(&shell(), cx);
        panel
    });
    cx.update(|window, cx| panel.read(cx).focus.clone().focus(window, cx));
    wait_for(&panel, cx, "the prompt", |shown| {
        shown.contains('>') || shown.contains('$')
    });
    (panel, cx)
}

#[gpui::test]
fn typed_text_and_what_an_input_method_commits_reach_the_shell(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    cx.simulate_input("echo kratos-");
    panel.update_in(cx, |panel, window, cx| {
        panel.replace_and_mark_text_in_range(None, "nihon", None, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.composing.clone()),
        Some("nihon".into())
    );
    assert!(
        !screen(&panel, cx).contains("nihon"),
        "the shell sees nothing until the input method commits"
    );
    panel.update_in(cx, |panel, window, cx| {
        panel.replace_text_in_range(None, "日本", window, cx);
    });
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.composing.clone()),
        None
    );
    cx.simulate_keystrokes("enter");
    wait_for(&panel, cx, "the echoed line", |shown| {
        shown.matches("kratos-日本").count() >= 2
    });
}

#[gpui::test]
fn a_narrow_terminal_shortens_its_name_beside_send_to_chat(cx: &mut TestAppContext) {
    let (_panel, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(330.), gpui::px(300.)));
    cx.run_until_parked();
    let tab = cx.debug_bounds("terminal-tab").expect("the terminal's tab");
    let send = cx
        .debug_bounds("send-terminal-to-chat")
        .expect("Send to chat");
    assert!(tab.right() <= send.left(), "{tab:?} runs under {send:?}");
}

#[gpui::test]
fn the_search_finds_printed_text_and_typing_goes_to_it_not_the_shell(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    cx.simulate_input("echo needle-one");
    cx.simulate_keystrokes("enter");
    wait_for(&panel, cx, "the echo", |shown| {
        shown.matches("needle-one").count() >= 2
    });
    cx.simulate_keystrokes("ctrl-shift-f");
    cx.simulate_input("needle");
    let (query, found) = panel.read_with(cx, |panel, _| {
        let search = panel
            .search
            .as_ref()
            .expect("Ctrl+Shift+F opens the search");
        (search.query.clone(), search.found_match().cloned())
    });
    assert_eq!(query, "needle");
    let found = found.expect("the search found the echoed word");
    assert_eq!(
        found.end().column.0 - found.start().column.0 + 1,
        "needle".len()
    );
    let before = screen(&panel, cx);
    cx.simulate_keystrokes("escape");
    assert!(panel.read_with(cx, |panel, _| panel.search.is_none()));
    assert_eq!(
        before.matches("needle").count(),
        screen(&panel, cx).matches("needle").count(),
        "what the search typed never reached the shell"
    );
}

#[gpui::test]
fn ctrl_click_on_a_printed_path_opens_the_file_at_its_line(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    let opened = Rc::new(RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let opened = opened.clone();
        cx.subscribe(&panel, move |_, event: &TerminalEvent, _| {
            if let TerminalEvent::Open(link) = event {
                opened
                    .borrow_mut()
                    .push((link.path.to_string(), link.line()));
            }
        })
        .detach();
    });
    cx.simulate_input("echo src/main.rs:5");
    cx.simulate_keystrokes("enter");
    wait_for(&panel, cx, "the printed path", |shown| {
        shown.lines().any(|line| line.trim() == "src/main.rs:5")
    });
    let at = panel.read_with(cx, |panel, _| {
        let session = panel.session().expect("the shell runs");
        let session = session.borrow();
        let term = session.term.lock();
        let row = (0..term.screen_lines() as i32)
            .find(|&row| {
                let line = Line(row);
                let text = term.bounds_to_string(
                    GridPoint::new(line, Column(0)),
                    GridPoint::new(line, term.last_column()),
                );
                text.trim() == "src/main.rs:5"
            })
            .expect("the path is on screen");
        let grid = panel.grid.get();
        let cell = panel.cell.get();
        point(
            grid.origin.x + px(cell * 3.5),
            grid.origin.y + px(panel.style.line_height * (row as f32 + 0.5)),
        )
    });
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::secondary_key());
    cx.run_until_parked();
    assert_eq!(
        opened.take(),
        [("src/main.rs".to_owned(), Some(5))],
        "a path nobody pointed at before opens too"
    );
    cx.simulate_mouse_move(at, None, Modifiers::secondary_key());
    cx.run_until_parked();
    assert!(
        panel.read_with(cx, |panel, _| panel.link.is_some()),
        "holding Ctrl over the path underlines it"
    );
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::secondary_key());
    assert_eq!(*opened.borrow(), [("src/main.rs".to_owned(), Some(5))]);
}

#[gpui::test]
fn each_folder_keeps_its_own_terminals(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    let first = panel.read_with(cx, |panel, _| panel.folder.clone());
    let other = tempfile::tempdir().expect("a temp folder");
    panel.update(cx, |panel, cx| {
        panel.set_folder(other.path().to_path_buf(), cx);
        assert!(
            panel.session().is_none(),
            "the other folder has no terminal yet"
        );
        panel.set_folder(first, cx);
        assert!(
            panel.session().is_some(),
            "the first terminal is still there"
        );
    });
}

#[gpui::test]
fn a_set_up_command_waits_for_enter_in_every_shell(cx: &mut TestAppContext) {
    use crate::{
        agent_check::Step,
        connect::{SetUp, made_up},
        provider::Provider,
        terminal::ShellFamily,
    };
    let (panel, cx) = open(cx);
    let ended = Rc::new(RefCell::new(0));
    let heard = ended.clone();
    let _listen = cx.update(|_, cx| {
        cx.subscribe(&panel, move |_, event: &TerminalEvent, _| {
            if matches!(event, TerminalEvent::SetUpEnded(_)) {
                *heard.borrow_mut() += 1;
            }
        })
    });
    let shells: Vec<_> = terminal::shells().into_iter().enumerate().collect();
    let mut runs = 0;
    for (index, shell) in shells {
        if shell.family == ShellFamily::Wsl {
            continue;
        }
        panel.update_in(cx, |panel, window, cx| {
            panel.set_default(index);
            let set_up = SetUp {
                connection: made_up(Provider::Claude),
                step: Step::SignIn,
            };
            panel.begin(set_up, window, cx);
        });
        let started = Instant::now();
        while panel
            .read_with(cx, |panel, _| panel.set_up_hint())
            .is_none()
        {
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "{} never got the command",
                shell.name
            );
            thread::sleep(Duration::from_millis(50));
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_millis(50));
        }
        wait_for(&panel, cx, "the typed command", |shown| {
            shown.contains("echo kratos-signs-in")
        });
        thread::sleep(Duration::from_millis(500));
        cx.run_until_parked();
        let printed = |shown: &str| shown.matches("kratos-signs-in").count();
        assert_eq!(printed(&screen(&panel, cx)), 1, "{} ran it", shell.name);
        assert_eq!(*ended.borrow(), runs);

        cx.simulate_keystrokes("enter");
        wait_for(&panel, cx, "its output", |shown| printed(shown) == 2);
        runs += 1;
        let started = Instant::now();
        while *ended.borrow() < runs {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "{} did not say the command ended",
                shell.name
            );
            thread::sleep(Duration::from_millis(50));
            cx.run_until_parked();
        }
    }
}

#[gpui::test]
fn an_action_runs_in_its_own_tab_and_uses_it_again(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    panel.update_in(cx, |panel, window, cx| {
        let name = shell().name;
        let index = panel.shell_names().iter().position(|shown| *shown == name);
        panel.set_default(index.expect("the shell is offered"));
        panel.run_action("echo from-action", window, cx);
        assert_eq!(panel.tabs.len(), 2, "your own tab is left alone");
    });
    wait_to_run(&panel, cx, "from-action");
    panel.update_in(cx, |panel, window, cx| {
        panel.run_action("echo once-more", window, cx);
        assert_eq!(panel.tabs.len(), 2, "a tab at rest is used again");
    });
    wait_to_run(&panel, cx, "once-more");
}

fn wait_to_run(panel: &Entity<TerminalPanel>, cx: &mut VisualTestContext, said: &str) {
    let started = Instant::now();
    loop {
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        let shown = screen(panel, cx);
        let is_at_rest = panel.read_with(cx, |panel, _| panel.tab_at_rest().is_some());
        if shown.matches(said).count() >= 2 && is_at_rest {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "waited for {said}; the terminal shows:\n{shown}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}
