use std::{ops::Range, rc::Rc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Div, Hsla, InteractiveElement, MouseButton, ParentElement, Rgba, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px, rgba,
};

use super::{
    Diff, Hunk, Line, emphasis,
    more_lines::Gap,
    side_by_side::{Cell, pairs},
};
use crate::{
    code::{CodeStyle, Columns},
    language::Language,
    theme, ui,
};

const NUMBER_WIDTH: f32 = 38.;
const SIGN_WIDTH: f32 = 18.;
const BAR_WIDTH: f32 = 2.;
const BAND_HEIGHT: f32 = 30.;
const BAND_MARGIN: f32 = 6.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Shape {
    #[default]
    Unified,
    SideBySide,
}

pub(crate) type UndoHunk = Rc<dyn Fn(usize, &mut Window, &mut App)>;
pub(crate) type ShowMore = Rc<dyn Fn(Gap, &mut Window, &mut App)>;
pub(crate) type PickLine = Rc<dyn Fn(u32, bool, &mut Window, &mut App)>;

pub(crate) struct Inline {
    pub(crate) height: f32,
    pub(crate) content: AnyElement,
}

pub(crate) struct Review<'a> {
    pub(crate) picked: Option<(u32, u32)>,
    pub(crate) pick: PickLine,
    pub(crate) undo: Option<UndoHunk>,
    pub(crate) show_more: ShowMore,
    pub(crate) file_length: u32,
    pub(crate) under: &'a mut dyn FnMut(u32) -> Vec<Inline>,
}

struct Look {
    wash: Rgba,
    strong: Rgba,
    bar: Rgba,
    sign: &'static str,
}

fn look(line: &Line) -> Option<Look> {
    match line {
        Line::Same(_) => None,
        Line::Removed(_) => Some(Look {
            wash: rgba(0xE0705A1A),
            strong: rgba(0xE0705A47),
            bar: rgba(0xE0705ACC),
            sign: "−",
        }),
        Line::Added(_) => Some(Look {
            wash: rgba(0x7FC48A17),
            strong: rgba(0x7FC48A40),
            bar: rgba(0x7FC48ACC),
            sign: "+",
        }),
    }
}

pub(crate) fn read_only(diff: &Diff, style: &CodeStyle) -> Columns {
    let style = &style.reading(Language::of_file(&diff.path));
    diff.hunks
        .iter()
        .enumerate()
        .fold(Columns::new(style), |columns, (index, hunk)| {
            let skipped = diff.hidden_lines(Gap::Above(index), 0);
            let columns = if index > 0 && skipped > 0 {
                columns.row(
                    band(style)
                        .w(px(gutter_width(2)))
                        .justify_end()
                        .pr(px(SIGN_WIDTH / 2.))
                        .child("⋯"),
                    unchanged(skipped, style),
                )
            } else {
                columns
            };
            unified_rows(hunk, style).fold(columns, |columns, (_, gutter, code)| {
                columns.row(gutter, code)
            })
        })
}

pub(crate) fn unified(diff: &Diff, style: &CodeStyle, review: Review) -> Columns {
    let style = &style.reading(Language::of_file(&diff.path));
    let mut columns = Columns::new(style);
    for (index, hunk) in diff.hunks.iter().enumerate() {
        if let Some((gutter, note)) = hunk_band(diff, index, gutter_width(2), style, &review) {
            columns = columns.row(gutter, note);
        }
        for (number, gutter, code) in unified_rows(hunk, style) {
            let (gutter, code) = pickable(gutter, code, number, &review);
            columns = columns.row(gutter, code);
            for inline in number.map_or_else(Vec::new, |number| (review.under)(number)) {
                columns = columns.row(blank(inline.height), placed(inline));
            }
        }
    }
    match last_gap(diff, style, &review) {
        Some(note) => columns.row(band(style).w(px(gutter_width(2))), note),
        None => columns,
    }
}

pub(crate) struct Sides {
    pub(crate) old: Columns,
    pub(crate) new: Columns,
}

