#![expect(dead_code, reason = "PR 12 connects the find bar to thread_view")]

use std::{ops::Range, rc::Rc};

use gpui::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use gpui_base::input::{Enter, TextareaState};

use crate::{
    assets::Icon,
    escape::closes_on_escape,
    frost::floating_shadow,
    markdown::Passage,
    selection::TextId,
    text_match::matches,
    theme,
    ui::{hint, icon_button},
};

pub(crate) type OnFind = Rc<dyn Fn(FindAction, &mut Window, &mut App)>;

const WIDTH: f32 = 350.;
const HEIGHT: f32 = 40.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Hit {
    pub(crate) text: TextId,
    pub(crate) range: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FindAction {
    Next,
    Previous,
    Close,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Hits {
    found: Vec<Hit>,
    at: usize,
}

impl Hits {
    pub(crate) fn of(query: &str, passages: &[Passage]) -> Self {
        let found = passages
            .iter()
            .flat_map(|passage| {
                matches(&passage.text, query).into_iter().map(|range| Hit {
                    text: passage.id,
                    range,
                })
            })
            .collect();
        Self { found, at: 0 }
    }

    pub(crate) fn starting_at(mut self, entry: usize) -> Self {
        self.at = self
            .found
            .iter()
            .position(|hit| hit.text.entry >= entry)
            .unwrap_or(self.found.len().saturating_sub(1));
        self
    }

    pub(crate) fn staying_on(mut self, before: Option<&Hit>) -> Self {
        let place = |hit: &Hit| (hit.text, hit.range.start);
        let stayed = before.and_then(|before| {
            self.found
                .iter()
                .position(|hit| place(hit) >= place(before))
        });
        self.at = stayed.unwrap_or(self.found.len().saturating_sub(1));
        self
    }

    pub(crate) fn step(&mut self, action: FindAction) {
        let count = self.found.len();
        if count == 0 {
            return;
        }
        self.at = match action {
            FindAction::Next => (self.at + 1) % count,
            FindAction::Previous => (self.at + count - 1) % count,
            FindAction::Close => self.at,
        };
    }

    pub(crate) fn current(&self) -> Option<&Hit> {
        self.found.get(self.at)
    }

    pub(crate) fn count(&self, query: &str) -> SharedString {
        match self.found.len() {
            _ if query.is_empty() => SharedString::default(),
            0 => "No matches".into(),
            count => format!("{} of {count}", self.at + 1).into(),
        }
    }
}

pub(crate) fn find_bar(
    input: &Entity<TextareaState>,
    count: SharedString,
    on_action: &OnFind,
) -> AnyElement {
    let button = |id: &'static str, icon: Icon, name: &'static str, action: FindAction| {
        let on_action = on_action.clone();
        icon_button(id, 28., 7.)
            .debug_selector(move || id.into())
            .tooltip(hint(name))
            .on_click(move |_, window: &mut Window, cx: &mut App| on_action(action, window, cx))
            .child(icon.render(13., theme::text_soft()))
    };
    let close = on_action.clone();
    let step = on_action.clone();
    let bar = div()
        .id("find-bar")
        .debug_selector(|| "find-bar".into())
        .occlude()
        .capture_action(move |enter: &Enter, window, cx| {
            let direction = if enter.shift {
                FindAction::Previous
            } else {
                FindAction::Next
            };
            step(direction, window, cx);
            cx.stop_propagation();
        })
        .w(px(WIDTH))
        .max_w_full()
        .h(px(HEIGHT))
        .flex()
        .items_center()
        .gap(px(2.))
        .pl(px(13.))
        .pr(px(6.))
        .rounded(px(11.))
        .border_1()
        .border_color(theme::glass_rim())
        .bg(theme::surface(1.))
        .shadow(vec![floating_shadow()])
        .text_size(px(13.5))
        .child(Icon::SEARCH.render(14., theme::text_muted()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .ml(px(8.))
                .child(gpui_base::Textarea::new(input)),
        )
        .child(
            div()
                .debug_selector(|| "find-count".into())
                .flex_none()
                .mx(px(6.))
                .text_size(px(12.5))
                .text_color(theme::text_muted())
                .child(count),
        )
        .child(button(
            "find-previous",
            Icon::ARROW_UP,
            "Previous match",
            FindAction::Previous,
        ))
        .child(button(
            "find-next",
            Icon::ARROW_DOWN,
            "Next match",
            FindAction::Next,
        ))
        .child(button("find-close", Icon::X, "Close", FindAction::Close));
    closes_on_escape(
        "find-escape",
        Rc::new(move |_, window, cx| close(FindAction::Close, window, cx)),
        bar,
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passage(entry: usize, text: &str) -> Passage {
        let id = TextId {
            entry,
            ..TextId::default()
        };
        Passage::plain(id, text)
    }

    #[test]
    fn matches_ignore_case_and_keep_their_place_in_the_text() {
        let text = "İé Width, the WIDTH";
        let found: Vec<&str> = matches(text, "width")
            .into_iter()
            .map(|range| &text[range])
            .collect();
        assert_eq!(found, ["Width", "WIDTH"]);
        assert_eq!(matches("aaaa", "aa"), [0..2, 2..4]);
        assert!(matches("anything", "").is_empty());
        assert!(matches("short", "shorter").is_empty());
    }

    #[test]
    fn stepping_goes_round_and_starts_where_you_are_reading() {
        let passages = [
            passage(0, "one width"),
            passage(4, "width and width"),
            passage(6, "none"),
        ];
        let mut hits = Hits::of("width", &passages).starting_at(2);
        assert_eq!(hits.count("width"), "2 of 3");
        hits.step(FindAction::Next);
        hits.step(FindAction::Next);
        assert_eq!(hits.count("width"), "1 of 3");
        hits.step(FindAction::Previous);
        assert_eq!(hits.count("width"), "3 of 3");
        assert_eq!(
            Hits::of("width", &passages).starting_at(6).count("width"),
            "3 of 3",
            "nothing below, so the closest above"
        );
    }

    #[test]
    fn new_words_keep_you_on_the_match_you_were_on() {
        let mut hits = Hits::of("width", &[passage(0, "width"), passage(2, "width")]);
        hits.step(FindAction::Next);
        let before = hits.current().cloned();
        let more = [
            passage(0, "width"),
            passage(2, "width"),
            passage(3, "width"),
        ];
        let after = Hits::of("width", &more).staying_on(before.as_ref());
        assert_eq!(after.count("width"), "2 of 3");
        assert_eq!(Hits::of("no", &more).count("no"), "No matches");
    }
}
