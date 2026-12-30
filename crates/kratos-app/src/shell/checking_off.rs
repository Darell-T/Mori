use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use kratos_api_client::Followed;
use kratos_protocol::{
    AgentItem, CappedText, CommandPurpose, ItemStatus, LiveUpdate, Todo, TodoStatus, TurnId,
};

use super::{
    Shell,
    long_thread::{open_threads, settle},
};
use crate::{
    agent::Turn,
    live::{End, sample_event},
    provider::Provider,
    theme::{self, Glass, Palette},
    threads::Entry,
};

const LINE: &str = "live-line";
const ROOMY: f32 = 1_400.;
const FULL: f32 = 900.;

fn turn() -> TurnId {
    TurnId::new("turn".into())
}

fn hear(shell: &Entity<Shell>, updates: Vec<LiveUpdate>, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| {
        let turn = shell.threads[0].last_turn().expect("the agent works");
        for update in updates {
            turn.live.apply(Followed::Live(update));
        }
        cx.notify();
    });
    settle(cx);
}

fn plan(statuses: &[TodoStatus]) -> LiveUpdate {
    let step = |(at, &status): (usize, &TodoStatus)| Todo {
        text: format!("Step {at}"),
        status,
    };
    LiveUpdate::Todos {
        turn_id: turn(),
        todos: statuses.iter().enumerate().map(step).collect(),
    }
}

fn command(id: &str, status: ItemStatus) -> AgentItem {
    AgentItem::Command {
        id: id.into(),
        command: "cargo build".into(),
        purpose: CommandPurpose::Run,
        cwd: None,
        status,
        exit_code: None,
        output: CappedText::new("", 0),
        tests: None,
    }
}

fn runs(id: &str) -> LiveUpdate {
    LiveUpdate::ItemStarted {
        turn_id: turn(),
        item: command(id, ItemStatus::InProgress),
        reason: None,
    }
}

