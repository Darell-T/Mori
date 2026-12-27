use gpui::{
    AnyView, App, AppContext as _, Context, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};

use crate::{
    attached,
    nearby::ChatLength,
    theme::{self, Backing},
    threads::{Entry, Thread},
    ui::{self, WindowAction},
};

pub(crate) const FEWEST_TURNS: usize = 3;
const MOST_DOTS: usize = 60;
const REACH: f32 = 28.;
const SPACING: f32 = 11.;
const DOT: f32 = 6.;
const HOVERED_DOT: f32 = 7.5;
const CLEAR_OF_TEXT: f32 = 40.;
const AT_REST: f32 = 0.55;
const OFF_SCREEN: f32 = 0.4;
const VERTICAL_MARGIN: f32 = 44.;
const PREVIEW_WIDTH: f32 = 280.;
const PREVIEW_LINES: usize = 3;

struct TurnPreview(SharedString);

impl Render for TurnPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let card = theme::drawn_over(Backing::Picture, || theme::on_card(ui::hint_card));
        div().pl(px(REACH)).child(
            card.debug_selector(|| "turn-preview".to_owned())
                .max_w(px(PREVIEW_WIDTH))
                .child(
                    div()
                        .text_ellipsis()
                        .line_clamp(PREVIEW_LINES)
                        .child(self.0.clone()),
                ),
        )
    }
}

fn preview(text: SharedString) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |_, cx| cx.new(|_| TurnPreview(text.clone())).into()
}

struct Mark {
    entry: usize,
    message: SharedString,
}

fn marks(entries: &[Entry]) -> Vec<Mark> {
    entries
        .iter()
        .enumerate()
        .filter_map(|(entry, shown)| match shown {
            Entry::You { text, files } => Some(Mark {
                entry,
                message: match files.first() {
                    Some(file) if text.trim().is_empty() => attached::label(file),
                    Some(_) | None => text.clone(),
                },
            }),
            Entry::Agent(_) | Entry::TookOver(_) => None,
        })
        .collect()
}

fn turn_on_screen(marks: &[Mark], thread: &Thread) -> Option<usize> {
    if thread.transcript.is_at_end() {
        return marks.last().map(|mark| mark.entry);
    }
    let being_read = thread.nearby.entry_being_read();
    let started = |mark: &&Mark| mark.entry <= being_read;
    marks
        .iter()
        .rev()
        .find(started)
        .or(marks.first())
        .map(|mark| mark.entry)
}

fn thinned(marks: Vec<Mark>) -> Vec<Mark> {
    let step = marks.len().div_ceil(MOST_DOTS).max(1);
    let mut kept: Vec<Mark> = marks.into_iter().rev().step_by(step).collect();
    kept.reverse();
    kept
}

fn has_room(thread: &Thread, left_of_chat: f32, text_width: f32) -> bool {
    let dots_end = f32::midpoint(REACH, DOT);
    left_of_chat + thread.nearby.space_beside(text_width) - dots_end >= CLEAR_OF_TEXT
}

pub(crate) fn turn_marks(
    entries: &[Entry],
    thread: &Thread,
    (left_of_chat, text_width): (f32, f32),
    jump_to: impl Fn(usize) -> WindowAction,
) -> Option<impl IntoElement> {
    if thread.nearby.length() == ChatLength::Short || !has_room(thread, left_of_chat, text_width) {
        return None;
    }
    let marks = thinned(marks(entries));
    if marks.len() < FEWEST_TURNS {
        return None;
    }
    let on_screen = turn_on_screen(&marks, thread);
    let dots = marks.into_iter().map(|mark| {
        let group = SharedString::from(format!("turn-mark-{}", mark.entry));
        let selector = group.to_string();
        let color = if on_screen == Some(mark.entry) {
            theme::text()
        } else {
            theme::text_muted().opacity(OFF_SCREEN)
        };
        let jump = jump_to(mark.entry);
        div()
            .id(("turn-mark", mark.entry))
            .debug_selector(move || selector)
            .group(group.clone())
            .w(px(REACH))
            .h(px(SPACING))
            .min_h(px(1.))
            .flex_shrink(1.)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .tooltip(preview(mark.message))
            .on_click(move |_, window, cx| jump(window, cx))
            .child(
                div()
                    .flex_none()
                    .size(px(DOT))
                    .rounded_full()
                    .bg(color)
                    .group_hover(group, |dot| dot.size(px(HOVERED_DOT))),
            )
    });
    let list = div()
        .min_h_0()
        .flex()
        .flex_col()
        .opacity(AT_REST)
        .hover(|list| list.opacity(1.))
        .children(dots);
    Some(
        div()
            .absolute()
            .left(px(-left_of_chat))
            .top(px(VERTICAL_MARGIN))
            .bottom(px(VERTICAL_MARGIN))
            .flex()
            .flex_col()
            .justify_center()
            .child(list),
    )
}