pub(crate) fn side_by_side(diff: &Diff, style: &CodeStyle, review: Review) -> Sides {
    let style = &style.reading(Language::of_file(&diff.path));
    let mut old = Columns::new(style);
    let mut new = Columns::new(style);
    let empty_band = || (band(style).w(px(gutter_width(1))), band(style));
    for (index, hunk) in diff.hunks.iter().enumerate() {
        if let Some((gutter, note)) = hunk_band(diff, index, gutter_width(1), style, &review) {
            old = old.row(gutter, note);
            let (gutter, note) = empty_band();
            new = new.row(gutter, note);
        }
        for pair in pairs(hunk) {
            let number = pair.new_cell().map(|cell| cell.number);
            let (gutter, code) = side(pair.old_cell(), style);
            old = old.row(gutter, code);
            let (gutter, code) = side(pair.new_cell(), style);
            let (gutter, code) = pickable(gutter, code, number, &review);
            new = new.row(gutter, code);
            for inline in number.map_or_else(Vec::new, |number| (review.under)(number)) {
                old = old.row(blank(inline.height), blank(inline.height));
                new = new.row(blank(inline.height), placed(inline));
            }
        }
    }
    if let Some(note) = last_gap(diff, style, &review) {
        old = old.row(band(style).w(px(gutter_width(1))), note);
        let (gutter, note) = empty_band();
        new = new.row(gutter, note);
    }
    Sides { old, new }
}

fn gutter_width(numbers: usize) -> f32 {
    BAR_WIDTH + NUMBER_WIDTH * numbers as f32 + SIGN_WIDTH
}

fn blank(height: f32) -> Div {
    div().h(px(height)).flex_none()
}

fn placed(inline: Inline) -> Div {
    blank(inline.height).child(inline.content)
}

fn side(cell: Option<&Cell>, style: &CodeStyle) -> (Div, Div) {
    match cell {
        Some(cell) => row(cell.line, &[Some(cell.number)], cell.mark.clone(), style),
        None => {
            let empty = || blank(style.line_height()).bg(theme::ink(0.02));
            (empty().w(px(gutter_width(1))), empty())
        }
    }
}

fn band(style: &CodeStyle) -> Div {
    div()
        .h(px(BAND_HEIGHT))
        .my(px(BAND_MARGIN))
        .flex()
        .flex_none()
        .items_center()
        .bg(theme::ink(0.02))
        .font_family(theme::UI_FONT)
        .text_size(px(11.5))
        .text_color(style.line_number)
}

fn lines_named(count: u32) -> SharedString {
    match count {
        1 => "1 unchanged line".into(),
        count => format!("{count} unchanged lines").into(),
    }
}

fn unchanged(count: u32, style: &CodeStyle) -> Div {
    band(style)
        .pl(px(4.))
        .pr(px(16.))
        .whitespace_nowrap()
        .child(lines_named(count))
}

fn hunk_band(
    diff: &Diff,
    index: usize,
    gutter: f32,
    style: &CodeStyle,
    review: &Review,
) -> Option<(Div, Div)> {
    let gap = Gap::Above(index);
    let hidden = diff.hidden_lines(gap, review.file_length);
    if index == 0 && hidden == 0 && review.undo.is_none() {
        return None;
    }
    let undo = review.undo.clone().map(|undo| {
        band_button(("undo-hunk", index), "Undo")
            .debug_selector(move || format!("undo-hunk-{index}"))
            .tooltip(ui::hint("Put this part of the file back as it was"))
            .on_click(move |_, window, cx| undo(index, window, cx))
    });
    Some((
        band(style).w(px(gutter)).pl(px(6.)).children(undo),
        gap_note(gap, hidden, style, review),
    ))
}

fn last_gap(diff: &Diff, style: &CodeStyle, review: &Review) -> Option<Div> {
    let hidden = diff.hidden_lines(Gap::AfterLast, review.file_length);
    (hidden > 0 && review.file_length > 0).then(|| gap_note(Gap::AfterLast, hidden, style, review))
}

fn gap_note(gap: Gap, hidden: u32, style: &CodeStyle, review: &Review) -> Div {
    let show_more = review.show_more.clone();
    let id = match gap {
        Gap::Above(index) => ("show-more-above", index),
        Gap::AfterLast => ("show-more-below", 0),
    };
    band(style).pl(px(4.)).pr(px(16.)).whitespace_nowrap().when(
        hidden > 0 && review.file_length > 0,
        |note| {
            note.child(
                band_button(id, "Show more lines")
                    .debug_selector(move || format!("{}-{}", id.0, id.1))
                    .tooltip(ui::hint(format!("{} hidden here", lines_named(hidden))))
                    .on_click(move |_, window, cx| show_more(gap, window, cx)),
            )
        },
    )
}

