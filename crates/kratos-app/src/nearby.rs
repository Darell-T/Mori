use std::{
    cell::RefCell,
    collections::HashSet,
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, AvailableSpace, IntoElement, Pixels, Size, Styled, Window, canvas, ease_out_quint,
    px, size,
};

use crate::{
    motion::{self, Glide},
    selection::TextId,
};

mod rows;
mod tracked;
pub(crate) use rows::{Row, RowId, RowStretch};
use rows::{Rows, Seen};
use tracked::{Laid, Settled, Spot, Tracked};

pub(crate) const ABOVE_FIRST: f32 = 10.;
pub(crate) const ABOVE_EACH: f32 = 18.;
pub(crate) const BESIDE: f32 = 24.;
const NEARBY: f32 = 900.;
const VIEW_BEFORE_FIRST_FRAME: f32 = 1400.;
const GUESSED_HEIGHT: f32 = 240.;
const MEASURING_TIME: Duration = Duration::from_micros(1_500);
const MOST_MEASURED: usize = 16;
const MOST_ROWS_MEASURED: usize = 48;
const LONG_FROM_VIEWS: f32 = 2.;
const SHORT_UNDER_VIEWS: f32 = 1.5;
const ARRIVAL: Duration = Duration::from_millis(240);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Height {
    Guessed(f32),
    Known(f32),
}

impl Height {
    fn value(self) -> f32 {
        match self {
            Self::Guessed(height) | Self::Known(height) => height,
        }
    }

    fn doubted(self) -> Self {
        Self::Guessed(self.value())
    }

