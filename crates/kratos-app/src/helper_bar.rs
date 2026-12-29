use std::time::SystemTime;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, Div, EventEmitter, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    Rgba, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use crate::{
    agent::Answer,
    approval_box::{Preview, Wish},
    helper_tiles::{HelperAct, Pulse, Refresh, Tile, Waits},
    helpers::Condition,
    side_panel::needs_you_dot,
    theme, ui,
};

const HEIGHT: f32 = 36.;
const TEXT: f32 = 12.5;
const ALLOW_HEIGHT: f32 = 24.;
const DOT_ROOM: f32 = 14.;

pub(crate) struct HelperBar {
    tile: Option<Tile>,
    color: Rgba,
    refresh: Refresh,
}

impl EventEmitter<HelperAct> for HelperBar {}

struct Says {
    words: SharedString,
    code: Option<SharedString>,
}

impl Says {
    fn plain(words: impl Into<SharedString>) -> Self {
        Self {
            words: words.into(),
            code: None,
        }
    }

    fn of(tile: &Tile, condition: Condition) -> Self {
        match (&tile.waits, condition) {
            (Waits::Approval(wish), _) => Self::wish(wish),
            (_, Condition::NeedsApproval) => Self::plain("needs approval"),
            (_, Condition::HasQuestion) => Self::plain("has a question"),
            (_, Condition::Quiet { minutes }) => {
                Self::plain(format!("has said nothing for {minutes}m"))
            }
            _ => Self::plain(format!("is {}", in_a_sentence(&tile.doing()))),
        }
    }

    fn wish(wish: &Wish) -> Self {
        let words = if wish.preview == Preview::Command {
            "wants to run".to_owned()
        } else {
            in_a_sentence(&wish.wants)
        };
        Self {
            words: words.into(),
            code: wish
                .exactly
                .lines()
                .next()
                .map(|line| line.to_owned().into()),
        }
    }
}

fn in_a_sentence(words: &str) -> String {
    let mut letters = words.chars();
    letters
        .next()
        .map(|first| first.to_lowercase().chain(letters).collect())
        .unwrap_or_default()
}

pub(crate) fn most_pressing(tiles: Vec<Tile>, now: SystemTime) -> Option<Tile> {
    tiles
        .into_iter()
        .filter(|tile| tile.condition(now).is_running())
        .min_by_key(|tile| match tile.condition(now) {
            Condition::NeedsApproval => 0,
            Condition::HasQuestion => 1,
            _ => 2,
        })
}

impl HelperBar {
    pub(crate) fn new() -> Self {
        Self {
            tile: None,
            color: theme::text(),
            refresh: Refresh::idle(),
        }
    }

    pub(crate) fn show(&mut self, tile: Option<Tile>, color: Rgba) {
        self.tile = tile;
        self.color = color;
    }

    fn allow(tile: &Tile, cx: &Context<Self>) -> Stateful<Div> {
        let id = tile.id.clone();
        ui::quiet_button("helper-bar-allow", "Allow")
            .debug_selector(|| "helper-bar-allow".to_owned())
            .h(px(ALLOW_HEIGHT))
            .px(px(9.))
            .rounded(px(6.))
            .tab_index(0)
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(HelperAct::Answer(id.clone(), Answer::Allow));
            }))
    }

    fn row(tile: &Tile, pulse: Pulse, now: SystemTime, cx: &Context<Self>) -> Stateful<Div> {
        let condition = tile.condition(now);
        let needs_you = condition.needs_you();
        let mark = if needs_you {
            div()
                .debug_selector(|| "helper-bar-needs-you".to_owned())
                .w(px(DOT_ROOM))
                .flex_none()
                .flex()
                .justify_center()
                .child(needs_you_dot())
        } else {
            pulse.mark(condition)
        };
        let Says { words, code } = Says::of(tile, condition);
        let id = tile.id.clone();
        let time = tile.time(now);
        div()
            .id("helper-bar")
            .debug_selector(|| "helper-bar".to_owned())
            .tab_index(0)
            .h(px(HEIGHT))
            .w_full()
            .flex_none()
            .pl(px(12.))
            .pr(px(6.))
            .flex()
            .items_center()
            .gap(px(7.))
            .border_t_1()
            .border_color(theme::divider())
            .text_size(px(TEXT))
            .text_color(theme::text_soft())
            .whitespace_nowrap()
            .cursor_pointer()
            .hover(|style| style.bg(theme::hover()))
            .tooltip(ui::hint(format!("Write to {}", tile.name)))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(HelperAct::Open(id.clone()))))
            .child(mark)
            .child(
                div()
                    .flex_none()
                    .max_w(px(180.))
                    .truncate()
                    .text_color(theme::text())
                    .child(tile.name.clone()),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(code.is_some(), |words| words.flex_none())
                    .child(words),
            )
            .children(code.map(|code| {
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::MONO_FONT)
                    .text_size(px(TEXT - 0.5))
                    .text_color(theme::text())
                    .child(code)
            }))
            .when(!needs_you && !time.is_empty(), |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_color(theme::text_muted())
                        .child(format!("· {time}")),
                )
            })
            .child(div().flex_1())
            .when(matches!(tile.waits, Waits::Approval(_)), |row| {
                row.child(Self::allow(tile, cx))
            })
    }
}

impl Render for HelperBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = SystemTime::now();
        let conditions: Vec<Condition> = self
            .tile
            .iter()
            .map(|tile| tile.condition(now))
            .filter(|condition| !condition.needs_you())
            .collect();
        let pulse = self.refresh.pulse(&conditions, self.color, cx);
        div().w_full().flex_none().children(
            self.tile
                .as_ref()
                .map(|tile| Self::row(tile, pulse, now, cx)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_helper_does_reads_as_one_sentence_after_its_name() {
        assert_eq!(in_a_sentence("Running cargo test"), "running cargo test");
        assert_eq!(in_a_sentence(""), "");
        let wish = |preview| Wish {
            wants: "Wants to edit in Kratos".into(),
            preview,
            exactly: "cargo test\ncargo fmt".into(),
            why: None,
        };
        let command = Says::wish(&wish(Preview::Command));
        assert_eq!(command.words, "wants to run");
        assert_eq!(command.code, Some("cargo test".into()), "it stays one line");
        let edit = Says::wish(&wish(Preview::Plain));
        assert_eq!(edit.words, "wants to edit in Kratos");
    }
}