fn working(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = open_threads(cx, [2]);
    shell.update(cx, |shell, cx| {
        shell.threads[0].entries.push(Entry::Agent(Turn::live()));
        cx.notify();
    });
    cx.simulate_resize(size(px(1440.), px(ROOMY)));
    settle(cx);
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

const PLAN: [TodoStatus; 4] = [
    TodoStatus::Completed,
    TodoStatus::Completed,
    TodoStatus::InProgress,
    TodoStatus::Pending,
];
const STEPS: [&str; 3] = ["plan-done", "plan-current", "plan-next"];

#[gpui::test]
fn the_plan_is_one_line_in_the_chat_that_opens_and_folds_back(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    hear(&shell, vec![plan(&PLAN)], cx);
    assert!(has("live-count", cx) && has("live-dot", cx));
    assert!(STEPS.iter().all(|step| !has(step, cx)), "one line");
    let closed = cx.debug_bounds(LINE).expect("the line");
    click(LINE, cx);
    let [done, current, next] =
        STEPS.map(|step| cx.debug_bounds(step).unwrap_or_else(|| panic!("{step}")));
    let line = cx.debug_bounds(LINE).expect("the line");
    assert_eq!(line, closed, "it opens in place");
    assert!(line.bottom() <= done.top());
    assert!(done.bottom() <= current.top() && current.bottom() <= next.top());
    let spinner = cx.debug_bounds("live-dot").expect("the only spinner");
    assert!(
        current.contains(&spinner.center()),
        "it is on the step the agent is on: {spinner:?} {current:?}"
    );
    click(LINE, cx);
    assert!(STEPS.iter().all(|step| !has(step, cx)));
    let spinner = cx.debug_bounds("live-dot").expect("the spinner");
    assert!(
        cx.debug_bounds(LINE)
            .expect("it")
            .contains(&spinner.center())
    );
}

#[gpui::test]
fn opening_the_plan_at_the_end_of_a_full_chat_shows_all_of_it(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    cx.simulate_resize(size(px(1440.), px(FULL)));
    hear(&shell, vec![plan(&PLAN)], cx);
    let line = cx.debug_bounds(LINE).expect("the line");
    click(LINE, cx);
    let next = cx.debug_bounds("plan-next").expect("the last step");
    let composer = cx.debug_bounds("reply-box").expect("the message box");
    assert!(next.bottom() <= composer.top(), "{next:?} {composer:?}");
    click(LINE, cx);
    assert_eq!(cx.debug_bounds(LINE), Some(line), "it folds back");
}

#[gpui::test]
fn the_work_is_indented_under_the_step_it_belongs_to(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    hear(&shell, vec![runs("before"), plan(&PLAN), runs("c1")], cx);
    click(LINE, cx);
    assert!(!has("call-2-0", cx), "that was for an earlier step");
    let [current, next] =
        ["plan-current", "plan-next"].map(|step| cx.debug_bounds(step).expect("a step"));
    let call = cx.debug_bounds("call-2-1").expect("the command");
    assert!(current.bottom() <= call.top() && call.bottom() <= next.top());
    let indent = call.left() - current.left();
    assert!((px(20.)..=px(30.)).contains(&indent), "{indent:?}");
}

#[gpui::test]
fn the_open_plan_follows_the_agent_until_the_turn_ends(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    hear(&shell, vec![plan(&PLAN)], cx);
    click(LINE, cx);
    let before = cx.debug_bounds("plan-current").expect("the step");
    let last = [
        TodoStatus::Completed,
        TodoStatus::Completed,
        TodoStatus::Completed,
        TodoStatus::InProgress,
    ];
    hear(&shell, vec![plan(&last)], cx);
    let after = cx.debug_bounds("plan-current").expect("the next step");
    assert!(after.top() > before.top() && !has("plan-next", cx));
    shell.update(cx, |shell, cx| {
        shell.threads[0].last_turn().expect("a turn").live.end = Some(End::Done);
        cx.notify();
    });
    settle(cx);
    assert!(!has(LINE, cx) && STEPS.iter().all(|step| !has(step, cx)));
}

#[gpui::test]
fn nothing_about_the_work_is_above_the_message_box(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    let resting = cx.debug_bounds("reply-box").expect("the message box");
    let above = |cx: &mut VisualTestContext| {
        let composer = cx.debug_bounds("reply-box").expect("the message box");
        ["live-line", "test-row", "live-dot", "live-count"]
            .into_iter()
            .filter(|name| {
                cx.debug_bounds(name)
                    .is_some_and(|shown| composer.top() - shown.bottom() < px(100.))
            })
            .collect::<Vec<_>>()
    };
    assert!(above(cx).is_empty());
    hear(&shell, vec![plan(&PLAN), runs("c1")], cx);
    let run = crate::test_runs::samples::started("run-1");
    shell.update(cx, |shell, cx| {
        let batch = vec![Followed::Live(LiveUpdate::TestsStarted { run })];
        shell.apply_live_events(0, batch, cx);
        cx.notify();
    });
    settle(cx);
    assert!(has("test-row", cx) && has(LINE, cx));
    assert_eq!(above(cx), Vec::<&str>::new());
    assert_eq!(
        cx.debug_bounds("reply-box"),
        Some(resting),
        "the message box stays where it was"
    );
}

#[gpui::test]
fn only_the_newest_turn_says_what_goes_on(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    let ran = kratos_protocol::ThreadEventBody::ItemCompleted {
        turn_id: turn(),
        item: command("c1", ItemStatus::Completed),
        reason: None,
    };
    shell.update(cx, |shell, cx| {
        shell.threads[0].follow(sample_event(ran));
        cx.notify();
    });
    settle(cx);
    let fold_in_the_turn_before = |cx: &mut VisualTestContext| {
        let turn = cx.debug_bounds("entry-2").expect("the turn");
        cx.debug_bounds("steps")
            .is_some_and(|fold| turn.contains(&fold.center()))
    };
    assert!(has(LINE, cx) && !fold_in_the_turn_before(cx));
    shell.update(cx, |shell, cx| {
        shell.threads[0].entries.push(Entry::Agent(Turn::live()));
        cx.notify();
    });
    settle(cx);
    let line = cx.debug_bounds(LINE).expect("the line");
    let newest = cx.debug_bounds("entry-3").expect("the newest turn");
    assert!(newest.contains(&line.center()), "{newest:?} {line:?}");
    assert!(fold_in_the_turn_before(cx), "that one is over");
}

#[gpui::test]
fn the_status_waits_out_an_approval_and_comes_back(cx: &mut TestAppContext) {
    let (shell, cx) = working(cx);
    hear(&shell, vec![plan(&PLAN)], cx);
    let approval = crate::approval_box::sample_command("cargo test");
    let id = approval.id.clone();
    let follow = |event, cx: &mut VisualTestContext| {
        shell.update(cx, |shell, cx| {
            shell.threads[0].follow(sample_event(event));
            cx.notify();
        });
        settle(cx);
    };
    follow(
        kratos_protocol::ThreadEventBody::ApprovalRequested { approval },
        cx,
    );
    assert!(has("approval-box", cx) && !has(LINE, cx) && !has("live-dot", cx));
    let decision = kratos_protocol::ApprovalDecision::Accept;
    follow(
        kratos_protocol::ThreadEventBody::ApprovalDecided {
            approval_id: id,
            decision,
        },
        cx,
    );
    assert!(!has("approval-box", cx) && has(LINE, cx));
}

#[gpui::test]
fn every_agent_has_the_same_green_spinner_and_a_plain_message_box(cx: &mut TestAppContext) {
    let was = theme::current();
    let (shell, cx) = working(cx);
    for palette in [Palette::KRATOS_DARK, Palette::KRATOS_LIGHT] {
        theme::set(palette, Glass::Solid);
        let green = theme::working();
        assert!(green.g > green.r && green.g > green.b, "{green:?}");
        assert_eq!(green, theme::dark_or_light(0x48C78E, 0x1E9E68));
        for focused in [false, true] {
            let outline = crate::composer::outline_color(focused);
            assert!(
                outline.r == outline.g && outline.g == outline.b,
                "{outline:?} is nobody's color"
            );
        }
    }
    theme::set(was, Glass::Solid);
    let place = cx.debug_bounds("live-dot").expect("the spinner");
    for agent in Provider::ALL {
        shell.update(cx, |shell, cx| {
            shell.threads[0].defaults.model = agent.default_model();
            cx.notify();
        });
        settle(cx);
        assert_eq!(cx.debug_bounds("live-dot"), Some(place), "{agent:?}");
    }
}
