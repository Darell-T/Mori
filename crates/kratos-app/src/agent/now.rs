use std::time::{Duration, SystemTime};

use gpui::{Transformation, ease_in_out, percentage, size};

use super::{
    command_row::{Opens, chevron},
    *,
};
use crate::{
    advisor::AdvisorLabel,
    lift::{lift, lift_across},
    live::step_of_the_plan,
    loading_animation::shimmer_from,
    theme::Colors,
};
use gpui::Entity;
use kratos_protocol::TodoStatus;

const ROLL: f32 = 0.26;
const DIGIT: (f32, f32) = (8.4, 20.);
const RING: f32 = 1.3;
const RING_SIDE: f32 = 11.;
const TURNS_A_SECOND: f32 = 1.1;
pub(super) const NESTED: f32 = ICON_COLUMN + ICON_GAP;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Voice {
    Plain,
    Thinking,
    NamedThought,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Headline {
    pub(crate) words: SharedString,
    pub(crate) voice: Voice,
}

impl Headline {
    fn plain(words: impl Into<SharedString>) -> Self {
        Self {
            words: words.into(),
            voice: Voice::Plain,
        }
    }

    fn drawn(&self, is_still: bool) -> Div {
        let words = if is_still {
            div()
                .min_w_0()
                .truncate()
                .text_color(theme::text_soft())
                .child(self.words.clone())
        } else {
            shimmer_from(self.words.clone(), (theme::text_muted(), theme::text()))
        };
        match self.voice {
            Voice::Plain => words,
            Voice::Thinking => words.debug_selector(|| "thinking".to_owned()),
            Voice::NamedThought => words.italic().debug_selector(|| "thinking".to_owned()),
        }
    }
}

impl Turn {
    pub(crate) fn thought_now(&self) -> Option<Headline> {
        if !self.is_thinking() && !self.holds_back_first_word() {
            return None;
        }
        let thinking = &self.live.thinking;
        let voice = if thinking.is_named() {
            Voice::NamedThought
        } else {
            Voice::Thinking
        };
        Some(Headline {
            words: thinking.words.clone(),
            voice,
        })
    }

    fn headline(&self, step: &LiveStep) -> Headline {
        if step.pace != Pace::Working {
            return Headline::plain(step.words.clone());
        }
        if let Some(todo) = step_of_the_plan(&step.todos) {
            return Headline::plain(todo.text.clone());
        }
        self.thought_now().unwrap_or_else(|| {
            Headline::plain(if step.words.is_empty() {
                WORKING.into()
            } else {
                step.words.clone()
            })
        })
    }
}

pub(crate) const WORKING: &str = "Working";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lead {
    Spinner,
    Hand,
    OnTheStep,
}

#[derive(Clone)]
struct Header {
    headline: Headline,
    lead: Lead,
    count: SharedString,
    clock: crate::live::WorkClock,
    opens: Opens,
}

fn counted_steps(steps: &[Todo]) -> SharedString {
    if steps.is_empty() {
        return SharedString::default();
    }
    let finished = steps
        .iter()
        .filter(|step| step.status == TodoStatus::Completed)
        .count();
    let reached = finished + usize::from(step_of_the_plan(steps).is_some());
    format!("{reached} of {}", steps.len()).into()
}

impl Header {
    fn of(turn: &Turn, step: &LiveStep, opens: Opens) -> Self {
        let is_open = opens == Opens::By(Fold::Open);
        let has_current = step_of_the_plan(&step.todos).is_some();
        let lead = match step.pace {
            Pace::Waiting => Lead::Hand,
            Pace::Working if is_open && has_current => Lead::OnTheStep,
            Pace::Working | Pace::Compacting | Pace::Stopping => Lead::Spinner,
        };
        Self {
            headline: match step.pace {
                Pace::Working if is_open => Headline::plain(WORKING),
                _ => turn.headline(step),
            },
            lead,
            count: counted_steps(&step.todos),
            clock: step.clock,
            opens,
        }
    }

    fn row(&self, window: &Window, cx: &mut App) -> Div {
        let is_still = cx.reduce_motion() || self.lead == Lead::Hand;
        if self.lead != Lead::Hand {
            motion::each_second(window, cx);
        }
        let row = match self.lead {
            Lead::Spinner => status_row(turning_spinner(window, cx)),
            Lead::Hand => status_row(Icon::HAND.render(ICON_SIDE, theme::text_muted())),
            Lead::OnTheStep => status_row_without_icon(),
        };
        row.w_full()
            .child(
                div()
                    .debug_selector(|| "live-words".to_owned())
                    .min_w_0()
                    .flex()
                    .child(self.headline.drawn(is_still)),
            )
            .child(self.count_and_clock(is_still))
            .children(match self.opens {
                Opens::Never => None,
                Opens::By(fold) => Some(chevron(fold)),
            })
    }

    fn count_and_clock(&self, is_still: bool) -> Div {
        let time = self.clock.so_far(SystemTime::now());
        let has_count = !self.count.is_empty();
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.))
            .text_color(theme::text_muted())
            .when(has_count, |facts| {
                facts.child(
                    div()
                        .debug_selector(|| "live-count".to_owned())
                        .text_color(theme::text_soft())
                        .child(self.count.clone()),
                )
            })
            .when(has_count && time.is_some(), |facts| facts.child("·"))
            .children(time.map(|time| rolling_clock(time, is_still)))
    }
}

