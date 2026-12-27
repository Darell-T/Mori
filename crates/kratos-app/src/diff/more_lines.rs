use std::{borrow::Cow, collections::BTreeMap};

use super::{Diff, Hunk, Line};

const LINES_AT_A_TIME: u32 = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Gap {
    Above(usize),
    AfterLast,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MoreLines(BTreeMap<Gap, u32>);

impl MoreLines {
    pub(crate) fn show_more(&mut self, gap: Gap) {
        *self.0.entry(gap).or_default() += LINES_AT_A_TIME;
    }

    fn wanted(&self, gap: Gap) -> u32 {
        self.0.get(&gap).copied().unwrap_or(0)
    }
}

impl Hunk {
    pub(crate) fn new_end(&self) -> u32 {
        self.new_start + self.new_length()
    }

    fn with_lines_above(&self, file: &[&str], count: u32) -> Self {
        let first = self.new_start - count;
        let above = same_lines(file, first, count);
        Self {
            old_start: self.old_start - count,
            new_start: first,
            lines: above.chain(self.lines.iter().cloned()).collect(),
        }
    }

    fn with_lines_below(&self, file: &[&str], count: u32) -> Self {
        let below = same_lines(file, self.new_end(), count);
        Self {
            old_start: self.old_start,
            new_start: self.new_start,
            lines: self.lines.iter().cloned().chain(below).collect(),
        }
    }
}

fn same_lines(file: &[&str], first: u32, count: u32) -> impl Iterator<Item = Line> {
    file.iter()
        .skip(first.saturating_sub(1) as usize)
        .take(count as usize)
        .map(|line| Line::Same(Cow::Owned((*line).to_owned())))
}

impl Diff {
    pub(crate) fn hidden_lines(&self, gap: Gap, file_length: u32) -> u32 {
        match gap {
            Gap::Above(index) => {
                let Some(hunk) = self.hunks.get(index) else {
                    return 0;
                };
                let shown_until = index
                    .checked_sub(1)
                    .and_then(|before| self.hunks.get(before))
                    .map_or(1, Hunk::new_end);
                hunk.new_start.saturating_sub(shown_until)
            }
            Gap::AfterLast => self
                .hunks
                .last()
                .map_or(0, |hunk| (file_length + 1).saturating_sub(hunk.new_end())),
        }
    }

    pub(crate) fn with_more_lines(&self, more: &MoreLines, file: &[&str]) -> Self {
        if file.is_empty() {
            return self.clone();
        }
        let length = file.len() as u32;
        let shown = |gap: Gap| more.wanted(gap).min(self.hidden_lines(gap, length));
        let mut hunks: Vec<Hunk> = self
            .hunks
            .iter()
            .enumerate()
            .map(|(index, hunk)| hunk.with_lines_above(file, shown(Gap::Above(index))))
            .collect();
        if let Some(last) = hunks.last_mut() {
            *last = last.with_lines_below(file, shown(Gap::AfterLast));
        }
        Self {
            path: self.path.clone(),
            hunks: Cow::Owned(hunks),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{added, parse, removed, same};

    fn diff() -> Diff {
        parse(
            "diff --git a/n.txt b/n.txt\n@@ -30,2 +30,2 @@\n-old\n+30\n 31\n@@ -60,1 +60,1 @@\n-old\n+60\n",
        )
        .pop()
        .expect("one file")
    }

    #[test]
    fn show_more_lines_reveals_the_unchanged_lines_around_a_change() {
        let text: Vec<String> = (1..=100).map(|number| number.to_string()).collect();
        let file: Vec<&str> = text.iter().map(String::as_str).collect();
        let diff = diff();
        assert_eq!(diff.hidden_lines(Gap::Above(0), 100), 29);
        assert_eq!(diff.hidden_lines(Gap::Above(1), 100), 28);
        assert_eq!(diff.hidden_lines(Gap::AfterLast, 100), 40);
        assert_eq!(
            diff.with_more_lines(&MoreLines::default(), &file),
            diff,
            "nothing is added until you ask"
        );

        let mut more = MoreLines::default();
        more.show_more(Gap::Above(1));
        let wider = diff.with_more_lines(&more, &file);
        assert_eq!(wider.hunks[0], diff.hunks[0], "only the asked place grows");
        assert_eq!(
            (wider.hunks[1].old_start, wider.hunks[1].new_start),
            (40, 40)
        );
        assert_eq!(wider.hunks[1].lines[0], Line::Same("40".into()));
        assert_eq!(wider.hunks[1].lines[19], Line::Same("59".into()));
        assert_eq!(wider.hunks[1].lines[20..], [removed("old"), added("60")]);

        more.show_more(Gap::Above(1));
        more.show_more(Gap::AfterLast);
        let widest = diff.with_more_lines(&more, &file);
        assert_eq!(widest.hidden_lines(Gap::Above(1), 100), 0);
        assert_eq!(widest.hunks[1].lines[0], Line::Same("32".into()));
        assert_eq!(widest.hunks[1].lines.last(), Some(&Line::Same("80".into())));
        assert_eq!(widest.hidden_lines(Gap::AfterLast, 100), 20);
        assert_eq!(diff.hunks[0].lines[2], same("31"));
    }
}
