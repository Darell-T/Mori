use std::{fs, path::Path};

use gpui::{Context, SharedString};

use super::Shell;
use crate::{
    attached,
    diff::{Diff, Gap, MoreLines, Shape},
    git_tab::GitEvent,
    motion::Glide,
    open_in::OpenIn,
    side_panel::PanelTab,
};

const LARGEST_FILE: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Undo {
    Offered,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OpenDiff {
    pub(super) diff: Diff,
    pub(super) undo: Undo,
    file: Vec<String>,
    more: MoreLines,
    picked: Option<(u32, u32)>,
}

impl OpenDiff {
    fn new(diff: Diff, undoable: bool, folder: &Path) -> Self {
        let undo = if undoable {
            Undo::Offered
        } else {
            Undo::Unavailable
        };
        let file = lines_of(&folder.join(diff.path.as_ref()));
        Self {
            diff,
            undo,
            file,
            more: MoreLines::default(),
            picked: None,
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

    pub(super) fn pick(&mut self, line: u32, extend: bool) {
        self.picked = match (self.picked, extend) {
            (Some((from, _)), true) => Some((from, line)),
            (Some((from, to)), false) if from == line && to == line => None,
            _ => Some((line, line)),
        };
    }

    pub(super) fn picked(&self) -> Option<(u32, u32)> {
        self.picked.map(|(from, to)| (from.min(to), from.max(to)))
    }

    pub(super) fn take_picked(&mut self) -> Option<SharedString> {
        let (first, last) = self.picked()?;
        self.picked = None;
        Some(attached::lines(&self.diff.path, first, last))
    }
}

pub(super) struct ChangesView {
    pub(super) open: Option<OpenDiff>,
    pub(super) shape: Shape,
    pub(super) open_in: gpui::Entity<OpenIn>,
    pub(super) scroll: Glide,
}

impl ChangesView {
    pub(super) fn new(open_in: gpui::Entity<OpenIn>) -> Self {
        Self {
            open: None,
            shape: Shape::default(),
            open_in,
            scroll: Glide::new(),
        }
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

impl Shell {
    pub(super) fn show_change(&mut self, event: &GitEvent, cx: &mut Context<Self>) {
        let showing_path = |shell: &Self, path: &str| {
            shell
                .panes
                .changes
                .open
                .as_ref()
                .is_some_and(|open| open.diff.path == path)
        };
        match event {
            GitEvent::Open { diff, undoable } => {
                let target = self.panes.folder.join(diff.path.as_ref());
                let line = diff.first_change();
                self.panes
                    .changes
                    .open_in
                    .update(cx, |open_in, _| open_in.aim(target, line));
                self.panes.changes.open =
                    Some(OpenDiff::new(diff.clone(), *undoable, &self.panes.folder));
                self.panes.changes.scroll.jump_to(0.);
            }
            GitEvent::Changed { diff, undoable } if showing_path(self, &diff.path) => {
                self.panes.changes.open =
                    Some(OpenDiff::new(diff.clone(), *undoable, &self.panes.folder));
            }
            GitEvent::Gone(path) if showing_path(self, path) => self.panes.changes.open = None,
            GitEvent::Changed { .. } | GitEvent::Gone(_) => {}
        }
        cx.notify();
    }

    pub(super) fn show_changes(&mut self) {
        self.show_tab(PanelTab::Changes);
    }

    pub(super) fn watch_git(&mut self, cx: &mut Context<Self>) {
        let active = self.panes.dock.is_panel_open() && self.panes.panel.shows(PanelTab::Changes);
        self.panes.git.update(cx, |git, cx| git.watch(active, cx));
    }
}
