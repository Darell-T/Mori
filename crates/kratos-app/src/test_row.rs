use std::time::{Duration, SystemTime};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, ClickEvent, Context, Div, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Task,
    Window, div, px,
};

use crate::{
    agent::newest_lines,
    assets::Icon,
    frost::{drop_shadow, floating_card},
    live_line::clock_words,
    loading_animation::grid,
    proof::failed_tests,
    proof_line::{output_box, plain_row, shown_failed_test},
    test_runs::{Counts, RunningTest, StartedBy},
    theme::{self, Backing},
    threads::ThreadId,
    ui,
};

const HEIGHT: f32 = 36.;
const RADIUS: f32 = 11.;
const SPINNER: f32 = 13.;
const DETAILS_HEIGHT: f32 = 320.;

pub(crate) struct TestRow {
    chat: Option<ThreadId>,
    runs: Vec<RunningTest>,
    backing: Backing,
    opened: Vec<Opened>,
    next_second: Task<()>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Opened {
    Row,
    OutputOf(StartedBy),
    EveryFailedTestOf(StartedBy),
}

pub(crate) struct StopTests {
    pub(crate) chat: ThreadId,
}

impl EventEmitter<StopTests> for TestRow {}

impl TestRow {
    pub(crate) fn new() -> Self {
        Self {
            chat: None,
            runs: Vec::new(),
            backing: Backing::Glass,
            opened: Vec::new(),
            next_second: Task::ready(()),
        }
    }

    pub(crate) fn show(
        &mut self,
        chat: Option<ThreadId>,
        runs: Vec<RunningTest>,
        backing: Backing,
    ) {
        if self.chat != chat || runs.is_empty() {
            self.opened.clear();
        }
        self.chat = chat;
        self.runs = runs;
        self.backing = backing;
    }

    pub(crate) fn is_shown(&self) -> bool {
        !self.runs.is_empty()
    }

    fn toggle(
        what: Opened,
        cx: &Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + use<> {
        let row = cx.weak_entity();
        move |_, _, cx| {
            row.update(cx, |row, cx| {
                ui::toggle_item(&mut row.opened, what.clone());
                cx.notify();
            })
            .ok();
        }
    }

    fn can_open(&self) -> bool {
        match self.runs.as_slice() {
            [only] => !only.newest_line().is_empty(),
            several => !several.is_empty(),
        }
    }

    fn is_open(&self, what: &Opened) -> bool {
        self.opened.contains(what)
    }

    fn stop_button(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let chat = self.chat;
        ui::text_button("stop-tests", "Stop")
            .debug_selector(|| "stop-tests".to_owned())
            .tab_index(0)
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                if let Some(chat) = chat {
                    cx.emit(StopTests { chat });
                }
            }))
    }

    fn closed(&self, now: SystemTime, cx: &Context<Self>) -> Div {
        let total = self.runs.iter().map(|run| run.counts);
        let total = total.reduce(Counts::and).unwrap_or_default();
        let since = self.runs.iter().map(|run| run.since).min().unwrap_or(now);
        let (name, progress) = match self.runs.as_slice() {
            [only] => (
                command_name(only.command.clone()),
                progress(only.counts, only.newest_line()),
            ),
            several => (
                div()
                    .flex_none()
                    .child(format!("Running {} test commands", several.len())),
                progress(total, SharedString::default()),
            ),
        };
        let stops = matches!(
            self.runs.as_slice(),
            [RunningTest {
                started_by: StartedBy::Kratos,
                ..
            }]
        );
        let words = div()
            .id("open-tests")
            .debug_selector(|| "open-tests".to_owned())
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(px(9.))
            .child(grid(theme::text(), SPINNER))
            .child(name)
            .child(progress)
            .child(clock(since, now))
            .when(self.can_open(), |words| {
                words
                    .tab_index(0)
                    .cursor_pointer()
                    .on_click(Self::toggle(Opened::Row, cx))
                    .child(chevron(self.is_open(&Opened::Row)))
            });
        div()
            .h(px(HEIGHT))
            .pl(px(12.))
            .pr(px(if stops { 5. } else { 12. }))
            .flex()
            .items_center()
            .gap(px(4.))
            .child(words)
            .when(stops, |row| row.child(self.stop_button(cx)))
    }

    fn details(&self, now: SystemTime, cx: &Context<Self>) -> Vec<AnyElement> {
        match self.runs.as_slice() {
            [only] => self.inside(only, 0, cx),
            several => several
                .iter()
                .enumerate()
                .flat_map(|(at, run)| self.one_of_several(run, at, now, cx))
                .collect(),
        }
    }

    fn one_of_several(
        &self,
        run: &RunningTest,
        at: usize,
        now: SystemTime,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let what = Opened::OutputOf(run.started_by.clone());
        let is_open = self.is_open(&what);
        let row = plain_row()
            .id(("one-test-command", at))
            .debug_selector(move || format!("test-command-{at}"))
            .tab_index(0)
            .cursor_pointer()
            .hover(|style| style.bg(theme::hover()))
            .on_click(Self::toggle(what, cx))
            .child(command_name(run.command.clone()))
            .child(progress(run.counts, run.newest_line()))
            .child(clock(run.since, now))
            .when(run.started_by == StartedBy::Kratos, |row| {
                row.child(self.stop_button(cx))
            })
            .child(chevron(is_open));
        let mut shown = vec![row.into_any_element()];
        if is_open {
            shown.extend(self.inside(run, at, cx));
        }
        shown
    }

    fn inside(&self, run: &RunningTest, at: usize, cx: &Context<Self>) -> Vec<AnyElement> {
        let every_test = Opened::EveryFailedTestOf(run.started_by.clone());
        let rows = failed_tests(&run.failed_tests, self.is_open(&every_test));
        let failed: Vec<AnyElement> = rows
            .into_iter()
            .filter_map(|row| {
                let toggle = Self::toggle(every_test.clone(), cx);
                shown_failed_test(row, toggle)
            })
            .collect();
        let list = (!failed.is_empty()).then(|| {
            div()
                .id(("tests-failed-so-far", at))
                .debug_selector(|| "names-failed-so-far".to_owned())
                .py(px(4.))
                .children(failed)
                .into_any_element()
        });
        list.into_iter().chain(output_of(run, at)).collect()
    }

    fn tick_without_motion(&mut self, cx: &Context<Self>) {
        self.next_second = if cx.reduce_motion() && self.is_shown() {
            cx.spawn(async move |row, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                row.update(cx, |_, cx| cx.notify()).ok();
            })
        } else {
            Task::ready(())
        };
    }
}

