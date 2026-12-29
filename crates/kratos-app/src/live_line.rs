use std::time::{Duration, SystemTime};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Div, Entity, InteractiveElement, IntoElement,
    ParentElement, Render, Rgba, SharedString, Styled, Task, Transformation, Window, div,
    ease_in_out, percentage, px,
};

use crate::{
    advisor::{AdvisorLabel, ChatAdvisorDisplay},
    agent::{LiveStep, Pace},
    assets::Icon,
    checklist::Checklist,
    loading_animation::swept,
    motion::{self, Glide},
    theme::{self, Backing},
    threads::ThreadId,
};

const ROLL: f32 = 0.26;
const DIGIT: (f32, f32) = (8.2, 19.);
const FONT_SIZE: f32 = 14.;
const LAST_ROW_SHOWS: f32 = 20.;

#[derive(Clone, Default)]
pub(crate) enum Told {
    #[default]
    OnlyHere,
    InChat(Glide),
}

impl Told {
    fn is_in_view(&self) -> bool {
        match self {
            Self::OnlyHere => false,
            Self::InChat(chat) => chat.is_near_end(LAST_ROW_SHOWS),
        }
    }
}

pub(crate) struct LiveLine {
    step: Option<LiveStep>,
    told: Told,
    color: Rgba,
    backing: Backing,
    next_second: Task<()>,
    checklist: Entity<Checklist>,
    advisor: Entity<AdvisorLabel>,
}

impl LiveLine {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            step: None,
            told: Told::OnlyHere,
            color: theme::text(),
            backing: Backing::Glass,
            next_second: Task::ready(()),
            checklist: cx.new(|cx| Checklist::new(cx)),
            advisor: cx.new(AdvisorLabel::new),
        }
    }

    pub(crate) fn show(
        &mut self,
        chat: Option<ThreadId>,
        step: Option<LiveStep>,
        (color, backing): (Rgba, Backing),
        cx: &mut Context<Self>,
    ) {
        self.color = color;
        self.backing = backing;
        self.step = step;
        let steps = self.step.as_ref().map(|step| step.todos.clone());
        self.checklist.update(cx, |list, _| {
            list.show(chat, steps.unwrap_or_default(), backing);
        });
    }

    pub(crate) fn told(&mut self, told: Told) {
        self.told = told;
    }

    fn step_to_tell(&self) -> Option<LiveStep> {
        let mut step = self.step.clone()?;
        if step.pace == Pace::Working && self.told.is_in_view() {
            step.words = SharedString::default();
        }
        Some(step)
    }

    pub(crate) fn close_checklist(&self, cx: &mut Context<Self>) {
        self.checklist.update(cx, |list, _| list.close());
    }

    pub(crate) fn advisor(&self) -> &Entity<AdvisorLabel> {
        &self.advisor
    }

    pub(crate) fn show_advisor(&self, shown: Option<ChatAdvisorDisplay>, cx: &mut Context<Self>) {
        self.advisor.update(cx, |label, _| label.show(shown));
    }

    pub(crate) fn is_shown(&self, cx: &App) -> bool {
        self.step.is_some() || self.advisor.read(cx).is_shown()
    }

    fn draw_again_after(&mut self, wait: Duration, cx: &Context<Self>) {
        self.next_second = cx.spawn(async move |line, cx| {
            cx.background_executor().timer(wait).await;
            line.update(cx, |_, cx| cx.notify()).ok();
        });
    }
}

impl Render for LiveLine {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        crate::perf::count(crate::perf::Counted::LiveLineRender);
        theme::drawn_over(self.backing, || self.line(window, cx))
    }
}

impl LiveLine {
    fn line(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let Some(step) = self.step_to_tell() else {
            self.next_second = Task::ready(());
            return row().child(div().flex_1()).child(self.advisor.clone());
        };
        let still = cx.reduce_motion();
        let mark = match step.pace {
            Pace::Working | Pace::Compacting | Pace::Stopping => {
                let (alpha, turn) = if still {
                    self.draw_again_after(Duration::from_secs(1), cx);
                    (0.55, 0.)
                } else {
                    let phase = motion::beat(window, cx);
                    let alpha = 0.35 + 0.55 * (0.5 + 0.5 * (phase * 3.5).sin());
                    (alpha, (phase * 1.1).rem_euclid(1.))
                };
                status_dot(theme::with_alpha(self.color, alpha), turn)
            }
            Pace::Waiting => {
                self.next_second = Task::ready(());
                Icon::HAND
                    .render(14., theme::text_muted())
                    .into_any_element()
            }
        };
        let words = match step.pace {
            Pace::Working | Pace::Compacting | Pace::Stopping if !still => {
                swept(step.words.clone(), self.color, |_, _| motion::now())
            }
            Pace::Working | Pace::Compacting | Pace::Stopping | Pace::Waiting => div()
                .min_w_0()
                .truncate()
                .text_color(theme::text_soft())
                .child(step.words.clone()),
        };
        let time = step.clock.so_far(SystemTime::now());
        row()
            .debug_selector(|| "live-line".to_owned())
            .child(mark)
            .children(time.map(|time| rolling_clock(time, still)))
            .when(time.is_some() && !step.words.is_empty(), |line| {
                line.child(div().flex_none().w(px(1.)).h(px(14.)).bg(theme::ink(0.16)))
            })
            .when(!step.words.is_empty(), |line| {
                line.child(words.debug_selector(|| "live-words".to_owned()))
            })
            .child(div().flex_1())
            .child(self.advisor.clone())
            .when(!step.todos.is_empty(), |line| {
                line.child(self.checklist.clone())
            })
    }
}

