use std::time::SystemTime;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Div, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use super::{ICON_COLUMN, ICON_GAP, ICON_SIDE, ROW_HEIGHT, clock_words, status_row};
use crate::{
    assets::Icon,
    code::CodeStyle,
    lift::lift_across,
    live::StepTime,
    motion,
    test_runs::Counts,
    text_size::scaled,
    theme::{self, Colors},
    ui::Fold,
};

const LIVE_LINES: usize = 4;
const TEXT: f32 = 13.;
const OUTPUT_TEXT: f32 = 12.5;
const OUTPUT_HEIGHT: f32 = 220.;
const OUTPUT_LINE: f32 = 19.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Unknown,
    Says(SharedString),
    Tests(Counts),
    Exited(i32),
    Worked,
    Failed,
    NotAllowed,
    CutShort,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opens {
    Never,
    By(Fold),
}

#[derive(Clone, Debug)]
pub(crate) struct CommandRow {
    pub(crate) command: SharedString,
    pub(crate) name: SharedString,
    pub(crate) outcome: Outcome,
    pub(crate) time: StepTime,
    pub(crate) opens: Opens,
}

impl Outcome {
    fn mark(&self) -> Option<(Icon, gpui::Rgba)> {
        match self {
            Self::Exited(0) | Self::Worked => Some((Icon::CHECK, theme::working())),
            Self::Exited(_) | Self::Failed => Some((Icon::X, theme::coral())),
            Self::Unknown | Self::Says(_) | Self::Tests(_) | Self::NotAllowed | Self::CutShort => {
                None
            }
        }
    }

    fn words(&self) -> SharedString {
        match self {
            Self::Exited(code) => format!("exit {code}").into(),
            Self::Failed => "failed".into(),
            Self::NotAllowed => "not allowed".into(),
            Self::CutShort => "did not finish".into(),
            Self::Says(words) => words.clone(),
            Self::Unknown | Self::Worked | Self::Tests(_) => SharedString::default(),
        }
    }

    fn drawn(&self, name: &str) -> Option<Div> {
        let row = div().flex_none().flex().items_center().gap(px(5.));
        if let Self::Tests(counts) = self {
            return Some(tests_so_far(*counts, row));
        }
        let (mark, words) = (self.mark(), self.words());
        if mark.is_none() && words.is_empty() {
            return None;
        }
        let color = mark.map_or_else(theme::text_muted, |(_, color)| color);
        let selector = format!("exit-{name}");
        let row = match self {
            Self::Says(_) => row.flex_1().min_w_0(),
            _ => row,
        };
        Some(
            row.debug_selector(|| selector)
                .text_color(color)
                .children(mark.map(|(icon, color)| icon.render(12., color)))
                .when(!words.is_empty(), |row| {
                    row.child(div().min_w_0().truncate().child(words))
                }),
        )
    }
}

fn tests_so_far(counts: Counts, row: Div) -> Div {
    row.debug_selector(|| "test-progress".to_owned())
        .gap(px(7.))
        .children(counts.passed_words())
        .children(counts.failed_words().map(|failed| {
            div()
                .debug_selector(|| "tests-failed-so-far".to_owned())
                .text_color(theme::coral())
                .child(failed)
        }))
}

impl CommandRow {
    fn is_running(&self) -> bool {
        matches!(self.time, StepTime::Since(_))
    }

    fn time_words(&self) -> Option<String> {
        let took = match self.time {
            StepTime::Unknown => return None,
            StepTime::Took(took) => took,
            StepTime::Since(since) => SystemTime::now().duration_since(since).unwrap_or_default(),
        };
        (took.as_secs() > 0).then(|| clock_words(took.as_secs()))
    }

    fn row(&self) -> Div {
        let color = if self.is_running() {
            theme::working()
        } else {
            theme::text_muted()
        };
        let target = format!("target-{}", self.name);
        status_row(Icon::TERMINAL.render(ICON_SIDE, color))
            .w_full()
            .child(
                div()
                    .debug_selector(|| target)
                    .min_w_0()
                    .truncate()
                    .font_family(theme::MONO_FONT)
                    .text_size(px(scaled(TEXT)))
                    .child(self.command.clone()),
            )
            .children(self.outcome.drawn(&self.name))
            .children(self.time_words().map(|time| {
                div()
                    .flex_none()
                    .text_color(theme::text_muted())
                    .child(time)
            }))
            .children(match self.opens {
                Opens::Never => None,
                Opens::By(fold) => Some(chevron(fold)),
            })
    }

