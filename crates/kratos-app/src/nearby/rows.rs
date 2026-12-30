use std::{collections::HashMap, ops::Range};

use super::{ABOVE_EACH, tracked::Spot};
use crate::selection::TextId;

pub(super) type Seen = HashMap<Spot, f32>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowId {
    Fold,
    Step(usize),
    Part(usize),
    Block(usize, usize),
    Now,
    Todo(usize),
    Thinking,
    Thought,
    Stopped,
    Checks,
    Actions,
}

impl RowId {
    fn holds(self, text: TextId) -> bool {
        match self {
            Self::Part(part) => part == text.part,
            Self::Block(part, first) => part == text.part && first <= text.block,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Row {
    pub(crate) id: RowId,
    pub(crate) height: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RowStretch {
    pub(crate) above: f32,
    pub(crate) rows: Range<usize>,
    pub(crate) below: f32,
}

impl RowStretch {
    pub(crate) fn whole() -> Self {
        Self {
            above: 0.,
            rows: 0..usize::MAX,
            below: 0.,
        }
    }
}

pub(super) struct Rows {
    lead: f32,
    each: Vec<Row>,
    drawn: Range<usize>,
}

fn total(rows: &[Row]) -> f32 {
    rows.iter().map(|row| row.height).sum()
}

pub(super) fn reaching(heights: impl Iterator<Item = f32>, view: Range<f32>) -> Range<usize> {
    let mut bottom = 0.;
    let mut first = None;
    let mut count = 0;
    for height in heights {
        let top = bottom;
        bottom += height;
        if top >= view.end {
            break;
        }
        if bottom > view.start {
            first = first.or(Some(count));
        }
        count += 1;
    }
    first.unwrap_or(count)..count
}

impl Rows {
    pub(super) fn planned(mut each: Vec<Row>, before: Option<Self>) -> Self {
        let Some(before) = before else {
            return Self {
                lead: ABOVE_EACH,
                each,
                drawn: 0..0,
            };
        };
        let mut left = before.each.as_slice();
        for row in &mut each {
            if let Some(at) = left.iter().position(|known| known.id == row.id) {
                row.height = left[at].height;
                left = &left[at + 1..];
            }
        }
        Self {
            lead: before.lead,
            each,
            drawn: 0..0,
        }
    }

    pub(super) fn height(&self) -> f32 {
        self.lead + total(&self.each)
    }

    pub(super) fn pick(&mut self, reach: Range<f32>) {
        let reach = reach.start - self.lead..reach.end - self.lead;
        self.drawn = reaching(self.each.iter().map(|row| row.height), reach);
    }

    pub(super) fn stretch(&self) -> RowStretch {
        RowStretch {
            above: total(&self.each[..self.drawn.start]),
            rows: self.drawn.clone(),
            below: total(&self.each[self.drawn.end..]),
        }
    }

    pub(super) fn skips(&self, view: Range<f32>) -> bool {
        let stretch = self.stretch();
        let bottom = self.height();
        let skipped_above = self.lead..self.lead + stretch.above;
        let skipped_below = bottom - stretch.below..bottom;
        [skipped_above, skipped_below]
            .iter()
            .any(|skipped| skipped.start.max(view.start) < skipped.end.min(view.end))
    }

    pub(super) fn top_of(&self, text: TextId) -> f32 {
        let row = self.each.iter().rposition(|row| row.id.holds(text));
        row.map_or(0., |row| self.lead + total(&self.each[..row]))
    }

    pub(super) fn learn(&mut self, entry: usize, seen: &Seen, height: f32, scrolled: f32) -> f32 {
        let lead = self.lead;
        let mut bottom = lead;
        let mut grown = 0.;
        for (at, row) in self.each.iter_mut().enumerate() {
            bottom += row.height;
            if let Some(&now) = seen.get(&Spot::Row(entry, at)) {
                if bottom <= scrolled {
                    grown += now - row.height;
                }
                row.height = now;
            }
        }
        self.lead = height - total(&self.each);
        if lead <= scrolled {
            grown += self.lead - lead;
        }
        grown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(heights: &[f32]) -> Vec<Row> {
        let row = |(at, height): (usize, &f32)| Row {
            id: RowId::Block(0, at),
            height: *height,
        };
        heights.iter().enumerate().map(row).collect()
    }

    fn text(part: usize, block: usize) -> TextId {
        TextId {
            entry: 0,
            part,
            block,
            line: 0,
        }
    }

    #[test]
    fn a_known_row_keeps_its_height_when_rows_come_and_go_before_it() {
        let before = Rows::planned(rows(&[30., 40., 50.]), None);
        let mut next = rows(&[1., 1., 1.]);
        next.remove(1);
        let fold = Row {
            id: RowId::Fold,
            height: 28.,
        };
        next.insert(0, fold);
        let now = Rows::planned(next, Some(before));
        let heights: Vec<f32> = now.each.iter().map(|row| row.height).collect();
        assert_eq!(heights, [28., 30., 50.]);
    }

    #[test]
    fn only_rows_near_the_view_are_drawn_and_the_rest_keep_their_room() {
        let mut turn = Rows::planned(rows(&[100.; 10]), None);
        turn.pick(ABOVE_EACH + 250.0..ABOVE_EACH + 450.);
        let stretch = turn.stretch();
        assert_eq!(stretch.rows, 2..5);
        assert_eq!((stretch.above, stretch.below), (200., 500.));
        assert!(!turn.skips(ABOVE_EACH + 200.0..ABOVE_EACH + 500.));
        assert!(turn.skips(ABOVE_EACH + 190.0..ABOVE_EACH + 500.));
        assert!(turn.skips(ABOVE_EACH + 200.0..ABOVE_EACH + 510.));
    }

    #[test]
    fn a_block_inside_a_list_is_found_in_the_lists_own_row() {
        let mut each = rows(&[10., 20., 30.]);
        each[1].id = RowId::Block(0, 1);
        each[2].id = RowId::Block(0, 8);
        let turn = Rows::planned(each, None);
        assert_eq!(turn.top_of(text(0, 5)), ABOVE_EACH + 10.);
        assert_eq!(turn.top_of(text(0, 9)), ABOVE_EACH + 30.);
        assert_eq!(turn.top_of(text(3, 1)), 0.);
    }

    #[test]
    fn a_row_that_turns_out_taller_moves_only_what_is_below_it() {
        let mut turn = Rows::planned(rows(&[100., 100., 100.]), None);
        let seen = Seen::from([(Spot::Row(4, 0), 150.), (Spot::Row(4, 1), 90.)]);
        let height = ABOVE_EACH + 340.;
        assert_eq!(turn.learn(4, &seen, height, 160.), 50.);
        assert_eq!(turn.height(), height);
    }
}
