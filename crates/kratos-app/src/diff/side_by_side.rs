use std::{collections::VecDeque, ops::Range};

use super::{Hunk, Line, emphasis};

pub(super) struct Cell<'a> {
    pub(super) number: u32,
    pub(super) line: &'a Line,
    pub(super) mark: Option<Range<usize>>,
}

pub(super) enum Pair<'a> {
    Old(Cell<'a>),
    New(Cell<'a>),
    Both { old: Cell<'a>, new: Cell<'a> },
}

impl<'a> Pair<'a> {
    pub(super) fn old_cell(&self) -> Option<&Cell<'a>> {
        match self {
            Self::Old(old) | Self::Both { old, .. } => Some(old),
            Self::New(_) => None,
        }
    }

    pub(super) fn new_cell(&self) -> Option<&Cell<'a>> {
        match self {
            Self::New(new) | Self::Both { new, .. } => Some(new),
            Self::Old(_) => None,
        }
    }
}

pub(super) fn pairs(hunk: &Hunk) -> Vec<Pair<'_>> {
    let (mut old_number, mut new_number) = (hunk.old_start, hunk.new_start);
    let mut pairs = Vec::new();
    let mut removed = VecDeque::new();
    let mut added = VecDeque::new();
    for (line, mark) in hunk.lines.iter().zip(emphasis(&hunk.lines)) {
        match line {
            Line::Same(_) => {
                pairs.extend(beside(&mut removed, &mut added));
                pairs.push(Pair::Both {
                    old: cell(&mut old_number, line, None),
                    new: cell(&mut new_number, line, None),
                });
            }
            Line::Removed(_) => {
                if !added.is_empty() {
                    pairs.extend(beside(&mut removed, &mut added));
                }
                removed.push_back(cell(&mut old_number, line, mark));
            }
            Line::Added(_) => added.push_back(cell(&mut new_number, line, mark)),
        }
    }
    pairs.extend(beside(&mut removed, &mut added));
    pairs
}

fn beside<'a>(removed: &mut VecDeque<Cell<'a>>, added: &mut VecDeque<Cell<'a>>) -> Vec<Pair<'a>> {
    let rows = removed.len().max(added.len());
    (0..rows)
        .filter_map(|_| match (removed.pop_front(), added.pop_front()) {
            (Some(old), Some(new)) => Some(Pair::Both { old, new }),
            (Some(old), None) => Some(Pair::Old(old)),
            (None, Some(new)) => Some(Pair::New(new)),
            (None, None) => None,
        })
        .collect()
}

fn cell<'a>(number: &mut u32, line: &'a Line, mark: Option<Range<usize>>) -> Cell<'a> {
    let cell = Cell {
        number: *number,
        line,
        mark,
    };
    *number += 1;
    cell
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::SAMPLE;

    #[test]
    fn split_and_unified_views_show_the_same_changes() {
        for hunk in SAMPLE.hunks.iter() {
            let pairs = pairs(hunk);
            let side = |pick: fn(&Pair) -> Option<Line>| pairs.iter().filter_map(pick);
            let old: Vec<Line> =
                side(|pair| pair.old_cell().map(|cell| cell.line.clone())).collect();
            let new: Vec<Line> =
                side(|pair| pair.new_cell().map(|cell| cell.line.clone())).collect();
            let unified = |hide: fn(&Line) -> bool| -> Vec<Line> {
                hunk.lines
                    .iter()
                    .filter(|line| !hide(line))
                    .cloned()
                    .collect()
            };
            assert_eq!(old, unified(|line| matches!(line, Line::Added(_))));
            assert_eq!(new, unified(|line| matches!(line, Line::Removed(_))));
            let numbers: Vec<u32> = pairs
                .iter()
                .filter_map(|pair| pair.new_cell().map(|cell| cell.number))
                .collect();
            let expected: Vec<u32> = (hunk.new_start..hunk.new_start + new.len() as u32).collect();
            assert_eq!(numbers, expected);
        }
    }

    #[test]
    fn a_changed_line_sits_beside_the_line_it_replaced() {
        let hunk = Hunk {
            old_start: 1,
            new_start: 1,
            lines: vec![
                Line::Removed("a".into()),
                Line::Removed("b".into()),
                Line::Added("A".into()),
                Line::Same("c".into()),
                Line::Added("d".into()),
                Line::Removed("e".into()),
                Line::Added("E".into()),
            ]
            .into(),
        };
        let shown: Vec<(Option<u32>, Option<u32>)> = pairs(&hunk)
            .iter()
            .map(|pair| {
                (
                    pair.old_cell().map(|cell| cell.number),
                    pair.new_cell().map(|cell| cell.number),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                (Some(1), Some(1)),
                (Some(2), None),
                (Some(3), Some(2)),
                (None, Some(3)),
                (Some(4), Some(4)),
            ]
        );
    }
}
