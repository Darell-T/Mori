use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
};

use gpui::{
    Bounds, CursorStyle, DispatchPhase, Hitbox, HitboxBehavior, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, SharedString, Styled,
    TextLayout, Window, canvas, fill, point, px, quad,
};

use crate::{find_in_chat::Hit, markdown::Passage, motion::Glide, text_match, theme};

const EDGE_SCROLL: f32 = 0.35;
const VIEW_EDGE: Pixels = px(24.);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct TextId {
    pub(crate) entry: usize,
    pub(crate) part: usize,
    pub(crate) block: usize,
    pub(crate) line: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Spot {
    text: TextId,
    at: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    anchor: Spot,
    head: Spot,
}

impl Span {
    fn range_in(self, id: TextId, length: usize) -> Option<Range<usize>> {
        let first = self.anchor.min(self.head);
        let last = self.anchor.max(self.head);
        if first == last || id < first.text || last.text < id {
            return None;
        }
        let start = if first.text == id { first.at } else { 0 };
        let end = if last.text == id { last.at } else { length };
        Some(start.min(length)..end.min(length))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Selected {
    #[default]
    Nothing,
    Dragging(Span),
    Kept(Span),
}

impl Selected {
    fn span(self) -> Option<Span> {
        match self {
            Self::Nothing => None,
            Self::Dragging(span) | Self::Kept(span) => Some(span),
        }
    }
}

struct Drawn {
    id: TextId,
    text: SharedString,
    layout: TextLayout,
    visible: Bounds<Pixels>,
}

impl Drawn {
    fn distance(&self, position: Point<Pixels>) -> (Pixels, Pixels) {
        let outside =
            |at: Pixels, from: Pixels, to: Pixels| (from - at).max(at - to).max(Pixels::ZERO);
        (
            outside(position.y, self.visible.top(), self.visible.bottom()),
            outside(position.x, self.visible.left(), self.visible.right()),
        )
    }

    fn letter_at(&self, position: Point<Pixels>) -> usize {
        let lowest = self.layout.bounds().bottom() - px(1.);
        let position = point(position.x, position.y.min(lowest));
        let (Ok(at) | Err(at)) = self.layout.index_for_position(position);
        self.text.floor_char_boundary(at)
    }

    fn spot_at(&self, position: Point<Pixels>) -> Spot {
        let at = self.letter_at(position);
        let next = self.text.ceil_char_boundary(at + 1);
        let edges = (
            self.layout.position_for_index(at),
            self.layout.position_for_index(next),
        );
        let is_past_middle = matches!(edges, (Some(left), Some(right))
            if left.y == right.y && position.x > (left.x + right.x) / 2.);
        Spot {
            text: self.id,
            at: if is_past_middle { next } else { at },
        }
    }

    fn span(&self, range: Range<usize>) -> Span {
        let spot = |at| Spot { text: self.id, at };
        Span {
            anchor: spot(range.start),
            head: spot(range.end),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum BringIntoView {
    #[default]
    Done,
    Wanted,
    Drawn(Bounds<Pixels>),
}

#[derive(Default)]
struct Finding {
    query: SharedString,
    current: Option<Hit>,
    into_view: BringIntoView,
}

impl Finding {
    fn paint(&mut self, id: TextId, text: &str, layout: &TextLayout, window: &mut Window) {
        if self.query.is_empty() {
            return;
        }
        for range in text_match::matches(text, &self.query) {
            let is_current = self
                .current
                .as_ref()
                .is_some_and(|hit| hit.text == id && hit.range == range);
            let lines = lines_of(layout, range);
            if is_current
                && let (BringIntoView::Wanted, Some(first)) = (self.into_view, lines.first())
            {
                self.into_view = BringIntoView::Drawn(*first);
            }
            for line in lines {
                window.paint_quad(marked(line, is_current));
            }
        }
    }
}

#[derive(Default)]
struct State {
    selected: Selected,
    finding: Finding,
    drawn: Vec<Drawn>,
}

impl State {
    fn nearest(&self, position: Point<Pixels>) -> Option<&Drawn> {
        self.drawn.iter().min_by(|one, other| {
            one.distance(position)
                .partial_cmp(&other.distance(position))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    }

    fn press(&mut self, event: &MouseDownEvent, before: Selected) {
        let Some(drawn) = self.nearest(event.position) else {
            return;
        };
        let head = drawn.spot_at(event.position);
        self.selected = match (event.click_count, before) {
            (2, _) => {
                Selected::Kept(drawn.span(word_at(&drawn.text, drawn.letter_at(event.position))))
            }
            (3.., _) => {
                Selected::Kept(drawn.span(line_at(&drawn.text, drawn.letter_at(event.position))))
            }
            (_, Selected::Kept(span)) if event.modifiers.shift => Selected::Dragging(Span {
                anchor: span.anchor,
                head,
            }),
            _ => Selected::Dragging(Span { anchor: head, head }),
        };
    }

    fn drag_to(&mut self, position: Point<Pixels>) {
        let head = self.nearest(position).map(|drawn| drawn.spot_at(position));
        if let (Selected::Dragging(span), Some(head)) = (&mut self.selected, head) {
            span.head = head;
        }
    }

    fn release(&mut self) {
        if let Selected::Dragging(span) = self.selected {
            self.selected = if span.anchor == span.head {
                Selected::Nothing
            } else {
                Selected::Kept(span)
            };
        }
    }
}

fn word_at(text: &str, at: usize) -> Range<usize> {
    let is_word = |letter: char| letter.is_alphanumeric() || letter == '_';
    let Some(pressed) = text[at..].chars().next() else {
        return at..at;
    };
    if !is_word(pressed) {
        return at..at + pressed.len_utf8();
    }
    let start = text[..at]
        .rfind(|letter| !is_word(letter))
        .map_or(0, |before| text.ceil_char_boundary(before + 1));
    let end = text[at..]
        .find(|letter| !is_word(letter))
        .map_or(text.len(), |length| at + length);
    start..end
}

fn line_at(text: &str, at: usize) -> Range<usize> {
    let start = text[..at].rfind('\n').map_or(0, |before| before + 1);
    let end = text[at..]
        .find('\n')
        .map_or(text.len(), |length| at + length);
    start..end
}

#[derive(Clone, Default)]
pub(crate) struct TextSelection(Rc<RefCell<State>>);

impl TextSelection {
    fn span(&self) -> Option<Span> {
        self.0.borrow().selected.span()
    }

    pub(crate) fn forget_drawn(&self) {
        self.0.borrow_mut().drawn = Vec::new();
    }

    pub(crate) fn has_text(&self) -> bool {
        self.span().is_some_and(|span| span.anchor != span.head)
    }

    pub(crate) fn mark_matches(&self, query: SharedString, current: Option<Hit>) {
        let into_view = if current.is_some() {
            BringIntoView::Wanted
        } else {
            BringIntoView::Done
        };
        self.0.borrow_mut().finding = Finding {
            query,
            current,
            into_view,
        };
    }

    pub(crate) fn keep_marking(&self, current: Option<Hit>) {
        self.0.borrow_mut().finding.current = current;
    }

    pub(crate) fn seeks(&self, id: TextId) -> bool {
        let state = self.0.borrow();
        let sought = state.finding.current.as_ref();
        sought.is_some_and(|hit| {
            TextId {
                line: 0,
                ..hit.text
            } == id
        })
    }

    fn bring_into_view(&self, view: Bounds<Pixels>, glide: &Glide, window: &mut Window) {
        let mut state = self.0.borrow_mut();
        let BringIntoView::Drawn(line) = state.finding.into_view else {
            return;
        };
        state.finding.into_view = BringIntoView::Done;
        let is_in_view =
            line.top() >= view.top() + VIEW_EDGE && line.bottom() <= view.bottom() - VIEW_EDGE;
        if !is_in_view {
            glide.scroll_by((view.center().y - line.center().y).into());
            window.request_animation_frame();
        }
    }

    pub(crate) fn copied_from(&self, passages: &[Passage]) -> String {
        let Some(span) = self.span() else {
            return String::new();
        };
        let picked: Vec<(&Passage, Range<usize>)> = passages
            .iter()
            .filter_map(|passage| Some((passage, span.range_in(passage.id, passage.text.len())?)))
            .collect();
        let is_one_text = picked.len() == 1;
        let mut copied = String::new();
        for (passage, range) in picked {
            copied.push_str(passage.gap);
            if range.start == 0 && !is_one_text {
                copied.push_str(&passage.marker);
            }
            copied.push_str(&passage.shown_words(range));
        }
        copied.trim_matches('\n').to_owned()
    }

    pub(crate) fn behind(
        &self,
        id: TextId,
        text: SharedString,
        layout: TextLayout,
    ) -> impl IntoElement + use<> {
        let selection = self.clone();
        canvas(
            |bounds, window, _| {
                let visible = bounds.intersect(&window.content_mask().bounds);
                (!visible.is_empty()).then(|| {
                    (
                        visible,
                        window.insert_hitbox(bounds, HitboxBehavior::Normal),
                    )
                })
            },
            move |_, on_screen, window, _| {
                let visible = on_screen.map(|(visible, hitbox)| {
                    window.set_cursor_style(CursorStyle::IBeam, &hitbox);
                    visible
                });
                selection.paint_behind((id, text, layout), visible, window);
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    pub(crate) fn behind_lines(
        &self,
        first: TextId,
        lines: Vec<(SharedString, TextLayout)>,
    ) -> impl IntoElement + use<> {
        let selection = self.clone();
        canvas(
            |bounds, window, _| {
                let is_on_screen = bounds.intersects(&window.content_mask().bounds);
                is_on_screen.then(|| window.insert_hitbox(bounds, HitboxBehavior::Normal))
            },
            move |_, hitbox, window, _| {
                if let Some(hitbox) = hitbox {
                    window.set_cursor_style(CursorStyle::IBeam, &hitbox);
                }
                let mask = window.content_mask().bounds;
                for (line, (text, layout)) in lines.into_iter().enumerate() {
                    let id = TextId { line, ..first };
                    let visible = layout.bounds().intersect(&mask);
                    let visible = (!visible.is_empty()).then_some(visible);
                    selection.paint_behind((id, text, layout), visible, window);
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    fn paint_behind(
        &self,
        (id, text, layout): (TextId, SharedString, TextLayout),
        visible: Option<Bounds<Pixels>>,
        window: &mut Window,
    ) {
        let mut state = self.0.borrow_mut();
        state.finding.paint(id, &text, &layout, window);
        let Some(visible) = visible else {
            return;
        };
        let range = state
            .selected
            .span()
            .and_then(|span| span.range_in(id, text.len()));
        if let Some(range) = range {
            for line in lines_of(&layout, range) {
                window.paint_quad(fill(line, theme::selection()));
            }
        }
        state.drawn.push(Drawn {
            id,
            text,
            layout,
            visible,
        });
    }

    pub(crate) fn mouse(&self, glide: &Glide) -> impl IntoElement + use<> {
        let drawn = self.clone();
        let selection = self.clone();
        let glide = glide.clone();
        canvas(
            move |bounds, window, _| {
                drawn.0.borrow_mut().drawn.clear();
                window.insert_hitbox(bounds, HitboxBehavior::Normal)
            },
            move |bounds, hitbox, window, _| {
                selection.bring_into_view(bounds, &glide, window);
                selection.scroll_past_edge(bounds, glide, window);
                selection.listen(hitbox, window);
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    fn scroll_past_edge(&self, view: Bounds<Pixels>, glide: Glide, window: &mut Window) {
        if !matches!(self.0.borrow().selected, Selected::Dragging(_)) {
            return;
        }
        let mouse_y = window.mouse_position().y;
        let past =
            (mouse_y - view.bottom()).max(Pixels::ZERO) - (view.top() - mouse_y).max(Pixels::ZERO);
        if past == Pixels::ZERO {
            return;
        }
        let selection = self.clone();
        let view = window.current_view();
        window.on_next_frame(move |window, cx| {
            glide.scroll_by(-f32::from(past) * EDGE_SCROLL);
            selection.0.borrow_mut().drag_to(window.mouse_position());
            cx.notify(view);
        });
    }

    fn listen(&self, hitbox: Hitbox, window: &mut Window) {
        let selection = self.clone();
        let view = window.current_view();
        let before_press = Cell::new(Selected::Nothing);
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if event.button != MouseButton::Left {
                return;
            }
            let mut state = selection.0.borrow_mut();
            if phase == DispatchPhase::Capture {
                before_press.set(std::mem::take(&mut state.selected));
            } else if hitbox.is_hovered(window) {
                state.press(event, before_press.take());
            }
            cx.notify(view);
        });
        let selection = self.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            let mut state = selection.0.borrow_mut();
            if phase != DispatchPhase::Bubble || !matches!(state.selected, Selected::Dragging(_)) {
                return;
            }
            if event.pressed_button == Some(MouseButton::Left) {
                state.drag_to(event.position);
            } else {
                state.release();
            }
            cx.notify(view);
        });
        let selection = self.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, _, _, _| {
            if event.button == MouseButton::Left {
                selection.0.borrow_mut().release();
            }
        });
    }
}

fn marked(line: Bounds<Pixels>, is_current: bool) -> PaintQuad {
    let (color, edge) = if is_current {
        (theme::match_now(), theme::match_edge())
    } else {
        (theme::match_elsewhere(), theme::ink(0.))
    };
    let around = Bounds::from_corners(
        line.origin + point(px(-1.), px(1.)),
        line.bottom_right() + point(px(1.), px(-1.)),
    );
    quad(
        around,
        px(4.),
        color,
        px(1.),
        edge,
        gpui::BorderStyle::Solid,
    )
}

fn lines_of(layout: &TextLayout, range: Range<usize>) -> Vec<Bounds<Pixels>> {
    let ends = (
        layout.position_for_index(range.start),
        layout.position_for_index(range.end),
    );
    let (Some(start), Some(end)) = ends else {
        return Vec::new();
    };
    let line = layout.line_height();
    let sides = layout.bounds();
    if start.y == end.y {
        return vec![Bounds::from_corners(start, point(end.x, end.y + line))];
    }
    let first = Bounds::from_corners(start, point(sides.right(), start.y + line));
    let between = Bounds::from_corners(
        point(sides.left(), start.y + line),
        point(sides.right(), end.y),
    );
    let last = Bounds::from_corners(point(sides.left(), end.y), point(end.x, end.y + line));
    vec![first, between, last]
}

#[cfg(test)]
impl TextSelection {
    pub(crate) fn first_text_in_view(&self) -> Option<(TextId, Pixels)> {
        let state = self.0.borrow();
        let whole = |drawn: &&Drawn| drawn.visible.size == drawn.layout.bounds().size;
        let first = state.drawn.iter().find(whole)?;
        Some((first.id, first.visible.top()))
    }

    pub(crate) fn top_of(&self, id: TextId) -> Option<Pixels> {
        let state = self.0.borrow();
        let drawn = state.drawn.iter().find(|drawn| drawn.id == id)?;
        Some(drawn.layout.bounds().top())
    }

    pub(crate) fn bounds_of_text_with(&self, words: &str) -> Option<Bounds<Pixels>> {
        let state = self.0.borrow();
        let drawn = state.drawn.iter().find(|it| it.text.contains(words))?;
        Some(drawn.layout.bounds())
    }

    pub(crate) fn top_of_text_with(&self, words: &str) -> Option<Pixels> {
        self.bounds_of_text_with(words).map(|bounds| bounds.top())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_double_click_takes_the_whole_word() {
        let text = "clamp the_width (é)";
        assert_eq!(&text[word_at(text, 8)], "the_width");
        assert_eq!(&text[word_at(text, 0)], "clamp");
        assert_eq!(&text[word_at(text, 17)], "é");
        assert_eq!(&text[word_at(text, 16)], "(");
        assert_eq!(word_at(text, text.len()), text.len()..text.len());
    }

    #[test]
    fn a_triple_click_takes_the_whole_line() {
        let text = "one\ntwo words\nthree";
        assert_eq!(&text[line_at(text, 6)], "two words");
        assert_eq!(&text[line_at(text, 15)], "three");
    }
}
