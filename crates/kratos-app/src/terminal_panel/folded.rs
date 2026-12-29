use alacritty_terminal::{
    Term,
    event::EventListener,
    grid::Dimensions as _,
    index::{Column, Line, Point as GridPoint},
};
use gpui::{
    Context, Div, FontWeight, InteractiveElement as _, ParentElement as _, Stateful,
    StatefulInteractiveElement as _, Styled as _, div, px,
};

use super::{Dock, TerminalEvent, TerminalPanel};
use crate::{
    assets::Icon,
    theme,
    ui::{self, Fold},
};

pub(crate) const FOLDED: f32 = 34.;
const BUTTON: f32 = 26.;

impl TerminalPanel {
    pub(crate) fn fill_column(&mut self, cx: &mut Context<Self>) {
        if self.dock != Dock::Filling {
            self.dock = Dock::Filling;
            cx.notify();
        }
    }

    pub(crate) fn sit_below_tabs(&mut self, cx: &mut Context<Self>) {
        if self.dock == Dock::Filling {
            self.dock = Dock::BelowTabs(Fold::Open);
            cx.notify();
        }
    }

    pub(crate) fn is_folded(&self) -> bool {
        self.dock == Dock::BelowTabs(Fold::Folded)
    }

    pub(crate) fn unfold(&mut self, cx: &mut Context<Self>) {
        if self.is_folded() {
            self.dock = Dock::BelowTabs(Fold::Open);
            cx.notify();
        }
    }

    fn refold(&mut self, cx: &mut Context<Self>) {
        if let Dock::BelowTabs(fold) = self.dock {
            self.dock = Dock::BelowTabs(fold.other());
            cx.emit(TerminalEvent::Refolded);
            cx.notify();
        }
    }

    pub(super) fn fold_button(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let Dock::BelowTabs(fold) = self.dock else {
            return None;
        };
        let (icon, words) = match fold {
            Fold::Open => (Icon::CHEVRON_DOWN, "Fold to one line"),
            Fold::Folded => (Icon::CHEVRON_RIGHT, "Open it up"),
        };
        Some(
            ui::icon_button("fold-terminal", BUTTON, 6.)
                .debug_selector(|| "fold-terminal".to_owned())
                .tooltip(ui::hint(words))
                .on_click(cx.listener(|panel, _, _, cx| {
                    cx.stop_propagation();
                    panel.refold(cx);
                }))
                .child(icon.render(13., theme::text_muted())),
        )
    }

    pub(super) fn close_button(cx: &Context<Self>) -> Stateful<Div> {
        ui::icon_button("close-terminal-panel", BUTTON, 6.)
            .debug_selector(|| "close-terminal-panel".to_owned())
            .tooltip(ui::hint("Hide the terminal. What it runs keeps running."))
            .on_click(cx.listener(|_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(TerminalEvent::Close);
            }))
            .child(Icon::X.render(13., theme::text_muted()))
    }

    pub(super) fn one_line(&self, cx: &Context<Self>) -> Stateful<Div> {
        let last = self
            .session()
            .map(|session| last_line(&session.borrow().term.lock()));
        div()
            .id("folded-terminal")
            .debug_selector(|| "folded-terminal".to_owned())
            .size_full()
            .pl(px(12.))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(12.5))
            .cursor_pointer()
            .on_click(cx.listener(|panel, _, _, cx| panel.refold(cx)))
            .child(Icon::TERMINAL.render(13., theme::text_muted()))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text())
                    .child("Terminal"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::MONO_FONT)
                    .text_size(px(12.))
                    .text_color(theme::text_muted())
                    .children(last),
            )
            .children(self.fold_button(cx))
            .child(Self::close_button(cx))
    }
}

fn last_line<T: EventListener>(term: &Term<T>) -> String {
    let screen = term.bounds_to_string(
        GridPoint::new(Line(0), Column(0)),
        GridPoint::new(term.bottommost_line(), term.last_column()),
    );
    let last = screen
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty());
    last.unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, test::TermSize},
        vte::ansi::Processor,
    };

    use super::*;

    #[test]
    fn the_folded_terminal_says_the_newest_line_with_words() {
        let mut term = Term::new(Config::default(), &TermSize::new(40, 4), VoidListener);
        let mut parser: Processor = Processor::new();
        assert_eq!(last_line(&term), "");
        parser.advance(
            &mut term,
            b"one\r\ntwo\r\nthree\r\nfour\r\n  212 passed\r\n\r\n",
        );
        assert_eq!(last_line(&term), "212 passed");
    }
}
