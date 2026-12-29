use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Div, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use crate::{
    agent::{
        Act,
        command_row::{
            CommandRow, Opens, Outcome, newest_lines, output_block, output_lines, under_the_row,
        },
    },
    live::StepTime,
    markdown::Scope,
    proof::failed_tests,
    proof_line::shown_failed_test,
    test_runs::{RunShows, RunningTest, TestsAct},
    theme,
    ui::{self, Fold},
};

const NO_ENTRY: usize = 0;

type OnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

fn on_click(what: TestsAct, scope: &Scope) -> OnClick {
    let act = scope.act.clone();
    Rc::new(move |_, window, cx| act(NO_ENTRY, Act::Tests(what), window, cx))
}

fn outcome(run: &RunningTest) -> Outcome {
    match (run.counts.passed_words(), run.newest_line()) {
        (Some(_), _) => Outcome::Tests(run.counts),
        (None, line) if line.is_empty() => Outcome::Unknown,
        (None, line) => Outcome::Says(line),
    }
}

pub(crate) fn test_row(run: &RunningTest, scope: &Scope) -> AnyElement {
    let is_open = run.shows != RunShows::OneLine;
    let look = CommandRow {
        command: run.command.clone(),
        name: "tests".into(),
        outcome: outcome(run),
        time: StepTime::Since(run.since),
        opens: Opens::By(Fold::of(is_open)),
    };
    let open = on_click(TestsAct::OpenOrClose, scope);
    let stop = on_click(TestsAct::Stop, scope);
    let words = div()
        .id("open-tests")
        .debug_selector(|| "open-tests".to_owned())
        .tab_index(0)
        .flex_1()
        .min_w_0()
        .rounded(px(6.))
        .text_color(theme::text_soft())
        .hover(|style| style.text_color(theme::text()))
        .cursor_pointer()
        .on_click(move |click, window, cx| open(click, window, cx))
        .child(look.drawn());
    let line = div()
        .debug_selector(|| "test-row".to_owned())
        .w_full()
        .flex()
        .items_center()
        .gap(px(4.))
        .child(words)
        .child(
            ui::text_button("stop-tests", "Stop")
                .debug_selector(|| "stop-tests".to_owned())
                .tab_index(0)
                .on_click(move |click, window, cx| {
                    cx.stop_propagation();
                    stop(click, window, cx);
                }),
        );
    let problem = run.why_not_stopped.clone().map(|problem| {
        div()
            .debug_selector(|| "tests-not-stopped".to_owned())
            .text_color(theme::coral())
            .child(problem)
    });
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(line)
        .when(is_open, |row| row.child(output_of(run, scope)))
        .children(problem)
        .into_any_element()
}

fn output_of(run: &RunningTest, scope: &Scope) -> Div {
    let shows_all = run.shows == RunShows::EveryFailedTest;
    let more_or_fewer = on_click(TestsAct::MoreOrFewerTests, scope);
    let failed: Vec<AnyElement> = failed_tests(&run.failed_tests, shows_all)
        .into_iter()
        .filter_map(|row| {
            let toggle = more_or_fewer.clone();
            shown_failed_test(row, move |click, window, cx| toggle(click, window, cx))
        })
        .collect();
    theme::on_card(|| {
        under_the_row()
            .debug_selector(|| "test-details".to_owned())
            .when(!failed.is_empty(), |shown| {
                shown.child(
                    div()
                        .debug_selector(|| "names-failed-so-far".to_owned())
                        .children(failed),
                )
            })
            .child(output_block(
                "output-of-tests".to_owned(),
                scope.style,
                output_lines(&newest_lines(&run.output), "No output yet"),
            ))
    })
}
