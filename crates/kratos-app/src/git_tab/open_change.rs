use std::{fs, path::Path};

use crate::diff::{Diff, Gap, MoreLines};

const LARGEST_FILE: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Undo {
    Offered,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OpenChange {
    pub(super) diff: Diff,
    pub(super) undo: Undo,
    file: Vec<String>,
    more: MoreLines,
}

impl OpenChange {
    pub(super) fn new(diff: Diff, undo: Undo, folder: &Path) -> Self {
        let file = lines_of(&folder.join(diff.path.as_ref()));
        Self {
            diff,
            undo,
            file,
            more: MoreLines::default(),
        }
    }

    pub(super) fn refresh(&mut self, newer: Self) {
        if self.diff != newer.diff || self.undo != newer.undo {
            *self = newer;
        }
    }

    pub(super) fn shown(&self) -> Diff {
        let file: Vec<&str> = self.file.iter().map(String::as_str).collect();
        self.diff.with_more_lines(&self.more, &file)
    }

    pub(super) fn file_length(&self) -> u32 {
        self.file.len() as u32
    }

    pub(super) fn show_more(&mut self, gap: Gap) {
        self.more.show_more(gap);
    }
}

fn lines_of(path: &Path) -> Vec<String> {
    let is_small = fs::metadata(path).is_ok_and(|file| file.len() <= LARGEST_FILE);
    if !is_small {
        return Vec::new();
    }
    fs::read_to_string(path)
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}
