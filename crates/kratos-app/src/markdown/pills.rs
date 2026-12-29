use std::ops::Range;

use gpui::{
    BorderStyle, Bounds, ContentMask, IntoElement, Pixels, SharedString, Styled, TextLayout,
    canvas, point, px, quad,
};

use super::{
    Fade, InlineCode, Mark,
    fading::shown_at,
    links::{CODE_SPACE, is_inside_a_file_link},
};
use crate::{
    code::interval_cuts,
    theme::{self, CodeTint},
};

const INSET_TO_LINE: f32 = 0.1;
const RADIUS_TO_LINE: f32 = 0.21;
const GAP_TO_TEXT: f32 = 0.08;
const PAD_TO_TEXT: f32 = 0.2;

#[derive(Clone, Debug, PartialEq)]
struct Row {
    letters: Range<usize>,
    top: Pixels,
    left: Pixels,
    right: Pixels,
}

fn rows_of(layout: &TextLayout, text: &str, letters: Range<usize>) -> Vec<Row> {
    let (Some(start), Some(end)) = (
        layout.position_for_index(letters.start),
        layout.position_for_index(letters.end),
    ) else {
        return Vec::new();
    };
    let mut row = Row {
        letters: letters.clone(),
        top: start.y,
        left: start.x,
        right: end.x,
    };
    if start.y == end.y {
        return vec![row];
    }
    row.letters.end = letters.start;
    row.right = start.x;
    let mut rows = Vec::new();
    for (at, letter) in text[letters.clone()].char_indices() {
        let after = letters.start + at + letter.len_utf8();
        let Some(edge) = layout.position_for_index(after) else {
            continue;
        };
        if edge.y > row.top {
            let next = Row {
                letters: row.letters.end..after,
                top: edge.y,
                left: layout.bounds().left(),
                right: edge.x,
            };
            rows.push(std::mem::replace(&mut row, next));
        } else {
            row.letters.end = after;
            row.right = edge.x;
        }
    }
    rows.push(row);
    rows.retain(|row| row.right > row.left);
    rows
}

fn pills_of(
    layout: &TextLayout,
    text: &str,
    code: &Range<usize>,
    text_size: f32,
) -> Vec<Bounds<Pixels>> {
    let rows = rows_of(layout, text, code.clone());
    let line = layout.line_height();
    let (gap, pad) = (px(text_size * GAP_TO_TEXT), px(text_size * PAD_TO_TEXT));
    let is_only_room = |row: &Row| CODE_SPACE.contains(&text[row.letters.clone()]);
    rows.iter()
        .filter(|row| !is_only_room(row))
        .map(|row| {
            let left = if row.letters.start == code.start {
                row.left + gap
            } else {
                row.left - pad
            };
            let right = if row.letters.end == code.end {
                row.right - gap
            } else {
                let words = text[row.letters.clone()].trim_end_matches(' ');
                layout
                    .position_for_index(row.letters.start + words.len())
                    .map_or(row.right, |edge| edge.x)
                    + pad
            };
            Bounds::from_corners(
                point(left, row.top + line * INSET_TO_LINE),
                point(right, row.top + line * (1. - INSET_TO_LINE)),
            )
        })
        .collect()
}

fn parts_of(
    layout: &TextLayout,
    text: &str,
    code: &Range<usize>,
    pill: Bounds<Pixels>,
    fades: &[Fade],
) -> Vec<(Bounds<Pixels>, f32)> {
    let inside: Vec<Fade> = fades
        .iter()
        .map(|(range, shown)| (range.start.max(code.start)..range.end.min(code.end), *shown))
        .filter(|(range, _)| range.start < range.end)
        .collect();
    if inside.is_empty() {
        return vec![(pill, 1.)];
    }
    let mut parts: Vec<(Bounds<Pixels>, f32)> = interval_cuts(code.clone(), &inside)
        .into_iter()
        .flat_map(|piece| {
            let shown = shown_at(&inside, piece.start);
            rows_of(layout, text, piece)
                .into_iter()
                .map(move |row| (row, shown))
        })
        .filter(|(row, _)| row.top <= pill.top() && pill.top() < row.top + layout.line_height())
        .map(|(row, shown)| {
            let part =
                Bounds::from_corners(point(row.left, pill.top()), point(row.right, pill.bottom()));
            (part, shown)
        })
        .collect();
    if let Some((first, _)) = parts.first_mut() {
        *first = Bounds::from_corners(pill.origin, first.bottom_right());
    }
    if let Some((last, _)) = parts.last_mut() {
        *last = Bounds::from_corners(last.origin, pill.bottom_right());
    }
    parts
}