fn band_button(id: (&'static str, usize), label: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .h(px(22.))
        .px(px(6.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .text_color(theme::text_muted())
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
        .child(label)
}

fn unified_rows<'a>(
    hunk: &'a Hunk,
    style: &'a CodeStyle,
) -> impl Iterator<Item = (Option<u32>, Div, Div)> + 'a {
    let (mut old, mut new) = (hunk.old_start, hunk.new_start);
    hunk.lines
        .iter()
        .zip(emphasis(&hunk.lines))
        .map(move |(line, mark)| {
            let numbers = match line {
                Line::Same(_) => [Some(old), Some(new)],
                Line::Removed(_) => [Some(old), None],
                Line::Added(_) => [None, Some(new)],
            };
            old += u32::from(numbers[0].is_some());
            new += u32::from(numbers[1].is_some());
            let (gutter, code) = row(line, &numbers, mark, style);
            (numbers[1], gutter, code)
        })
}

fn pickable(gutter: Div, code: Div, number: Option<u32>, review: &Review) -> (Div, Div) {
    let Some(number) = number else {
        return (gutter, code);
    };
    let wash = review
        .picked
        .is_some_and(|(first, last)| (first..=last).contains(&number))
        .then(|| theme::with_alpha(theme::accent(), 0.16));
    let part = |part: Div| {
        let pick = review.pick.clone();
        part.cursor_pointer()
            .when_some(wash, |part, wash| part.bg(wash))
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                pick(number, event.modifiers.shift, window, cx);
            })
    };
    (
        part(gutter).debug_selector(move || format!("diff-line-{number}")),
        part(code),
    )
}

fn row(
    line: &Line,
    numbers: &[Option<u32>],
    mark: Option<Range<usize>>,
    style: &CodeStyle,
) -> (Div, Div) {
    let (Line::Same(text) | Line::Removed(text) | Line::Added(text)) = line;
    let look = look(line);
    let mark = look
        .as_ref()
        .zip(mark)
        .map(|(look, range)| (range, Hsla::from(look.strong)));
    let part = || {
        div()
            .h(px(style.line_height()))
            .flex()
            .flex_none()
            .items_center()
            .when_some(look.as_ref(), |part, look| part.bg(look.wash))
    };
    let gutter = part()
        .w(px(gutter_width(numbers.len())))
        .child(
            div()
                .w(px(BAR_WIDTH))
                .h_full()
                .flex_none()
                .when_some(look.as_ref(), |bar, look| bar.bg(look.bar)),
        )
        .children(numbers.iter().map(|number| line_number(*number, style)))
        .child(
            div()
                .w(px(SIGN_WIDTH))
                .flex_none()
                .flex()
                .justify_center()
                .when_some(look.as_ref(), |sign, look| {
                    sign.text_color(look.bar).child(look.sign)
                }),
        );
    let code = part()
        .pl(px(4.))
        .pr(px(16.))
        .text_color(style.plain)
        .whitespace_nowrap()
        .child(style.line(text, mark));
    (gutter, code)
}

pub(crate) fn line_number(number: Option<u32>, style: &CodeStyle) -> Div {
    div()
        .w(px(NUMBER_WIDTH))
        .flex_none()
        .flex()
        .justify_end()
        .pr(px(6.))
        .text_color(style.line_number)
        .children(number.map(|number| number.to_string()))
}

pub(crate) fn counts(diff: &Diff) -> Div {
    let (added, removed) = diff.counts();
    line_counts(added, removed)
}

pub(crate) fn line_counts(added: usize, removed: usize) -> Div {
    div()
        .flex()
        .flex_none()
        .gap(px(6.))
        .font_family(theme::MONO_FONT)
        .text_size(px(12.))
        .when(added > 0, |counts| {
            counts.child(div().text_color(theme::green()).child(format!("+{added}")))
        })
        .when(removed > 0, |counts| {
            counts.child(
                div()
                    .text_color(theme::coral())
                    .child(format!("−{removed}")),
            )
        })
}