impl Render for TestRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tick_without_motion(cx);
        if !self.is_shown() {
            return div();
        }
        let now = SystemTime::now();
        let shown = theme::drawn_over(self.backing, || {
            let details = self.is_open(&Opened::Row).then(|| {
                crate::motion::scrolls_inside(
                    div()
                        .id("test-details")
                        .debug_selector(|| "test-details".to_owned())
                        .max_h(px(DETAILS_HEIGHT))
                        .overflow_y_scroll()
                        .children(self.details(now, cx)),
                )
            });
            let mut problems = self.runs.iter().map(|run| &run.why_not_stopped);
            let problem = problems.find_map(Clone::clone).map(|problem| {
                div()
                    .debug_selector(|| "tests-not-stopped".to_owned())
                    .px(px(12.))
                    .pt(px(8.))
                    .text_color(theme::coral())
                    .child(problem)
            });
            let row = div()
                .debug_selector(|| "test-row".to_owned())
                .occlude()
                .w_full()
                .flex()
                .flex_col()
                .text_size(px(13.))
                .text_color(theme::text_soft())
                .children(details)
                .children(problem)
                .child(self.closed(now, cx));
            floating_card(RADIUS, drop_shadow(6., 18., 0.3), row)
        });
        div().w_full().child(shown)
    }
}

fn command_name(command: SharedString) -> Div {
    div()
        .min_w_0()
        .max_w(px(280.))
        .truncate()
        .font_family(theme::MONO_FONT)
        .text_size(px(12.5))
        .text_color(theme::text())
        .child(command)
}

fn progress(counts: Counts, newest_line: SharedString) -> Div {
    let words = div()
        .debug_selector(|| "test-progress".to_owned())
        .flex_1()
        .min_w_0()
        .flex()
        .gap(px(7.))
        .text_color(theme::text_muted());
    match counts.passed_words() {
        Some(passed) => {
            words
                .child(div().flex_none().child(passed))
                .children(counts.failed_words().map(|failed| {
                    div()
                        .debug_selector(|| "tests-failed-so-far".to_owned())
                        .flex_none()
                        .text_color(theme::coral())
                        .child(failed)
                }))
        }
        None => words.child(div().min_w_0().truncate().child(newest_line)),
    }
}

fn clock(since: SystemTime, now: SystemTime) -> Div {
    let seconds = now.duration_since(since).unwrap_or_default().as_secs();
    div()
        .flex_none()
        .text_color(theme::text_muted())
        .child(clock_words(seconds))
}

fn chevron(is_open: bool) -> impl IntoElement {
    let icon = if is_open {
        Icon::CHEVRON_DOWN
    } else {
        Icon::CHEVRON_RIGHT
    };
    icon.render(12., theme::text_muted())
}

fn output_of(run: &RunningTest, at: usize) -> Option<AnyElement> {
    let output = newest_lines(run.output.trim_end());
    (!output.is_empty())
        .then(|| output_box(("test-row-output", at).into(), &output).into_any_element())
}
