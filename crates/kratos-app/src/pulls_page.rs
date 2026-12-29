use gpui::{
    Context, Div, FontWeight, InteractiveElement as _, IntoElement, ParentElement, Render, Rgba,
    SharedString, Styled, Window, div, px,
};

use crate::{
    assets::Icon,
    pulls::{Outcome, PullRequest, State},
    theme,
};

mod view;
pub(crate) use view::*;

pub(crate) fn running_color() -> Rgba {
    theme::dark_or_light(0x8FB3E8, 0x3366B0)
}

pub(crate) fn merged_color() -> Rgba {
    theme::dark_or_light(0xB39DEB, 0x7A52C7)
}

pub(crate) struct PullsPage;

impl Render for PullsPage {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "pulls-coming-soon".to_owned())
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(3.))
            .child(
                div()
                    .text_size(px(17.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text())
                    .child("Pull requests"),
            )
            .child(
                div()
                    .text_size(px(14.))
                    .text_color(theme::text_muted())
                    .child("Coming soon"),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::pulls::{Check, sample};

    #[gpui::test]
    fn the_page_says_it_is_coming_soon(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| PullsPage);
        assert!(cx.debug_bounds("pulls-coming-soon").is_some());
    }

    #[test]
    fn github_times_read_as_seconds_since_1970() {
        assert_eq!(seconds_since_1970("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(seconds_since_1970("1970-01-02T00:00:01Z"), Some(86_401));
        assert_eq!(
            seconds_since_1970("2024-02-29T00:00:00Z"),
            Some(1_709_164_800)
        );
        assert_eq!(seconds_since_1970("2025-02-29T00:00:00Z"), None);
        assert_eq!(seconds_since_1970("yesterday"), None);
    }

    #[test]
    fn ages_read_the_way_a_table_says_them() {
        let then = "2026-11-28T16:17:30Z";
        let at = seconds_since_1970(then).unwrap();
        assert_eq!(ago(then, at + 30), "now");
        assert_eq!(ago(then, at + 5 * 60), "5m");
        assert_eq!(ago(then, at + 3 * 3_600), "3h");
        assert_eq!(ago(then, at + 2 * 86_400), "2d");
        assert_eq!(ago(then, at + 120 * 86_400), "4mo");
        assert_eq!(ago("not a time", at), "");
    }

    #[test]
    fn the_note_names_the_checks_a_pull_request_waits_on() {
        use Outcome::{Failed, Passed, Running};
        let note_of = |checks: &[(&str, Outcome)]| {
            let checks = checks.iter().map(|&(name, outcome)| Check {
                name: name.into(),
                outcome,
            });
            let pull = PullRequest {
                checks: checks.collect(),
                ..sample(1)
            };
            checks_note(&pull).map(|(note, _)| note)
        };
        assert_eq!(
            note_of(&[("Lint", Failed), ("Rust", Passed), ("macOS", Failed)]),
            Some("Lint and macOS failed".into())
        );
        assert_eq!(
            note_of(&[("Rust", Passed), ("macOS", Running)]),
            Some("1 of 2 checks running".into())
        );
        assert_eq!(note_of(&[("Rust", Passed)]), None);
        assert_eq!(note_of(&[]), None);
        assert_eq!(
            listing(&["Lint", "macOS", "Docs", "Linux"]),
            "Lint, macOS and 2 more"
        );
    }
}
