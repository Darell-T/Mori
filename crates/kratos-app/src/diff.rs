use std::{borrow::Cow, ops::Range};

use kratos_protocol::{FileChange, FileChangeKind};

mod more_lines;
mod side_by_side;
mod view;

pub(crate) use more_lines::{Gap, MoreLines};
pub(crate) use view::{
    Inline, PickLine, Review, Shape, counts, line_counts, line_number, read_only, side_by_side,
    unified,
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Diff {
    pub(crate) path: Cow<'static, str>,
    pub(crate) hunks: Cow<'static, [Hunk]>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Hunk {
    pub(crate) old_start: u32,
    pub(crate) new_start: u32,
    pub(crate) lines: Cow<'static, [Line]>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Line {
    Same(Cow<'static, str>),
    Removed(Cow<'static, str>),
    Added(Cow<'static, str>),
}

impl Diff {
    pub(crate) fn counts(&self) -> (usize, usize) {
        let lines = || self.hunks.iter().flat_map(|hunk| hunk.lines.iter());
        (
            lines()
                .filter(|line| matches!(line, Line::Added(_)))
                .count(),
            lines()
                .filter(|line| matches!(line, Line::Removed(_)))
                .count(),
        )
    }

    pub(crate) fn first_change(&self) -> u32 {
        let Some(hunk) = self.hunks.first() else {
            return 1;
        };
        let before = hunk
            .lines
            .iter()
            .take_while(|line| matches!(line, Line::Same(_)))
            .count();
        hunk.new_start + before as u32
    }
}

impl Hunk {
    fn old_length(&self) -> u32 {
        self.lines
            .iter()
            .filter(|line| !matches!(line, Line::Added(_)))
            .count() as u32
    }

    fn new_length(&self) -> u32 {
        self.lines
            .iter()
            .filter(|line| !matches!(line, Line::Removed(_)))
            .count() as u32
    }

    pub(crate) fn patch(&self, path: &str) -> String {
        let mut patch = format!(
            "--- a/{path}\n+++ b/{path}\n@@ -{},{} +{},{} @@\n",
            self.old_start,
            self.old_length(),
            self.new_start,
            self.new_length()
        );
        for line in self.lines.iter() {
            let (sign, text) = match line {
                Line::Same(text) => (' ', text),
                Line::Removed(text) => ('-', text),
                Line::Added(text) => ('+', text),
            };
            patch.push(sign);
            patch.push_str(text);
            patch.push('\n');
        }
        patch
    }
}

impl Diff {
    pub(crate) fn named(path: &str, patch: &str) -> Self {
        let plain: String = patch
            .lines()
            .map(|line| match line.strip_prefix("diff --git ") {
                Some(_) => "diff --git a/file b/file\n".to_owned(),
                None => format!("{line}\n"),
            })
            .collect();
        Self {
            path: Cow::Owned(path.to_owned()),
            hunks: parse(&plain)
                .into_iter()
                .flat_map(|diff| diff.hunks.into_owned())
                .collect(),
        }
    }

    pub(crate) fn added_file(path: &str, text: &str) -> Self {
        let lines: Vec<Line> = text
            .lines()
            .map(|line| Line::Added(Cow::Owned(line.to_owned())))
            .collect();
        let hunks = if lines.is_empty() {
            Vec::new()
        } else {
            vec![Hunk {
                old_start: 0,
                new_start: 1,
                lines: Cow::Owned(lines),
            }]
        };
        Self {
            path: Cow::Owned(path.to_owned()),
            hunks: Cow::Owned(hunks),
        }
    }
}

impl Diff {
    pub(crate) fn of(change: &FileChange) -> Self {
        let text = &change.diff.text;
        match change.kind {
            FileChangeKind::Add => Self::added_file(&change.path, text),
            FileChangeKind::Delete => Self {
                path: Cow::Owned(change.path.clone()),
                hunks: Cow::Owned(vec![Hunk {
                    old_start: 1,
                    new_start: 1,
                    lines: text
                        .lines()
                        .map(|line| Line::Removed(Cow::Owned(line.to_owned())))
                        .collect(),
                }]),
            },
            FileChangeKind::Update { .. } => parse(&format!(
                "diff --git a/{path} b/{path}\n{text}",
                path = change.path
            ))
            .pop()
            .unwrap_or_else(|| Self::added_file(&change.path, "")),
        }
    }
}

fn changed(old: &str, new: &str) -> (Range<usize>, Range<usize>) {
    let start: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let end: usize = old[start..]
        .chars()
        .rev()
        .zip(new[start..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    (start..old.len() - end, start..new.len() - end)
}

fn emphasis(lines: &[Line]) -> Vec<Option<Range<usize>>> {
    let mut marks = vec![None; lines.len()];
    let mut index = 0;
    while index < lines.len() {
        let removed: Vec<&str> = lines[index..]
            .iter()
            .map_while(|line| match line {
                Line::Removed(text) => Some(text.as_ref()),
                _ => None,
            })
            .collect();
        let added: Vec<&str> = lines[index + removed.len()..]
            .iter()
            .map_while(|line| match line {
                Line::Added(text) => Some(text.as_ref()),
                _ => None,
            })
            .collect();
        for (pair, (old, new)) in removed.iter().zip(&added).enumerate() {
            let (old_part, new_part) = changed(old, new);
            marks[index + pair] = Some(old_part);
            marks[index + removed.len() + pair] = Some(new_part);
        }
        index += (removed.len() + added.len()).max(1);
    }
    marks
}

pub(crate) fn parse(text: &str) -> Vec<Diff> {
    let mut reading = Reading::default();
    for line in text.lines() {
        if let Some(names) = line.strip_prefix("diff --git ") {
            reading.file(names);
        } else if line.starts_with("@@ ") {
            reading.hunk(line);
        } else {
            reading.line(line);
        }
    }
    reading.finish()
}

#[derive(Default)]
struct Reading {
    done: Vec<Diff>,
    file: Option<FileReading>,
}

struct FileReading {
    path: String,
    hunks: Vec<Hunk>,
    hunk: Option<(u32, u32, Vec<Line>)>,
}

impl Reading {
    fn file(&mut self, names: &str) {
        self.end_file();
        self.file = names.rsplit_once(" b/").map(|(_, new)| FileReading {
            path: new.to_owned(),
            hunks: Vec::new(),
            hunk: None,
        });
    }

    fn hunk(&mut self, header: &str) {
        self.end_hunk();
        if let Some(file) = &mut self.file {
            file.hunk = starts(header).map(|(old, new)| (old, new, Vec::new()));
        }
    }

    fn line(&mut self, line: &str) {
        let Some(lines) = self
            .file
            .as_mut()
            .and_then(|file| file.hunk.as_mut())
            .map(|(_, _, lines)| lines)
        else {
            return;
        };
        let text = |rest: &str| Cow::Owned(rest.to_owned());
        match line.split_at_checked(1) {
            Some(("+", rest)) => lines.push(Line::Added(text(rest))),
            Some(("-", rest)) => lines.push(Line::Removed(text(rest))),
            Some((" ", rest)) => lines.push(Line::Same(text(rest))),
            Some(("\\", _)) => {}
            _ => lines.push(Line::Same(text(""))),
        }
    }

    fn end_hunk(&mut self) {
        let Some(file) = &mut self.file else {
            return;
        };
        if let Some((old_start, new_start, lines)) = file.hunk.take() {
            file.hunks.push(Hunk {
                old_start,
                new_start,
                lines: Cow::Owned(lines),
            });
        }
    }

    fn end_file(&mut self) {
        self.end_hunk();
        if let Some(file) = self.file.take() {
            self.done.push(Diff {
                path: Cow::Owned(file.path),
                hunks: Cow::Owned(file.hunks),
            });
        }
    }

    fn finish(mut self) -> Vec<Diff> {
        self.end_file();
        self.done
    }
}

fn starts(header: &str) -> Option<(u32, u32)> {
    let mut specs = header.split(' ').skip(1);
    let first = |spec: &str| spec.split(',').next()?.parse().ok();
    let old = first(specs.next()?.strip_prefix('-')?)?;
    let new = first(specs.next()?.strip_prefix('+')?)?;
    Some((old, new))
}

#[cfg(test)]
const fn same(text: &'static str) -> Line {
    Line::Same(Cow::Borrowed(text))
}

#[cfg(test)]
const fn removed(text: &'static str) -> Line {
    Line::Removed(Cow::Borrowed(text))
}

#[cfg(test)]
const fn added(text: &'static str) -> Line {
    Line::Added(Cow::Borrowed(text))
}

#[cfg(test)]
pub(crate) const SAMPLE: Diff = Diff {
    path: Cow::Borrowed("crates/kratos-app/src/sidebar.rs"),
    hunks: Cow::Borrowed(&[
        Hunk {
            old_start: 41,
            new_start: 41,
            lines: Cow::Borrowed(&[
                same("fn card() -> Div {"),
                same("    div()"),
                removed("        .w(px(WIDTH))"),
                added("        .w(px(WIDTH)).min_w_0()"),
                same("        .flex()"),
                same("        .flex_col()"),
            ]),
        },
        Hunk {
            old_start: 88,
            new_start: 88,
            lines: Cow::Borrowed(&[
                same("fn thread_row(title: &'static str, age: &'static str) -> impl IntoElement {"),
                added(
                    "    // A long title ends in an ellipsis instead of pushing the age off the row.",
                ),
                same("    div()"),
                same("        .flex()"),
                removed("        .child(title)"),
                added("        .child(div().flex_1().min_w_0().truncate().child(title))"),
                same("        .child(age)"),
            ]),
        },
    ]),
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_patch_keeps_the_name_it_is_given_when_git_writes_the_path_in_quotes() {
        let patch = "diff --git \"a/caf\\303\\251.txt\" \"b/caf\\303\\251.txt\"\n\
                     @@ -1 +1 @@\n-old\n+new\n";
        let diff = Diff::named("café.txt", patch);
        assert_eq!(diff.path, "café.txt");
        assert_eq!(diff.counts(), (1, 1));
        assert!(Diff::named("empty.txt", "").hunks.is_empty());
    }

    #[test]
    fn the_changed_part_is_what_the_lines_do_not_share() {
        let (old, new) = changed(".w(px(WIDTH))", ".w(px(WIDTH)).min_w_0()");
        assert_eq!(old, 13..13, "nothing was taken out");
        assert_eq!(&".w(px(WIDTH)).min_w_0()"[new], ".min_w_0()");
        let (old, new) = changed(".child(title)", ".child(div().child(title))");
        assert_eq!(&".child(title)"[old], "title");
        assert_eq!(&".child(div().child(title))"[new], "div().child(title)");
    }

    #[test]
    fn a_removed_line_followed_by_an_added_one_pairs_up() {
        let lines = [
            same("a"),
            removed("let x = 1;"),
            added("let x = 2;"),
            added("let y = 3;"),
        ];
        assert_eq!(
            emphasis(&lines),
            [None, Some(8..9), Some(8..9), None],
            "only the paired lines are picked out, and only where they differ"
        );
    }

    #[test]
    fn the_counts_add_up_and_the_first_change_is_found() {
        assert_eq!(SAMPLE.counts(), (3, 2));
        assert_eq!(SAMPLE.first_change(), 43);
    }

    #[test]
    fn an_agents_change_reads_as_a_diff_whether_it_adds_edits_or_deletes() {
        let counts = |kind, text: &str| {
            let diff = Diff::of(&FileChange {
                path: "src/a.rs".into(),
                kind,
                diff: kratos_protocol::CappedText::new(text, 1000),
            });
            assert_eq!(diff.path, "src/a.rs");
            diff.counts()
        };
        assert_eq!(counts(FileChangeKind::Add, "one\ntwo\n"), (2, 0));
        assert_eq!(counts(FileChangeKind::Delete, "one\ntwo\n"), (0, 2));
        assert_eq!(
            counts(
                FileChangeKind::Update { move_path: None },
                "@@ -1,2 +1,1 @@\n-one\n-two\n+three\n"
            ),
            (1, 2)
        );
    }

    #[test]
    fn a_diff_of_many_files_reads_into_one_diff_each() {
        let text = "\
diff --git a/src/a.rs b/src/a.rs
index 1111111..2222222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -3,4 +3,4 @@ fn main() {
 keep
---old dashes
+++new pluses

\\ No newline at end of file
@@ -20 +20,2 @@
-x
+y
+z
diff --git a/old.rs b/new.rs
similarity index 90%
rename from old.rs
rename to new.rs
diff --git a/logo.png b/logo.png
Binary files a/logo.png and b/logo.png differ
";
        let diffs = parse(text);
        let paths: Vec<&str> = diffs.iter().map(|diff| diff.path.as_ref()).collect();
        assert_eq!(paths, ["src/a.rs", "new.rs", "logo.png"]);
        let first = &diffs[0];
        assert_eq!(first.hunks.len(), 2);
        assert_eq!((first.hunks[0].old_start, first.hunks[0].new_start), (3, 3));
        assert_eq!(
            first.hunks[0].lines.as_ref(),
            [
                same("keep"),
                removed("--old dashes"),
                added("++new pluses"),
                same(""),
            ],
            "a line inside a hunk is content even when it looks like a header"
        );
        assert_eq!(
            (first.hunks[1].old_start, first.hunks[1].new_start),
            (20, 20)
        );
        assert_eq!(first.counts(), (3, 2));
        assert!(diffs[1].hunks.is_empty() && diffs[2].hunks.is_empty());
    }
}
