use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point, px, size};
use kratos_api_client::Followed;
use kratos_protocol::{LiveUpdate, Todo, TodoStatus, TurnId};

use super::{
    Shell,
    long_thread::{open_threads, settle},
};
use crate::{
    agent::Turn,
    live::End,
    theme::{self, Glass, Palette},
    threads::{Entry, Place},
};

const LIST: &str = "checklist";
const COUNT: &str = "live-todo-count";

#[derive(Clone, Copy)]
struct Steps {
    finished: usize,
    current: usize,
    left: usize,
}

fn steps(finished: usize, current: usize, left: usize) -> Steps {
    Steps {
        finished,
        current,
        left,
    }
}

impl Steps {
    fn send(self, shell: &Entity<Shell>, cx: &mut VisualTestContext) {
        let some = |count, status| {
            (0..count).map(move |at| Todo {
                text: format!("Step {at}"),
                status,
            })
        };
        let todos = some(self.finished, TodoStatus::Completed)
            .chain(some(self.current, TodoStatus::InProgress))
            .chain(some(self.left, TodoStatus::Pending))
            .collect();
        shell.update(cx, |shell, cx| {
            let turn = shell.threads[0].last_turn().expect("the agent works");
            turn.live.apply(Followed::Live(LiveUpdate::Todos {
                turn_id: TurnId::new("turn".into()),
                todos,
            }));
            cx.notify();
        });
        settle(cx);
    }
}

fn working_on(steps: Steps, cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = open_threads(cx, [2, 2]);
    shell.update(cx, |shell, cx| {
        shell.threads[0].entries.push(Entry::Agent(Turn::live()));
        cx.notify();
    });
    steps.send(&shell, cx);
    (shell, cx)
}

fn click(name: &'static str, cx: &mut VisualTestContext) {
    let place = cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("{name} is drawn"));
    cx.simulate_click(place.center(), Modifiers::none());
    settle(cx);
}

fn has(name: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(name).is_some()
}

fn height(cx: &mut VisualTestContext) -> f32 {
    cx.debug_bounds(LIST).expect("the list").size.height.into()
}

#[gpui::test]
fn the_list_starts_closed_and_opens_above_its_line(cx: &mut TestAppContext) {
    let (_, cx) = working_on(steps(1, 1, 1), cx);
    assert!(!has(LIST, cx));
    assert!(has("live-todo-step", cx), "closed, it names the step");
    click(COUNT, cx);
    let list = cx.debug_bounds(LIST).expect("the list");
    let line = cx.debug_bounds("live-line").expect("the live line");
    assert!(list.bottom() <= line.top(), "{list:?} {line:?}");
    assert!(!has("live-todo-step", cx), "the step is not written twice");
    click(COUNT, cx);
    assert!(!has(LIST, cx));
    assert!(has("live-todo-step", cx));
}

#[gpui::test]
fn only_two_or_more_steps_fold_into_one_row(cx: &mut TestAppContext) {
    let (shell, cx) = working_on(steps(1, 1, 4), cx);
    click(COUNT, cx);
    let whole = height(cx);
    assert!(!has("checklist-finished", cx) && !has("checklist-later", cx));
    steps(2, 1, 5).send(&shell, cx);
    assert!(has("checklist-finished", cx) && has("checklist-later", cx));
    assert!(!has("checklist-done", cx));
    assert_eq!(
        height(cx),
        whole,
        "one row, the current step, three next, one row"
    );
}

#[gpui::test]
fn a_click_on_a_folded_row_shows_its_steps_in_place(cx: &mut TestAppContext) {
    let (_, cx) = working_on(steps(3, 1, 5), cx);
    click(COUNT, cx);
    let folded = height(cx);
    click("checklist-finished", cx);
    assert!(has("checklist-done", cx) && !has("checklist-finished", cx));
    assert!(has("checklist-later", cx), "the other row stays folded");
    assert_eq!(height(cx), folded + 60.);
    click("checklist-later", cx);
    assert!(has("checklist-done", cx) && !has("checklist-later", cx));
    click(COUNT, cx);
    click(COUNT, cx);
    assert_eq!(height(cx), folded, "it opens folded again");
}