pub(super) fn behind_code(
    text: SharedString,
    marks: &[(Range<usize>, Mark)],
    fades: &[Fade],
    layout: TextLayout,
    (text_size, code): (f32, InlineCode),
) -> Option<impl IntoElement + use<>> {
    let spans: Vec<Range<usize>> = marks
        .iter()
        .filter(|(range, mark)| *mark == Mark::Code && !is_inside_a_file_link(range, marks))
        .map(|(range, _)| with_its_room(range, marks))
        .collect();
    if spans.is_empty() {
        return None;
    }
    let fades = fades.to_vec();
    let CodeTint { fill, edge, .. } = match code {
        InlineCode::Tinted => theme::code_tint(),
        InlineCode::Plain => theme::plain_code_tint(),
    };
    let pills = canvas(
        |_, _, _| {},
        move |_, (), window, _| {
            let radius = layout.line_height() * RADIUS_TO_LINE;
            for span in &spans {
                for pill in pills_of(&layout, &text, span, text_size) {
                    for (part, shown) in parts_of(&layout, &text, span, pill, &fades) {
                        let faded = |color: gpui::Rgba| theme::with_alpha(color, color.a * shown);
                        let mask = ContentMask { bounds: part };
                        window.with_content_mask(Some(mask), |window| {
                            window.paint_quad(quad(
                                pill,
                                radius,
                                faded(fill),
                                px(1.),
                                faded(edge),
                                BorderStyle::Solid,
                            ));
                        });
                    }
                }
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    Some(pills)
}

fn with_its_room(code: &Range<usize>, marks: &[(Range<usize>, Mark)]) -> Range<usize> {
    let rooms = || marks.iter().filter(|(_, mark)| *mark == Mark::Room);
    let start = rooms()
        .find(|(room, _)| room.end == code.start)
        .map_or(code.start, |(room, _)| room.start);
    let end = rooms()
        .find(|(room, _)| room.start == code.end)
        .map_or(code.end, |(room, _)| room.end);
    start..end
}

#[cfg(test)]
mod tests {
    use gpui::{
        AppContext as _, Context, FontWeight, HeadlessAppContext, ParentElement, Render,
        StyledText, Window, div, font, size,
    };

    use super::*;
    use crate::markdown::{Block, Inline, LINE_HEIGHT, TEXT_SIZE, links, parse, runs};

    const LINE: &str =
        "Two folders, `Documents\\ChatGPT`: 26 GB (`cargo test --workspace --locked`)";

    struct Reply {
        inline: Inline,
        layout: TextLayout,
    }

    impl Render for Reply {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let Inline { text, marks } = &self.inline;
            let base = font(theme::UI_FONT);
            let runs = runs(
                text.len(),
                marks,
                (&base, FontWeight::NORMAL),
                InlineCode::Tinted,
            );
            let words = StyledText::new(text.clone()).with_runs(runs);
            self.layout = words.layout().clone();
            div()
                .size_full()
                .text_size(px(TEXT_SIZE))
                .line_height(px(LINE_HEIGHT))
                .child(words)
        }
    }

    fn shown() -> Inline {
        let files = crate::file_link::ProjectFileLinks::new(std::path::PathBuf::new());
        let Block::Paragraph(inline) = &parse(LINE)[0] else {
            panic!("a paragraph");
        };
        links::with_file_links(inline, &files)
    }

    fn code_in(inline: &Inline) -> Vec<Range<usize>> {
        inline
            .marks
            .iter()
            .filter(|(_, mark)| *mark == Mark::Code)
            .map(|(range, _)| range.clone())
            .collect()
    }

    fn at_each_width(check: impl Fn(&Inline, &TextLayout)) {
        let text_system = gpui_platform::current_platform(true).text_system();
        let mut cx = HeadlessAppContext::new(text_system);
        cx.update(|cx| crate::assets::load_fonts(cx));
        let inline = shown();
        for width in (120..720).step_by(12) {
            let reply = Reply {
                inline: inline.clone(),
                layout: TextLayout::default(),
            };
            let window = cx
                .open_window(size(px(width as f32), px(400.)), |_, cx| cx.new(|_| reply))
                .expect("a window");
            cx.run_until_parked();
            let layout = cx
                .read_window(&window, |reply, cx| reply.read(cx).layout.clone())
                .expect("a reply");
            check(&inline, &layout);
        }
    }

    #[test]
    fn a_pill_clears_its_letters_its_neighbors_and_the_lines_around_it() {
        at_each_width(|inline, layout| {
            for code in code_in(inline) {
                let span = with_its_room(&code, &inline.marks);
                let pills = pills_of(layout, &inline.text, &span, TEXT_SIZE);
                let at = |index| layout.position_for_index(index).expect("a place");
                let (first, last) = (pills[0], pills[pills.len() - 1]);
                assert!(first.right() > first.left());
                if at(span.end).y == at(code.end).y {
                    assert!(
                        at(span.end).x - last.right() >= px(1.),
                        "clear of what follows"
                    );
                    assert!(
                        last.right() - at(code.end).x >= px(2.),
                        "room after the letters"
                    );
                }
                if at(span.start).y == at(code.start).y {
                    assert!(first.left() - at(span.start).x >= px(1.));
                    assert!(at(code.start).x - first.left() >= px(2.));
                }
                for pair in pills.windows(2) {
                    assert!(
                        pair[1].top() - pair[0].bottom() >= px(4.),
                        "lines stay apart"
                    );
                }
                assert!(
                    pills
                        .iter()
                        .all(|pill| pill.right() <= layout.bounds().right() + px(4.))
                );
            }
        });
    }

    #[test]
    fn a_pill_fades_in_with_its_words_and_leaves_no_gap_between_them() {
        at_each_width(|inline, layout| {
            let code = code_in(inline).remove(1);
            let span = with_its_room(&code, &inline.marks);
            let word = code.start + "cargo ".len();
            let fades = [(word..word + "test ".len(), 0.4), (word + 5..span.end, 0.)];
            let mut seen = Vec::new();
            for pill in pills_of(layout, &inline.text, &span, TEXT_SIZE) {
                let parts = parts_of(layout, &inline.text, &span, pill, &fades);
                assert_eq!(parts[0].0.left(), pill.left());
                assert_eq!(parts[parts.len() - 1].0.right(), pill.right());
                for pair in parts.windows(2) {
                    assert!((pair[1].0.left() - pair[0].0.right()).abs() < px(0.01));
                }
                seen.extend(parts.into_iter().map(|(_, shown)| shown));
            }
            seen.dedup();
            assert_eq!(seen, [1., 0.4, 0.]);
        });
    }
}
