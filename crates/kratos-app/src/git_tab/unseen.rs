use std::{
    collections::{HashMap, HashSet, hash_map::DefaultHasher},
    hash::{Hash as _, Hasher as _},
};

use gpui::Context;

use super::{ChatFile, GitTab};
use crate::threads::ThreadId;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Sight {
    #[default]
    Away,
    InFront,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Afterwards {
    Stays,
    HasNothingLeft,
}

type Marks = HashMap<String, u64>;

#[derive(Default)]
pub(super) struct Unseen {
    known: HashMap<ThreadId, Marks>,
    paths: HashSet<String>,
}

fn mark_of(file: &ChatFile) -> u64 {
    let mut mark = DefaultHasher::new();
    (file.added, file.removed, &file.diff).hash(&mut mark);
    mark.finish()
}

fn marks_of(files: &[ChatFile]) -> Marks {
    files
        .iter()
        .map(|file| (file.diff.path.to_string(), mark_of(file)))
        .collect()
}

impl Unseen {
    fn compare(&mut self, chat: ThreadId, files: &[ChatFile]) {
        let now = marks_of(files);
        let known = self.known.entry(chat).or_insert_with(|| now.clone());
        self.paths = now
            .into_iter()
            .filter(|(path, mark)| known.get(path) != Some(mark))
            .map(|(path, _)| path)
            .collect();
    }

    fn see(&mut self, chat: ThreadId, files: &[ChatFile]) {
        self.known.entry(chat).or_default().extend(marks_of(files));
        for file in files {
            self.paths.remove(file.diff.path.as_ref());
        }
    }
}

impl GitTab {
    pub(crate) fn has_unseen_edits(&self) -> bool {
        !self.unseen.paths.is_empty()
    }

    pub(super) fn is_unseen(&self, path: &str) -> bool {
        self.unseen.paths.contains(path)
    }

    pub(super) fn compare_with_seen(&mut self) {
        match (self.chat.chat(), self.chat.files()) {
            (Some(chat), Some(files)) => self.unseen.compare(chat, files),
            _ => self.unseen.paths.clear(),
        }
        self.see_open_file();
    }

    pub(super) fn see_open_file(&mut self) {
        if self.sight == Sight::InFront
            && let Some(path) = self.open_path().map(str::to_owned)
        {
            self.see(&path);
        }
    }

    fn see(&mut self, path: &str) {
        if !self.is_unseen(path) {
            return;
        }
        if let (Some(chat), Some(file)) = (self.chat.chat(), self.chat.file(path)) {
            self.unseen.see(chat, std::slice::from_ref(file));
            self.edition += 1;
        }
    }

    fn see_everything(&mut self) {
        if let (Some(chat), Some(files), true) =
            (self.chat.chat(), self.chat.files(), self.has_unseen_edits())
        {
            self.unseen.see(chat, files);
            self.edition += 1;
        }
    }

    pub(crate) fn saw_elsewhere(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.is_unseen(path) {
            self.see(path);
            cx.notify();
        }
    }

    pub(super) fn leave_chat(&mut self) {
        if self.sight == Sight::InFront {
            self.see_everything();
        }
    }

    pub(crate) fn come_into(&mut self, sight: Sight, cx: &mut Context<Self>) -> Afterwards {
        if self.sight == sight {
            return Afterwards::Stays;
        }
        self.sight = sight;
        cx.notify();
        if sight == Sight::InFront {
            self.see_open_file();
            return Afterwards::Stays;
        }
        self.see_everything();
        self.close_file_list();
        let afterwards = if self.receipt().is_some() {
            Afterwards::HasNothingLeft
        } else {
            Afterwards::Stays
        };
        self.project.unfinished.commit.put_receipt_away();
        afterwards
    }
}