#[gpui::test]
fn a_list_with_no_current_step_still_opens(cx: &mut TestAppContext) {
    let (shell, cx) = working_on(steps(0, 0, 3), cx);
    assert!(!has("live-todo-step", cx));
    click(COUNT, cx);
    assert!(has("checklist-next", cx) && !has("checklist-current", cx));
    steps(3, 0, 0).send(&shell, cx);
    assert!(has("checklist-finished", cx) && !has("checklist-next", cx));
    click("checklist-finished", cx);
    assert!(has("checklist-done", cx));
}

#[gpui::test]
fn the_open_list_follows_the_agent_until_there_is_none(cx: &mut TestAppContext) {
    let (shell, cx) = working_on(steps(0, 1, 2), cx);
    click(COUNT, cx);
    let before = cx.debug_bounds("checklist-current").expect("the step");
    steps(1, 1, 1).send(&shell, cx);
    let after = cx.debug_bounds("checklist-current").expect("the next step");
    assert!(after.top() > before.top(), "{before:?} {after:?}");
    steps(0, 0, 0).send(&shell, cx);
    assert!(!has(LIST, cx) && !has("live-todo", cx));
    steps(0, 1, 2).send(&shell, cx);
    assert!(!has(LIST, cx), "a new list starts closed");
}

#[gpui::test]
fn a_click_outside_or_escape_closes_the_list(cx: &mut TestAppContext) {
    let (_, cx) = working_on(steps(1, 1, 1), cx);
    click(COUNT, cx);
    cx.simulate_click(point(px(400.), px(120.)), Modifiers::none());
    settle(cx);
    assert!(!has(LIST, cx));
    click(COUNT, cx);
    assert!(has(LIST, cx));
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(!has(LIST, cx));
}

#[gpui::test]
fn the_list_closes_when_you_leave_the_chat_or_the_turn_ends(cx: &mut TestAppContext) {
    let (shell, cx) = working_on(steps(1, 1, 1), cx);
    let go_to = |id, cx: &mut VisualTestContext| {
        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(Place::Thread(id), window, cx)
        });
        settle(cx);
    };
    click(COUNT, cx);
    go_to(1, cx);
    assert!(!has(LIST, cx));
    go_to(0, cx);
    assert!(has(COUNT, cx) && !has(LIST, cx));
    click(COUNT, cx);
    shell.update(cx, |shell, cx| {
        shell.threads[0].last_turn().expect("a turn").live.end = Some(End::Done);
        cx.notify();
    });
    settle(cx);
    assert!(!has(LIST, cx) && !has(COUNT, cx));
}

#[gpui::test]
fn a_long_list_fits_a_small_window_in_both_themes(cx: &mut TestAppContext) {
    let (_, cx) = working_on(steps(30, 1, 30), cx);
    cx.simulate_resize(size(px(640.), px(420.)));
    settle(cx);
    let was = theme::current();
    for palette in [Palette::KRATOS_DARK, Palette::KRATOS_LIGHT] {
        theme::set(palette, Glass::Solid);
        click(COUNT, cx);
        click("checklist-finished", cx);
        let list = cx.debug_bounds("menu").expect("the list");
        assert!(list.top() >= px(0.) && list.left() >= px(0.), "{list:?}");
        assert!(list.right() <= px(640.), "{list:?}");
        let line = cx.debug_bounds("live-line").expect("the live line");
        assert!(list.bottom() <= line.top(), "{list:?} {line:?}");
        click(COUNT, cx);
    }
    theme::set(was, Glass::Solid);
}

#[gpui::test]
fn the_open_checklist_stays_closed_after_an_approval_appears_and_finishes(cx: &mut TestAppContext) {
    let (shell, cx) = working_on(steps(1, 1, 1), cx);
    click(COUNT, cx);
    assert!(has(LIST, cx));

    let approval = crate::approval_box::sample_command("cargo test");
    let id = approval.id.clone();
    shell.update(cx, |shell, cx| {
        shell.threads[0].follow(crate::live::sample_event(
            kratos_protocol::ThreadEventBody::ApprovalRequested { approval },
        ));
        cx.notify();
    });
    settle(cx);
    assert!(!has(LIST, cx), "approval box replaced the live line");

    shell.update(cx, |shell, cx| {
        shell.threads[0].follow(crate::live::sample_event(
            kratos_protocol::ThreadEventBody::ApprovalDecided {
                approval_id: id,
                decision: kratos_protocol::ApprovalDecision::Accept,
            },
        ));
        cx.notify();
    });
    settle(cx);
    assert!(
        !has(LIST, cx),
        "checklist popped back open after approval settled"
    );
}
