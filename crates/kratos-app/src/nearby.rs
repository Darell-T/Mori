use std::{
    cell::RefCell,
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, AvailableSpace, IntoElement, Pixels, Size, Styled, canvas, ease_out_quint, px, size,
};

use crate::motion::{self, Glide};

pub(crate) const ABOVE_FIRST: f32 = 10.;
pub(crate) const ABOVE_EACH: f32 = 18.;
pub(crate) const BESIDE: f32 = 24.;
const NEARBY: f32 = 900.;
const VIEW_BEFORE_FIRST_FRAME: f32 = 1400.;
const GUESSED_HEIGHT: f32 = 240.;
const MEASURED_PER_FRAME: usize = 8;
const LONG_FROM_VIEWS: f32 = 2.;
const SHORT_UNDER_VIEWS: f32 = 1.5;
const ARRIVAL: Duration = Duration::from_millis(240);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Height {
    Guessed(f32),
    Measured(f32),
}

impl Height {
    fn value(self) -> f32 {
        match self {
            Self::Guessed(height) | Self::Measured(height) => height,
        }
    }

    fn doubted(self) -> Self {
        Self::Guessed(self.value())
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

struct State {
    heights: Vec<Height>,
    drawn: Range<usize>,
    view: Size<Pixels>,
    length: ChatLength,
    arrival: Arrival,
}

pub(crate) struct Stretch {
    pub(crate) above: f32,
    pub(crate) drawn: Range<usize>,
    pub(crate) below: f32,
    pub(crate) to_measure: Vec<usize>,
}

#[derive(Clone)]
pub(crate) struct NearbyEntries {
    state: Rc<RefCell<State>>,
    glide: Glide,
}

impl NearbyEntries {
    pub(crate) fn new(glide: Glide) -> Self {
        let state = State {
            heights: Vec::new(),
            drawn: 0..0,
            view: Size::default(),
            length: ChatLength::Short,
            arrival: Arrival {
                from: 0,
                at: motion::instant(),
            },
        };
        Self {
            state: Rc::new(RefCell::new(state)),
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
        for height in self.state.borrow_mut().heights.iter_mut().skip(first) {
            *height = height.doubted();
        }
    }

    pub(crate) fn arrived(&self, entry: usize) -> f32 {
        let Arrival { from, at } = self.state.borrow().arrival;
        if entry < from {
            return 1.;
        }
        let elapsed = motion::instant().saturating_duration_since(at);
        ease_out_quint()((elapsed.as_secs_f32() / ARRIVAL.as_secs_f32()).min(1.))
    }

    pub(crate) fn lay_out(&self, count: usize) -> Stretch {
        let mut state = self.state.borrow_mut();
        state.learn_from_last_frame(&self.glide);
        state.resize(count);
        let view = match f32::from(self.glide.handle.bounds().size.height) {
            0. => VIEW_BEFORE_FIRST_FRAME,
            height => {
                state.length = state.length_in(height);
                height
            }
        };
        let total: f32 = state.heights.iter().copied().map(Height::value).sum();
        let scrolled = if self.glide.is_resting_at_end() {
            (total - view).max(0.)
        } else {
            -f32::from(self.glide.handle.offset().y)
        };
        state.drawn = state.reaching(scrolled - NEARBY..scrolled + view + NEARBY);
        let sum = |range: Range<usize>| {
            state.heights[range]
                .iter()
                .copied()
                .map(Height::value)
                .sum()
        };
        Stretch {
            above: sum(0..state.drawn.start),
            drawn: state.drawn.clone(),
            below: sum(state.drawn.end..count),
            to_measure: state.nearest_guesses(),
        }
    }

    pub(crate) fn measure(
        &self,
        entries: Vec<(usize, AnyElement)>,
        widest: f32,
    ) -> impl IntoElement + use<> {
        let nearby = self.clone();
        canvas(
            move |bounds, window, cx| {
                let has_new_view = nearby.settle_view(bounds.size, widest);
                let is_measuring = !entries.is_empty();
                let width = text_width(bounds.size, widest);
                let space = size(AvailableSpace::Definite(width), AvailableSpace::MinContent);
                for (index, mut entry) in entries {
                    let height = entry.layout_as_root(space, window, cx).height;
                    nearby.measured(index, height.into());
                }
                if has_new_view || is_measuring || nearby.is_arriving() {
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
        let started = state.heights.iter().take_while(|height| {
            let has_started = top <= line;
            top += height.value();
            has_started
        });
        started.count().saturating_sub(1)
    }

    pub(crate) fn glide_to(&self, entry: usize) {
        let state = self.state.borrow();
        if let Some(before) = state.heights.get(..entry) {
            let above: f32 = before.iter().copied().map(Height::value).sum();
            self.glide.glide_to(ABOVE_FIRST + above + ABOVE_EACH);
        }
    }

    pub(crate) fn bring_near(&self, entry: usize) {
        let state = self.state.borrow();
        if state.drawn.contains(&entry) {
            return;
        }
        if let Some(before) = state.heights.get(..entry) {
            let above: f32 = before.iter().copied().map(Height::value).sum();
            self.glide.jump_to(ABOVE_FIRST + above);
        }
    }

    fn is_arriving(&self) -> bool {
        motion::instant().saturating_duration_since(self.state.borrow().arrival.at) < ARRIVAL
    }

    fn settle_view(&self, view: Size<Pixels>, widest: f32) -> bool {
        let mut state = self.state.borrow_mut();
        let before = std::mem::replace(&mut state.view, view);
        if text_width(before, widest) != text_width(view, widest) {
            for height in &mut state.heights {
                *height = height.doubted();
            }
        }
        before != view
    }

    fn measured(&self, entry: usize, height: f32) {
        #[cfg(test)]
        crate::perf::count(crate::perf::Counted::OffscreenMeasure);
        let mut state = self.state.borrow_mut();
        let Some(known) = state.heights.get_mut(entry) else {
            return;
        };
        let grown = height - known.value();
        *known = Height::Measured(height);
        if entry < state.drawn.start {
            self.glide.content_above_grew(grown);
        }
    }
}

fn text_width(view: Size<Pixels>, widest: f32) -> Pixels {
    (view.width - px(BESIDE * 2.)).min(px(widest))
}

impl State {
    fn learn_from_last_frame(&mut self, glide: &Glide) {
        for (child, entry) in (1..).zip(self.drawn.clone()) {
            let drawn = glide.handle.bounds_for_item(child);
            if let (Some(height), Some(bounds)) = (self.heights.get_mut(entry), drawn) {
                *height = Height::Measured(bounds.size.height.into());
            }
        }
    }

    fn resize(&mut self, count: usize) {
        let known = self.heights.len();
        if count > known && known > 0 {
            self.arrival = Arrival {
                from: known,
                at: motion::instant(),
            };
        }
        self.heights.resize(count, Height::Guessed(GUESSED_HEIGHT));
    }

    fn length_in(&self, view: f32) -> ChatLength {
        let known: f32 = match self.length {
            ChatLength::Long => self.heights.iter().copied().map(Height::value).sum(),
            ChatLength::Short => self
                .heights
                .iter()
                .filter_map(|height| match height {
                    Height::Measured(height) => Some(height),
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
        let mut bottom = 0.;
        let mut first = self.heights.len();
        for (entry, height) in self.heights.iter().enumerate() {
            let top = bottom;
            bottom += height.value();
            if top >= view.end {
                return first.min(entry)..entry;
            }
            if bottom > view.start {
                first = first.min(entry);
            }
        }
        first..self.heights.len()
    }

    fn nearest_guesses(&self) -> Vec<usize> {
        let is_guess = |entry: &usize| matches!(self.heights[*entry], Height::Guessed(_));
        let above = (0..self.drawn.start).rev().filter(is_guess);
        let below = (self.drawn.end..self.heights.len()).filter(is_guess);
        above.chain(below).take(MEASURED_PER_FRAME).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDEST: f32 = 720.;

    #[test]
    fn heights_are_kept_until_the_text_wraps_differently() {
        let nearby = NearbyEntries::new(Glide::new());
        let seen_at = |width: f32| {
            nearby.settle_view(size(px(width), px(600.)), WIDEST);
            nearby.state.borrow().heights.clone()
        };
        seen_at(1200.);
        nearby.state.borrow_mut().heights = vec![Height::Measured(80.)];
        assert_eq!(seen_at(900.), [Height::Measured(80.)]);
        assert_eq!(seen_at(WIDEST + BESIDE * 2.), [Height::Measured(80.)]);
        assert_eq!(seen_at(WIDEST), [Height::Guessed(80.)]);
    }
}