fn row() -> Div {
    div()
        .w_full()
        .pb(px(5.))
        .flex()
        .items_center()
        .gap(px(11.))
        .text_size(px(FONT_SIZE))
        .line_height(px(DIGIT.1))
}

fn status_dot(color: Rgba, turn: f32) -> AnyElement {
    div()
        .debug_selector(|| "live-dot".to_owned())
        .flex_none()
        .child(
            Icon::SPINNER
                .render(14., color)
                .with_transformation(Transformation::rotate(percentage(turn))),
        )
        .into_any_element()
}

pub(crate) fn clock_words(seconds: u64) -> String {
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, seconds) => format!("{seconds}s"),
        (0, minutes, seconds) => format!("{minutes}m {seconds}s"),
        (hours, minutes, seconds) => format!("{hours}h {minutes}m {seconds}s"),
    }
}

fn rolling_clock(time: Duration, still: bool) -> Div {
    let now = clock_words(time.as_secs());
    let rolled = if still {
        1.
    } else {
        ease_in_out((time.subsec_millis() as f32 / 1000. / ROLL).min(1.))
    };
    let before = clock_words(time.as_secs().saturating_sub(1));
    let before: Vec<char> = if before.len() == now.len() {
        before.chars().collect()
    } else {
        Vec::new()
    };
    let letters = now.chars().enumerate().map(|(at, letter)| {
        let was = before.get(at).copied().unwrap_or(' ');
        rolling_letter(was, letter, if was == letter { 1. } else { rolled })
    });
    div()
        .debug_selector(|| "live-clock".to_owned())
        .flex_none()
        .flex()
        .text_color(theme::text_muted())
        .children(letters)
}

fn rolling_letter(was: char, letter: char, rolled: f32) -> Div {
    let height = px(DIGIT.1);
    let place = |letter: char| {
        div()
            .h(height)
            .flex()
            .justify_center()
            .child(letter.to_string())
    };
    if letter == ' ' {
        return div().w(px(4.));
    }
    if !letter.is_ascii_digit() {
        return place(letter);
    }
    div()
        .relative()
        .w(px(DIGIT.0))
        .h(height)
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .left_0()
                .w_full()
                .top(-height * rolled)
                .child(place(was))
                .child(place(letter)),
        )
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, size};
    use kratos_protocol::{Todo, TodoStatus};

    use super::*;
    use crate::live::WorkClock;

    fn working(words: &'static str) -> LiveStep {
        LiveStep {
            words: words.into(),
            pace: Pace::Working,
            clock: WorkClock::default(),
            todos: [
                ("Fix it", TodoStatus::Completed),
                ("Check it works", TodoStatus::InProgress),
            ]
            .map(|(text, status)| Todo {
                text: text.into(),
                status,
            })
            .into(),
        }
    }

    #[test]
    fn the_clock_says_its_time_down_to_the_second() {
        for (seconds, said) in [(9, "9s"), (166, "2m 46s"), (3_723, "1h 2m 3s")] {
            assert_eq!(clock_words(seconds), said);
        }
    }

    #[gpui::test]
    fn a_long_step_leaves_room_for_the_to_do_list(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, cx| {
            let mut line = LiveLine::new(cx);
            let words = "Checking that every single pane keeps its own width whenever the \
                         window gets smaller, and that nothing in the sidebar moves when the \
                         terminal opens under the chat or closes again";
            line.show(
                Some(0),
                Some(working(words)),
                (theme::text(), Backing::Glass),
                cx,
            );
            line
        });
        cx.simulate_resize(size(px(500.), px(200.)));
        let line = cx.debug_bounds("live-line").expect("the live line");
        let todo = cx.debug_bounds("live-todo").expect("the to-do list");
        assert!(todo.right() <= line.right(), "{todo:?} {line:?}");
        assert!(todo.size.width >= px(120.), "{todo:?}");
    }

    #[gpui::test]
    fn the_line_draws_itself_again_only_while_the_agent_works(cx: &mut TestAppContext) {
        let (line, cx) = cx.add_window_view(|_, cx| {
            let mut line = LiveLine::new(cx);
            line.show(
                Some(0),
                Some(working("Reading")),
                (theme::text(), Backing::Glass),
                cx,
            );
            line
        });
        let redraws = |cx: &mut gpui::VisualTestContext| {
            let seen = std::rc::Rc::new(std::cell::Cell::new(0));
            let counted = seen.clone();
            let watch =
                cx.update(|_, cx| cx.observe(&line, move |_, _| counted.set(counted.get() + 1)));
            for _ in 0..10 {
                motion::let_a_beat_pass(cx);
            }
            drop(watch);
            seen.get()
        };
        assert!(redraws(cx) >= 9, "it moves while the agent works");
        line.update(cx, |line, cx| {
            line.show(Some(0), None, (theme::text(), Backing::Glass), cx);
            cx.notify();
        });
        motion::let_a_beat_pass(cx);
        assert_eq!(redraws(cx), 0, "and rests when the agent does");
    }

    #[gpui::test]
    fn someone_who_wants_less_motion_sees_a_still_line(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_reduce_motion(true));
        let (line, cx) = cx.add_window_view(|_, cx| {
            let mut line = LiveLine::new(cx);
            line.show(
                Some(0),
                Some(working("Reading")),
                (theme::text(), Backing::Glass),
                cx,
            );
            line
        });
        let seen = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = seen.clone();
        let _watch =
            cx.update(|_, cx| cx.observe(&line, move |_, _| counted.set(counted.get() + 1)));
        for _ in 0..30 {
            motion::let_a_beat_pass(cx);
        }
        assert_eq!(seen.get(), 0, "only the clock changes, once a second");
        assert!(cx.debug_bounds("live-dot").is_some());
    }
}
