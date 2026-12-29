use std::path::PathBuf;

use gpui::{Entity, Focusable as _, Modifiers, TestAppContext, VisualTestContext, px, size};

use super::{
    Shell,
    long_thread::{open_threads, settle},
};
use crate::{
    side_panel::PanelTab,
    threads::{ProjectPlace, WorkspaceTarget},
};

fn open(menu: &'static str, cx: &mut VisualTestContext) {
    open_popup(menu, "menu", cx);
}

fn open_popup(menu: &'static str, popup: &'static str, cx: &mut VisualTestContext) {
    let button = cx.debug_bounds(menu).expect("the button is drawn");
    cx.simulate_click(button.center(), Modifiers::default());
    settle(cx);
    assert!(cx.debug_bounds(popup).is_some(), "{menu} opens {popup}");
}

fn typed(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    shell.read_with(cx, |shell, cx| shell.reply.read(cx).value().to_string())
}

#[gpui::test]
fn escape_closes_the_open_menu_and_leaves_the_panel(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2]);
    cx.simulate_resize(size(px(1360.), px(1000.)));
    shell.update(cx, |shell, cx| {
        shell.thread_mut(0).expect("the thread").workspace = WorkspaceTarget::Project {
            name: "Kratos".into(),
            folder: PathBuf::from("nowhere"),
            place: ProjectPlace::LocalCheckout,
        };
        shell.show_tab(PanelTab::Changes);
        cx.notify();
    });
    settle(cx);
    settle(cx);

    let popups = [
        ("access", "menu"),
        ("model-picker", "menu"),
        ("session-card-toggle", "session-card"),
    ];
    for (count, (menu, popup)) in (1..).zip(popups) {
        open_popup(menu, popup, cx);
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(cx.debug_bounds(popup).is_none(), "{menu} closes");
        assert!(shell.read_with(cx, |shell, _| shell.panes.dock.is_panel_open()));

        cx.simulate_input("a");
        assert_eq!(typed(&shell, cx), "a".repeat(count), "after {menu}");
    }

    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(!shell.read_with(cx, |shell, _| shell.panes.dock.is_panel_open()));
    cx.simulate_input("a");
    assert_eq!(typed(&shell, cx), "aaaa");
}

#[gpui::test]
fn enter_sends_the_message_after_plan_mode_was_switched_in_the_menu(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2]);
    open("access", cx);
    let plan = cx
        .debug_bounds("plan-switch")
        .expect("the plan row is drawn");
    cx.simulate_click(plan.center(), Modifiers::default());
    settle(cx);
    cx.simulate_keystrokes("escape");
    settle(cx);

    shell.update_in(cx, |shell, window, cx| {
        assert!(shell.reply.focus_handle(cx).is_focused(window));
    });
    cx.simulate_input("go");
    cx.simulate_keystrokes("enter");
    assert_eq!(typed(&shell, cx), "");
    assert!(shell.read_with(cx, |shell, _| {
        shell.current().is_some_and(|thread| thread.defaults.plan)
    }));
}