fn status_row_without_icon() -> Div {
    div()
        .h(px(ROW_HEIGHT))
        .flex()
        .items_center()
        .gap(px(ICON_GAP))
        .text_size(px(scaled(14.5)))
}

fn turning_spinner(window: &Window, cx: &mut App) -> impl IntoElement + use<> {
    let turn = if cx.reduce_motion() {
        0.
    } else {
        (motion::beat(window, cx) * TURNS_A_SECOND).rem_euclid(1.)
    };
    div().debug_selector(|| "live-dot".to_owned()).child(
        Icon::SPINNER
            .render(ICON_SIDE, theme::working())
            .with_transformation(Transformation::rotate(percentage(turn))),
    )
}

pub(super) fn header(
    turn: &Turn,
    step: &LiveStep,
    can_open: bool,
    (entry, advisor): (usize, Option<Entity<AdvisorLabel>>),
    scope: &Scope,
) -> AnyElement {
    let opens = if can_open {
        Opens::By(Fold::of(turn.steps_are_open()))
    } else {
        Opens::Never
    };
    let look = Header::of(turn, step, opens);
    let colors = Colors::here();
    let line = lift_across(px(ROW_HEIGHT), move |window: &mut Window, cx: &mut App| {
        #[cfg(test)]
        crate::perf::count(crate::perf::Counted::LiveLineRender);
        colors.draw(|| look.row(window, cx).into_any_element())
    });
    let act = scope.act.clone();
    let line = div()
        .id(("live-steps", entry))
        .debug_selector(|| "live-line".to_owned())
        .flex_1()
        .min_w_0()
        .rounded(px(6.))
        .when(can_open, |line| {
            line.tab_index(0)
                .cursor_pointer()
                .on_click(move |_, window, cx| act(entry, Act::Fold, window, cx))
        })
        .child(line);
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(line)
        .children(advisor.map(|label| div().flex_none().max_w(px(260.)).child(label)))
        .into_any_element()
}

pub(super) fn plan_step(todo: &Todo, entry: usize, at: usize) -> AnyElement {
    let (name, row) = match todo.status {
        TodoStatus::Completed => (
            "plan-done",
            status_row(Icon::CHECK.render(ICON_SIDE, theme::text_muted()))
                .text_color(theme::text_muted()),
        ),
        TodoStatus::InProgress => (
            "plan-current",
            status_row(spinner_of_the_step()).text_color(theme::text()),
        ),
        TodoStatus::Pending => (
            "plan-next",
            status_row(hollow_circle()).text_color(theme::text_muted()),
        ),
    };
    let row = row
        .id((SharedString::from(format!("plan-step-{entry}")), at))
        .debug_selector(|| name.to_owned())
        .child(div().min_w_0().truncate().child(todo.text.clone()));
    div().child(row).into_any_element()
}