    pub(crate) fn drawn(&self) -> AnyElement {
        if !self.is_running() {
            return self.row().into_any_element();
        }
        let (look, colors) = (self.clone(), Colors::here());
        lift_across(px(ROW_HEIGHT), move |window: &mut Window, cx: &mut App| {
            motion::each_second(window, cx);
            colors.draw(|| look.row().into_any_element())
        })
        .into_any_element()
    }
}

pub(crate) fn chevron(fold: Fold) -> gpui::Svg {
    let icon = match fold {
        Fold::Open => Icon::CHEVRON_DOWN,
        Fold::Folded => Icon::CHEVRON_RIGHT,
    };
    icon.render(12., theme::text_muted()).flex_none()
}

pub(crate) fn newest_lines(output: &str) -> SharedString {
    let lines: Vec<&str> = output.trim_end().lines().collect();
    lines[lines.len().saturating_sub(LIVE_LINES)..]
        .join("\n")
        .into()
}

pub(crate) fn under_the_row() -> Div {
    div()
        .pt(px(2.))
        .pb(px(8.))
        .pl(px(ICON_COLUMN + ICON_GAP))
        .flex()
        .flex_col()
        .gap(px(6.))
}

pub(crate) fn line_of_output(text: impl IntoElement) -> Div {
    div()
        .whitespace_nowrap()
        .min_h(px(scaled(OUTPUT_LINE)))
        .child(text)
}

pub(crate) fn output_lines(output: &str, when_empty: &'static str) -> Vec<Div> {
    if output.trim().is_empty() {
        return vec![line_of_output(when_empty).text_color(theme::text_faint())];
    }
    output
        .lines()
        .map(|text| line_of_output(text.to_owned()))
        .collect()
}

pub(crate) fn output_block(id: String, style: &CodeStyle, lines: Vec<Div>) -> AnyElement {
    let selector = id.clone();
    motion::scrolls_inside(
        div()
            .id(SharedString::from(id))
            .debug_selector(|| selector)
            .w_full()
            .max_h(px(OUTPUT_HEIGHT))
            .overflow_scroll()
            .flex()
            .flex_col()
            .items_start()
            .px(px(12.))
            .py(px(8.))
            .rounded(px(8.))
            .bg(style.surface)
            .font_family(theme::MONO_FONT)
            .text_size(px(scaled(OUTPUT_TEXT)))
            .line_height(px(scaled(OUTPUT_LINE)))
            .text_color(theme::text_muted())
            .children(lines),
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_command_says_how_it_ended() {
        for (outcome, icon, words) in [
            (Outcome::Exited(0), Some(Icon::CHECK), "exit 0"),
            (Outcome::Exited(101), Some(Icon::X), "exit 101"),
            (Outcome::Worked, Some(Icon::CHECK), ""),
            (Outcome::Failed, Some(Icon::X), "failed"),
            (Outcome::NotAllowed, None, "not allowed"),
            (Outcome::CutShort, None, "did not finish"),
            (Outcome::Unknown, None, ""),
        ] {
            assert_eq!(outcome.mark().map(|(icon, _)| icon), icon, "{outcome:?}");
            assert_eq!(outcome.words(), words, "{outcome:?}");
        }
    }

    #[test]
    fn a_command_says_how_long_it_took_from_the_first_second() {
        let row = |time| CommandRow {
            command: "cargo test".into(),
            name: "0-0".into(),
            outcome: Outcome::Unknown,
            time,
            opens: Opens::Never,
        };
        let took = |seconds| row(StepTime::Took(Duration::from_millis(seconds))).time_words();
        assert_eq!(took(400), None);
        assert_eq!(took(19_300).as_deref(), Some("19s"));
        assert_eq!(row(StepTime::Unknown).time_words(), None);
    }

    #[test]
    fn a_running_command_shows_its_newest_lines() {
        let output: Vec<String> = (1..=30).map(|line| format!("line {line}")).collect();
        let shown = newest_lines(&output.join("\n"));
        assert_eq!(shown, "line 27\nline 28\nline 29\nline 30");
    }
}