    fn with(self, height: f32) -> Self {
        match self {
            Self::Guessed(_) => Self::Guessed(height),
            Self::Known(_) => Self::Known(height),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ChatLength {
    Short,
    Long,
}

#[derive(Clone, Copy)]
struct Arrival {
    from: usize,
    at: Instant,
}

struct Entry {
    height: Height,
    rows: Option<Rows>,
}

impl Entry {
    fn unseen() -> Self {
        Self {
            height: Height::Guessed(GUESSED_HEIGHT),
            rows: None,
        }
    }
}

struct State {
    entries: Vec<Entry>,
    drawn: Range<usize>,
    view: Size<Pixels>,
    length: ChatLength,
    arrival: Arrival,
    sought: Option<TextId>,
    batch: usize,
}

pub(crate) struct Stretch {
    pub(crate) above: f32,
    pub(crate) drawn: Range<usize>,
    pub(crate) below: f32,
    pub(crate) to_measure: Vec<usize>,
}

pub(crate) struct Unmeasured {
    pub(crate) entries: Vec<(usize, AnyElement)>,
    pub(crate) build_time: Duration,
}

#[derive(Clone)]
pub(crate) struct NearbyEntries {
    state: Rc<RefCell<State>>,
    laid: Laid,
    glide: Glide,
}

impl NearbyEntries {
    pub(crate) fn new(glide: Glide) -> Self {
        let state = State {
            entries: Vec::new(),
            drawn: 0..0,
            view: Size::default(),
            length: ChatLength::Short,
            arrival: Arrival {
                from: 0,
                at: motion::instant(),
            },
            sought: None,
            batch: 1,
        };
        Self {
            state: Rc::new(RefCell::new(state)),
            laid: Laid::default(),
            glide,
        }
    }

    pub(crate) fn chat_opened(&self) {
        self.state.borrow_mut().arrival = Arrival {
            from: 0,
            at: motion::instant(),
        };
    }

    pub(crate) fn changed_from(&self, first: usize) {
        self.state.borrow_mut().doubt_from(first);
    }

    pub(crate) fn arrived(&self, entry: usize) -> f32 {
        let Arrival { from, at } = self.state.borrow().arrival;
        if entry < from {
            return 1.;
        }
        let elapsed = motion::instant().saturating_duration_since(at);
        ease_out_quint()((elapsed.as_secs_f32() / ARRIVAL.as_secs_f32()).min(1.))
    }

    pub(crate) fn lay_out(
        &self,
        count: usize,
        mut rows_of: impl FnMut(usize) -> Option<Vec<Row>>,
    ) -> Stretch {
        self.laid.forget();
        self.glide.advance();
        let mut state = self.state.borrow_mut();
        state.resize(count);
        let view = match f32::from(self.glide.handle.bounds().size.height) {
            0. => VIEW_BEFORE_FIRST_FRAME,
            height => {
                state.length = state.length_in(height);
                height
            }
        };
        let mut planned = HashSet::new();
        state.plan_nearby((&self.glide, view), &mut planned, &mut rows_of);
        if state.bring_sought_near(&self.glide, &mut planned, &mut rows_of) {
            state.plan_nearby((&self.glide, view), &mut planned, &mut rows_of);
        }
        let is_resting = !is_arriving(state.arrival) && !self.glide.is_moving();
        let to_measure = if is_resting {
            state.next_to_measure(&self.glide, &mut rows_of)
        } else {
            Vec::new()
        };
        if let Some(entry) = self.glide.aimed_at() {
            let top = ABOVE_FIRST + state.above(entry) + ABOVE_EACH;
            self.glide.glide_to_item(entry, top);
        }
        self.glide.keep_aiming_at_end();
        let reach = state.reach(&self.glide, view);
        state.pick_rows(reach);
        let end: f32 = state.above(count);
        Stretch {
            above: state.above(state.drawn.start),
            drawn: state.drawn.clone(),
            below: end - state.above(state.drawn.end),
            to_measure,
        }
    }

    pub(crate) fn rows_drawn(&self, entry: usize) -> RowStretch {
        let state = self.state.borrow();
        let rows = state.entries.get(entry).and_then(|it| it.rows.as_ref());
        match rows {
            Some(rows) if state.drawn.contains(&entry) => rows.stretch(),
            _ => RowStretch::whole(),
        }
    }

    pub(crate) fn tracked(&self, entry: usize, content: AnyElement) -> AnyElement {
        Tracked::new(content, Spot::Entry(entry), &self.laid).into_any_element()
    }

    pub(crate) fn tracked_row(&self, entry: usize, row: usize, content: AnyElement) -> AnyElement {
        Tracked::new(content, Spot::Row(entry, row), &self.laid).into_any_element()
    }

    pub(crate) fn settled(&self, list: impl IntoElement) -> impl IntoElement {
        Settled::new(list.into_any_element(), self.clone())
    }

    fn settle(&self, window: &mut Window) {
        let seen = self.laid.take(window);
        let mut state = self.state.borrow_mut();
        let scrolled = -f32::from(self.glide.handle.offset().y);
        let grown = state.learn(&seen, scrolled - ABOVE_FIRST);
        if grown != 0. {
            self.glide.content_above_grew(grown);
        }
        let view = self.glide.handle.bounds().size.height.into();
        let has_moved = grown != 0.;
        if has_moved || view > 0. && state.leaves_a_gap(state.in_view(&self.glide, view)) {
            motion::mark_moving();
            window.request_animation_frame();
        }
    }

    pub(crate) fn measure(&self, unmeasured: Unmeasured, widest: f32) -> impl IntoElement + use<> {
        let nearby = self.clone();
        canvas(
            move |bounds, window, cx| {
                let has_new_view = nearby.settle_view(bounds.size, widest);
                let width = text_width(bounds.size, widest);
                let space = size(AvailableSpace::Definite(width), AvailableSpace::MinContent);
                let started = Instant::now();
                let time_left = MEASURING_TIME.saturating_sub(unmeasured.build_time);
                let mut measured = 0;
                for (index, mut entry) in unmeasured.entries {
                    if measured > 0 && started.elapsed() >= time_left {
                        break;
                    }
                    let height = entry.layout_as_root(space, window, cx).height;
                    nearby.measured(index, height.into(), window);
                    measured += 1;
                }
                nearby.pace(measured, unmeasured.build_time + started.elapsed());
                if has_new_view || measured > 0 || nearby.is_unfinished() {
                    motion::mark_moving();
                    window.request_animation_frame();
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .top_0()
        .size_full()
    }

    fn pace(&self, measured: usize, took: Duration) {
        if measured > 0 {
            self.state.borrow_mut().batch = next_batch(measured, took);
        }
    }

    pub(crate) fn length(&self) -> ChatLength {
        self.state.borrow().length
    }

    pub(crate) fn space_beside(&self, widest: f32) -> f32 {
        let width = f32::from(self.state.borrow().view.width);
        ((width - widest) / 2.).max(BESIDE.min(width))
    }

    pub(crate) fn entry_being_read(&self) -> usize {
        self.entry_at(self.glide.reading_line())
    }

    pub(crate) fn first_in_view(&self) -> usize {
        self.entry_at(-f32::from(self.glide.handle.offset().y))
    }

    fn entry_at(&self, line: f32) -> usize {
        let line = line - ABOVE_FIRST - ABOVE_EACH;
        let state = self.state.borrow();
        let mut top = 0.;
        let started = state.entries.iter().take_while(|entry| {
            let has_started = top <= line;
            top += entry.height.value();
            has_started
        });
        started.count().saturating_sub(1)
    }

    pub(crate) fn glide_to(&self, entry: usize) {
        let state = self.state.borrow();
        if entry < state.entries.len() {
            let top = ABOVE_FIRST + state.above(entry) + ABOVE_EACH;
            self.glide.glide_to_item(entry, top);
        }
    }

    pub(crate) fn bring_near(&self, text: TextId) {
        self.state.borrow_mut().sought = Some(text);
    }

    fn is_unfinished(&self) -> bool {
        let state = self.state.borrow();
        is_arriving(state.arrival) || state.has_guesses()
    }

    fn settle_view(&self, view: Size<Pixels>, widest: f32) -> bool {
        let mut state = self.state.borrow_mut();
        let before = std::mem::replace(&mut state.view, view);
        if text_width(before, widest) != text_width(view, widest) {
            state.doubt_from(0);
        }
        before != view
    }

    fn measured(&self, entry: usize, height: f32, window: &mut Window) {
        #[cfg(test)]
        crate::perf::count(crate::perf::Counted::OffscreenMeasure);
        let mut seen = self.laid.take(window);
        seen.insert(Spot::Entry(entry), height);
        let mut state = self.state.borrow_mut();
        let is_above = entry < state.drawn.start;
        let Some(known) = state.entries.get_mut(entry) else {
            return;
        };
        let grown = height - known.height.value();
        known.learn(entry, &seen, (0., 0.));
        if is_above {
            self.glide.content_above_grew(grown);
        }
    }
}

fn is_arriving(arrival: Arrival) -> bool {
    motion::instant().saturating_duration_since(arrival.at) < ARRIVAL
}

fn text_width(view: Size<Pixels>, widest: f32) -> Pixels {
    (view.width - px(BESIDE * 2.)).min(px(widest))
}

fn next_batch(measured: usize, took: Duration) -> usize {
    let each = took.as_secs_f32() / measured as f32;
    let fits = MEASURING_TIME.as_secs_f32() / each.max(f32::EPSILON);
    (fits as usize).clamp(1, (measured * 2).min(MOST_MEASURED))
}

impl Entry {
    fn learn(&mut self, at: usize, seen: &Seen, (top, scrolled): (f32, f32)) -> f32 {
        let before = self.height.value();
        let Some(&height) = seen.get(&Spot::Entry(at)) else {
            return 0.;
        };
        self.height = Height::Known(height);
        match &mut self.rows {
            Some(rows) => rows.learn(at, seen, height, scrolled - top),
            None if top + before <= scrolled => height - before,
            None => 0.,
        }
    }
}

impl State {
    fn above(&self, entry: usize) -> f32 {
        let before = &self.entries[..entry.min(self.entries.len())];
        before.iter().map(|entry| entry.height.value()).sum()
    }

    fn doubt_from(&mut self, first: usize) {
        for entry in self.entries.iter_mut().skip(first) {
            entry.height = entry.height.doubted();
        }
    }

    fn has_guesses(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| matches!(entry.height, Height::Guessed(_)))
    }

    fn resize(&mut self, count: usize) {
        let known = self.entries.len();
        if count > known && known > 0 {
            self.arrival = Arrival {
                from: known,
                at: motion::instant(),
            };
        }
        self.entries.resize_with(count, Entry::unseen);
    }

    fn in_view(&self, glide: &Glide, view: f32) -> Range<f32> {
        let scrolled = if glide.is_resting_at_end() {
            (self.above(self.entries.len()) - view).max(0.)
        } else {
            -f32::from(glide.handle.offset().y)
        };
        scrolled..scrolled + view
    }

    fn reach(&self, glide: &Glide, view: f32) -> Range<f32> {
        let in_view = self.in_view(glide, view);
        in_view.start - NEARBY..in_view.end + NEARBY
    }

    fn plan_nearby(
        &mut self,
        (glide, view): (&Glide, f32),
        planned: &mut HashSet<usize>,
        rows_of: &mut impl FnMut(usize) -> Option<Vec<Row>>,
    ) {
        loop {
            self.drawn = self.reaching(self.reach(glide, view));
            let unplanned: Vec<usize> = self
                .drawn
                .clone()
                .filter(|entry| planned.insert(*entry))
                .collect();
            if unplanned.is_empty() {
                return;
            }
            for entry in unplanned {
                if let Some(rows) = rows_of(entry) {
                    self.plan(entry, rows, glide);
                }
            }
        }
    }

    fn plan(&mut self, at: usize, rows: Vec<Row>, glide: &Glide) {
        let view = f32::from(glide.handle.bounds().size.height);
        let is_above = self.above(at + 1) <= self.in_view(glide, view).start;
        let entry = &mut self.entries[at];
        let before = entry.height.value();
        let rows = Rows::planned(rows, entry.rows.take());
        let height = rows.height();
        entry.height = entry.height.with(height);
        entry.rows = Some(rows);
        if height != before && is_above {
            glide.content_above_grew(height - before);
        }
    }

    fn bring_sought_near(
        &mut self,
        glide: &Glide,
        planned: &mut HashSet<usize>,
        rows_of: &mut impl FnMut(usize) -> Option<Vec<Row>>,
    ) -> bool {
        let Some(text) = self.sought.take() else {
            return false;
        };
        if text.entry >= self.entries.len() {
            return false;
        }
        if planned.insert(text.entry)
            && let Some(rows) = rows_of(text.entry)
        {
            self.plan(text.entry, rows, glide);
        }
        let entry = self.above(text.entry);
        let rows = self.entries[text.entry].rows.as_ref();
        let place = rows.map_or(0., |rows| rows.top_of(text));
        let view = f32::from(glide.handle.bounds().size.height);
        let in_view = self.in_view(glide, view);
        let near = in_view.start - NEARBY / 2.0..in_view.end + NEARBY / 2.0;
        let is_near = near.contains(&(entry + place));
        if !is_near {
            glide.jump_to(ABOVE_FIRST + entry + place);
        }
        !is_near
    }

    fn next_to_measure(
        &mut self,
        glide: &Glide,
        rows_of: &mut impl FnMut(usize) -> Option<Vec<Row>>,
    ) -> Vec<usize> {
        let mut to_measure = Vec::new();
        for entry in self.nearest_guesses() {
            let rows = rows_of(entry);
            let is_too_long = rows
                .as_ref()
                .is_some_and(|rows| rows.len() > MOST_ROWS_MEASURED);
            if let Some(rows) = rows {
                self.plan(entry, rows, glide);
            }
            if is_too_long {
                let height = self.entries[entry].height.value();
                self.entries[entry].height = Height::Known(height);
            } else {
                to_measure.push(entry);
            }
        }
        to_measure
    }

    fn pick_rows(&mut self, reach: Range<f32>) {
        let mut top = self.above(self.drawn.start);
        for entry in &mut self.entries[self.drawn.clone()] {
            if let Some(rows) = &mut entry.rows {
                rows.pick(reach.start - top..reach.end - top);
            }
            top += entry.height.value();
        }
    }

    fn learn(&mut self, seen: &Seen, scrolled: f32) -> f32 {
        let mut top = self.above(self.drawn.start);
        let mut grown = 0.;
        for at in self.drawn.clone() {
            let Some(entry) = self.entries.get_mut(at) else {
                break;
            };
            let before = entry.height.value();
            grown += entry.learn(at, seen, (top, scrolled));
            top += before;
        }
        grown
    }

    fn leaves_a_gap(&self, view: Range<f32>) -> bool {
        let mut top = self.above(self.drawn.start);
        if view.start < top {
            return true;
        }
        for entry in &self.entries[self.drawn.clone()] {
            let in_entry = view.start - top..view.end - top;
            if entry.rows.as_ref().is_some_and(|it| it.skips(in_entry)) {
                return true;
            }
            top += entry.height.value();
        }
        self.drawn.end < self.entries.len() && top < view.end
    }

    fn length_in(&self, view: f32) -> ChatLength {
        let heights = self.entries.iter().map(|entry| entry.height);
        let known: f32 = match self.length {
            ChatLength::Long => heights.map(Height::value).sum(),
            ChatLength::Short => heights
                .filter_map(|height| match height {
                    Height::Known(height) => Some(height),
                    Height::Guessed(_) => None,
                })
                .sum(),
        };
        let long_from = match self.length {
            ChatLength::Long => SHORT_UNDER_VIEWS,
            ChatLength::Short => LONG_FROM_VIEWS,
        };
        if known >= view * long_from {
            ChatLength::Long
        } else {
            ChatLength::Short
        }
    }

    fn reaching(&self, view: Range<f32>) -> Range<usize> {
        rows::reaching(self.entries.iter().map(|entry| entry.height.value()), view)
    }

    fn nearest_guesses(&self) -> Vec<usize> {
        let is_guess = |entry: &usize| matches!(self.entries[*entry].height, Height::Guessed(_));
        let above = (0..self.drawn.start).rev().filter(is_guess);
        let below = (self.drawn.end..self.entries.len()).filter(is_guess);
        above.chain(below).take(self.batch).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDEST: f32 = 720.;

    fn known(height: f32) -> Entry {
        Entry {
            height: Height::Known(height),
            rows: None,
        }
    }

    #[test]
    fn heights_are_kept_until_the_text_wraps_differently() {
        let nearby = NearbyEntries::new(Glide::new());
        let seen_at = |width: f32| {
            nearby.settle_view(size(px(width), px(600.)), WIDEST);
            let state = nearby.state.borrow();
            state.entries.iter().map(|it| it.height).collect::<Vec<_>>()
        };
        seen_at(1200.);
        nearby.state.borrow_mut().entries = vec![known(80.)];
        assert_eq!(seen_at(900.), [Height::Known(80.)]);
        assert_eq!(seen_at(WIDEST + BESIDE * 2.), [Height::Known(80.)]);
        assert_eq!(seen_at(WIDEST), [Height::Guessed(80.)]);
    }

    #[test]
    fn slow_messages_are_measured_one_at_a_time_and_quick_ones_in_larger_batches() {
        assert_eq!(next_batch(1, Duration::from_millis(9)), 1);
        assert_eq!(next_batch(1, Duration::from_micros(10)), 2);
        assert_eq!(next_batch(8, Duration::from_micros(3_000)), 4);
        assert_eq!(next_batch(16, Duration::from_micros(10)), MOST_MEASURED);
    }

    #[test]
    fn only_what_grew_above_the_view_moves_the_chat() {
        let nearby = NearbyEntries::new(Glide::new());
        let mut state = nearby.state.borrow_mut();
        state.entries = vec![known(100.), known(100.), known(100.)];
        state.drawn = 0..3;
        let seen = Seen::from([
            (Spot::Entry(0), 130.),
            (Spot::Entry(1), 160.),
            (Spot::Entry(2), 100.),
        ]);
        assert_eq!(state.learn(&seen, 150.), 30.);
        assert_eq!(state.above(3), 390.);
        assert_eq!(state.learn(&seen, 150.), 0., "it is learned once");
    }

    #[test]
    fn a_long_turn_is_guessed_row_by_row_and_never_measured_whole() {
        let nearby = NearbyEntries::new(Glide::new());
        let rows = || -> Vec<Row> {
            (0..500)
                .map(|at| Row {
                    id: RowId::Block(0, at),
                    height: 50.,
                })
                .collect()
        };
        nearby.state.borrow_mut().arrival.at = motion::instant() - ARRIVAL;
        let stretch = nearby.lay_out(2, |_| Some(rows()));
        assert_eq!(stretch.drawn, 1..2);
        assert!(stretch.to_measure.is_empty());
        let above = nearby.state.borrow().entries[0].height;
        let guess = Height::Known(ABOVE_EACH + 500. * 50.);
        assert_eq!(above, guess, "its guess is good enough");
        let drawn = nearby.rows_drawn(1).rows;
        assert!(drawn.end == 500 && drawn.len() < 60, "{drawn:?}");
    }
}
