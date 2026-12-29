use std::{cell::Cell, ops::Range};

use gpui::{Hsla, TextRun};

use super::Mark;
use crate::reveal::Fading;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Place {
    pub(super) text: usize,
    pub(super) at: usize,
    pub(super) source: usize,
}

pub(super) type Fade = (Range<usize>, f32);

pub(super) struct Fades<'a> {
    fading: &'a Fading,
    places: &'a [Place],
    next_text: Cell<usize>,
}

impl<'a> Fades<'a> {
    pub(super) fn new(fading: &'a Fading, places: &'a [Place]) -> Self {
        Self {
            fading,
            places,
            next_text: Cell::new(0),
        }
    }

    pub(super) fn of_next_text(&self, text: &str, marks: &[(Range<usize>, Mark)]) -> Vec<Fade> {
        let number = self.next_text.get();
        self.next_text.set(number + 1);
        let icons = icon_spaces(marks);
        let clipped = |at: usize| text.floor_char_boundary(moved_by_icons(at, &icons));
        self.of(number)
            .map(|(range, shown)| (clipped(range.start)..clipped(range.end), shown))
            .filter(|(range, _)| !range.is_empty())
            .collect()
    }

    pub(super) fn next_start(&self) -> f32 {
        self.of(self.next_text.get())
            .find(|(range, _)| range.contains(&0))
            .map_or(1., |(_, shown)| shown)
    }

    pub(super) fn of_next_picture(&self) -> f32 {
        let shown = self.next_start();
        self.next_text.set(self.next_text.get() + 1);
        shown
    }

    fn of(&self, number: usize) -> impl Iterator<Item = Fade> {
        let first = self.places.partition_point(|place| place.text < number);
        let end = self.places.partition_point(|place| place.text <= number);
        let places = &self.places[first..end];
        self.fading
            .words()
            .filter(|_| !places.is_empty())
            .map(|(source, shown)| (at(places, source.start)..at(places, source.end), shown))
    }
}

fn at(places: &[Place], source: usize) -> usize {
    let next = places.partition_point(|place| place.source <= source);
    let Some(place) = next.checked_sub(1).map(|last| places[last]) else {
        return 0;
    };
    let reached = place.at + (source - place.source);
    places
        .get(next)
        .map_or(reached, |next| reached.min(next.at))
}

fn icon_spaces(marks: &[(Range<usize>, Mark)]) -> Vec<Range<usize>> {
    let mut spaces: Vec<_> = marks
        .iter()
        .filter(|(_, mark)| *mark == Mark::FileIconSpace)
        .map(|(range, _)| range.clone())
        .collect();
    spaces.sort_unstable_by_key(|range| range.start);
    spaces
}

fn moved_by_icons(at: usize, spaces: &[Range<usize>]) -> usize {
    spaces.iter().fold(at, |at, space| {
        if space.start < at {
            at + space.len()
        } else {
            at
        }
    })
}

pub(super) fn shown_at(fades: &[Fade], at: usize) -> f32 {
    fades
        .iter()
        .find(|(range, _)| range.contains(&at))
        .map_or(1., |(_, shown)| *shown)
}

pub(super) fn faded(runs: Vec<TextRun>, fades: &[Fade]) -> Vec<TextRun> {
    if fades.is_empty() {
        return runs;
    }
    let mut start = 0;
    let mut pieces = Vec::with_capacity(runs.len() + fades.len() + 1);
    for run in runs {
        let whole = start..start + run.len;
        start = whole.end;
        let inside = fades
            .iter()
            .flat_map(|(range, _)| [range.start, range.end])
            .filter(|cut| whole.contains(cut));
        let mut cuts: Vec<usize> = inside.chain([whole.start, whole.end]).collect();
        cuts.sort_unstable();
        cuts.dedup();
        pieces.extend(cuts.windows(2).map(|cut| TextRun {
            len: cut[1] - cut[0],
            ..dimmed(run.clone(), shown_at(fades, cut[0]))
        }));
    }
    pieces
}

fn dimmed(mut run: TextRun, shown: f32) -> TextRun {
    let dim = |color: &mut Hsla| color.a *= shown;
    dim(&mut run.color);
    run.background_color.as_mut().map(dim);
    if let Some(underline) = &mut run.underline {
        underline.color.as_mut().map(dim);
    }
    if let Some(strike) = &mut run.strikethrough {
        strike.color.as_mut().map(dim);
    }
    run
}

pub(super) fn lines_of<'a>(
    text: &'a str,
    fades: &'a [Fade],
) -> impl Iterator<Item = Vec<Fade>> + 'a {
    let mut start = 0;
    text.split('\n').map(move |line| {
        let whole = start..start + line.trim_end_matches('\r').len();
        start += line.len() + 1;
        fades
            .iter()
            .map(|(range, shown)| {
                let from = range.start.max(whole.start) - whole.start;
                let to = range.end.min(whole.end).saturating_sub(whole.start);
                (from..to, *shown)
            })
            .filter(|(range, _)| !range.is_empty())
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use gpui::{black, font};

    use super::*;

    fn run(len: usize) -> TextRun {
        TextRun {
            len,
            font: font("Geist"),
            color: black(),
            background_color: Some(black()),
            underline: None,
            strikethrough: None,
        }
    }

    #[test]
    fn fading_cuts_the_runs_and_keeps_every_letter() {
        let fades = [(4..8, 0.5), (8..11, 0.)];
        let pieces = faded(vec![run(6), run(5)], &fades);
        let looks: Vec<_> = pieces.iter().map(|run| (run.len, run.color.a)).collect();
        assert_eq!(looks, [(4, 1.), (2, 0.5), (2, 0.5), (3, 0.)]);
        assert_eq!(pieces[1].background_color.map(|color| color.a), Some(0.5));
        assert_eq!(faded(vec![run(6)], &[]), [run(6)]);
    }

    #[test]
    fn words_after_a_file_icon_fade_where_they_are_drawn() {
        let marks = [(4..8, Mark::FileIconSpace)];
        let spaces = icon_spaces(&marks);
        let moved = [0, 4, 5, 12].map(|at| moved_by_icons(at, &spaces));
        assert_eq!(moved, [0, 4, 9, 16]);
    }

    #[test]
    fn each_line_of_code_gets_its_own_part() {
        let fades = [(2..5, 0.5), (5..9, 0.1)];
        let lines: Vec<_> = lines_of("one\r\n\ntwo", &fades).collect();
        assert_eq!(lines, [vec![(2..3, 0.5)], vec![], vec![(0..3, 0.1)]]);
    }
}
