use std::path::{Path, PathBuf};

use gpui::SharedString;

use crate::attached;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Comment {
    pub(super) path: String,
    pub(super) lines: (u32, u32),
    pub(super) text: SharedString,
}

#[derive(Default)]
pub(super) struct Comments(Vec<(PathBuf, Comment)>);

impl Comments {
    pub(super) fn add(&mut self, folder: &Path, comment: Comment) {
        self.0.push((folder.to_path_buf(), comment));
    }

    pub(super) fn in_folder(&self, folder: &Path) -> impl Iterator<Item = &Comment> {
        self.0
            .iter()
            .filter(move |(place, _)| place == folder)
            .map(|(_, comment)| comment)
    }

    pub(super) fn remove(&mut self, folder: &Path, comment: &Comment) {
        let found = self
            .0
            .iter()
            .position(|(place, each)| place == folder && each == comment);
        if let Some(index) = found {
            self.0.remove(index);
        }
    }

    pub(super) fn take_message(&mut self, folder: &Path) -> Option<String> {
        let (taken, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.0)
            .into_iter()
            .partition(|(place, _)| place == folder);
        self.0 = kept;
        if taken.is_empty() {
            return None;
        }
        let comments: Vec<String> = taken
            .iter()
            .map(|(_, comment)| {
                let (first, last) = comment.lines;
                format!(
                    "`{}`\n{}",
                    attached::lines(&comment.path, first, last),
                    comment.text
                )
            })
            .collect();
        Some(format!(
            "My comments on the changes:\n\n{}",
            comments.join("\n\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(path: &str, lines: (u32, u32), text: &'static str) -> Comment {
        Comment {
            path: path.to_owned(),
            lines,
            text: text.into(),
        }
    }

    #[test]
    fn sending_puts_every_comment_with_its_file_and_line_in_one_message() {
        let (here, there) = (Path::new("/here"), Path::new("/there"));
        let mut comments = Comments::default();
        comments.add(here, comment("src/a.rs", (12, 12), "Use the constant."));
        comments.add(there, comment("b.rs", (1, 1), "Another thread's folder"));
        comments.add(here, comment("src/b.rs", (3, 5), "Why both?"));
        assert_eq!(
            comments.take_message(here).as_deref(),
            Some(
                "My comments on the changes:\n\n`src/a.rs:12`\nUse the constant.\n\n`src/b.rs:3-5`\nWhy both?"
            )
        );
        assert_eq!(comments.in_folder(here).count(), 0);
        assert_eq!(comments.in_folder(there).count(), 1);
        assert_eq!(comments.take_message(here), None);
    }
}