fn hollow_circle() -> Div {
    div()
        .size(px(RING_SIDE))
        .flex_none()
        .rounded_full()
        .border(px(RING))
        .border_color(theme::text_muted())
}

fn spinner_of_the_step() -> impl IntoElement {
    let colors = Colors::here();
    lift(
        size(px(ICON_SIDE), px(ICON_SIDE)),
        move |window: &mut Window, cx: &mut App| {
            colors.draw(|| turning_spinner(window, cx).into_any_element())
        },
    )
}

pub(super) fn thought_row(words: impl IntoElement, time: Option<String>) -> Div {
    status_row(Icon::THOUGHT.render(ICON_SIDE, theme::text_muted()))
        .w_full()
        .text_color(theme::text_muted())
        .child(div().min_w_0().flex().child(words))
        .children(time.map(|time| div().flex_none().child(time)))
}

pub(super) fn time_so_far(since: SystemTime) -> Option<String> {
    let seconds = SystemTime::now()
        .duration_since(since)
        .unwrap_or_default()
        .as_secs();
    (seconds > 0).then(|| clock_words(seconds))
}

pub(super) fn thinking_now(headline: Headline, since: Option<SystemTime>) -> AnyElement {
    let colors = Colors::here();
    let row = lift_across(px(ROW_HEIGHT), move |window: &mut Window, cx: &mut App| {
        motion::each_second(window, cx);
        colors.draw(|| {
            let words = div()
                .min_w_0()
                .truncate()
                .when(headline.voice == Voice::NamedThought, Styled::italic)
                .child(headline.words.clone());
            thought_row(words, since.and_then(time_so_far))
                .text_color(theme::text())
                .into_any_element()
        })
    });
    div()
        .debug_selector(|| "thinking-now".to_owned())
        .child(row)
        .into_any_element()
}

pub(crate) fn clock_words(seconds: u64) -> String {
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, seconds) => format!("{seconds}s"),
        (0, minutes, seconds) => format!("{minutes}m {seconds}s"),
        (hours, minutes, seconds) => format!("{hours}h {minutes}m {seconds}s"),
    }
}

fn rolling_clock(time: Duration, is_still: bool) -> Div {
    let now = clock_words(time.as_secs());
    let rolled = if is_still {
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
        .line_height(px(DIGIT.1))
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
        .w(px(scaled(DIGIT.0)))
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
    use super::*;

    fn todo(text: &str, status: TodoStatus) -> Todo {
        Todo {
            text: text.into(),
            status,
        }
    }

    #[test]
    fn the_clock_says_its_time_down_to_the_second() {
        for (seconds, said) in [(9, "9s"), (166, "2m 46s"), (3_723, "1h 2m 3s")] {
            assert_eq!(clock_words(seconds), said);
        }
    }

    #[test]
    fn the_count_has_completed_steps_even_out_of_order() {
        let steps = [
            todo("Investigate", TodoStatus::InProgress),
            todo("Write test", TodoStatus::Completed),
            todo("Update docs", TodoStatus::Completed),
            todo("Ship", TodoStatus::Pending),
        ];
        assert_eq!(counted_steps(&steps), "3 of 4");
        assert_eq!(counted_steps(&[]), "");
    }

    #[test]
    fn a_plan_names_its_step_and_a_thought_is_named_by_its_heading() {
        let mut turn = Turn::live();
        let said = |turn: &Turn| {
            let step = turn.live_step(Path::new("")).expect("it works");
            let headline = turn.headline(&step);
            (headline.words.to_string(), headline.voice)
        };
        assert_eq!(said(&turn), ("Thinking".to_owned(), Voice::Thinking));
        turn.live.thinking.words = "Comparing the two".into();
        assert_eq!(
            said(&turn),
            ("Comparing the two".to_owned(), Voice::NamedThought)
        );
        turn.live.todos = vec![todo("Fix it", TodoStatus::InProgress)].into();
        assert_eq!(said(&turn), ("Fix it".to_owned(), Voice::Plain));
    }
}
