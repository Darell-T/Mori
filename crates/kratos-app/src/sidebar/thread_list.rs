use std::path::{Path, PathBuf};

use super::{RowActivity, RowSelection, Section, ThreadRow};

const NEEDS_YOU_SHOWN: usize = 3;
const OLDER_SHOWN: usize = 1;

pub(super) struct Group<'a> {
    pub(super) section: Section,
    pub(super) shown: Vec<&'a ThreadRow>,
    pub(super) hidden: usize,
    pub(super) total: usize,
    pub(super) finished: FinishedInside,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FinishedInside {
    Nothing,
    NotOpenedYet,
}

pub(super) fn groups<'a>(
    rows: &'a [ThreadRow],
    active_project: &Path,
    expanded: &[Section],
) -> Vec<Group<'a>> {
    let (needs_you, others): (Vec<&ThreadRow>, Vec<&ThreadRow>) =
        rows.iter().partition(|row| row.needs_you());
    let (pinned, others): (Vec<&ThreadRow>, Vec<&ThreadRow>) =
        others.into_iter().partition(|row| row.pinned);
    let mut folders = Vec::new();
    if !active_project.as_os_str().is_empty()
        && !rows.iter().any(|row| row.folder == active_project)
    {
        folders.push(active_project.to_path_buf());
    }
    for row in rows {
        if !folders.contains(&row.folder) {
            folders.push(row.folder.clone());
        }
    }
    folders.retain(|folder| {
        folder == active_project || others.iter().any(|row| row.folder == *folder)
    });
    folders.sort_by_key(|folder| folder.as_os_str().is_empty());
    if folders.is_empty() {
        folders.push(PathBuf::new());
    }
    let mut groups = Vec::new();
    if !needs_you.is_empty() {
        groups.push(Group::new(Section::NeedsYou, needs_you, expanded));
    }
    if !pinned.is_empty() {
        groups.push(Group::new(Section::Pinned, pinned, expanded));
    }
    groups.extend(folders.into_iter().map(|folder| {
        let inside = others
            .iter()
            .copied()
            .filter(|row| row.folder == folder)
            .collect();
        Group::new(Section::of_folder(folder), inside, expanded)
    }));
    groups
}

impl<'a> Group<'a> {
    fn new(section: Section, rows: Vec<&'a ThreadRow>, expanded: &[Section]) -> Self {
        let total = rows.len();
        let has_news = rows
            .iter()
            .any(|row| matches!(row.activity, RowActivity::Finished));
        let shown = if expanded.contains(&section) {
            rows
        } else {
            section.first_rows(rows)
        };
        Self {
            hidden: total - shown.len(),
            section,
            shown,
            total,
            finished: if has_news {
                FinishedInside::NotOpenedYet
            } else {
                FinishedInside::Nothing
            },
        }
    }
}

impl Section {
    fn of_folder(folder: PathBuf) -> Self {
        if folder.as_os_str().is_empty() {
            Self::Threads
        } else {
            Self::Project(folder)
        }
    }

    fn first_rows<'a>(&self, rows: Vec<&'a ThreadRow>) -> Vec<&'a ThreadRow> {
        match self {
            Self::Pinned => rows,
            Self::NeedsYou => rows.into_iter().take(NEEDS_YOU_SHOWN).collect(),
            Self::Threads | Self::Project(_) => {
                let mut older = 0;
                rows.into_iter()
                    .filter(|row| {
                        older += usize::from(row.is_older());
                        !row.is_older() || older <= OLDER_SHOWN
                    })
                    .collect()
            }
        }
    }
}

impl ThreadRow {
    fn needs_you(&self) -> bool {
        matches!(self.activity, RowActivity::NeedsYou(_))
    }

    pub(super) fn is_older(&self) -> bool {
        self.selected == RowSelection::Normal && matches!(self.activity, RowActivity::Resting)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::{Need, sample_row};

    fn shape(groups: &[Group<'_>]) -> Vec<(Section, Vec<usize>, usize)> {
        groups
            .iter()
            .map(|group| {
                let ids = group.shown.iter().map(|row| row.id as usize).collect();
                (group.section.clone(), ids, group.hidden)
            })
            .collect()
    }

    fn project(name: &str) -> Section {
        Section::Project(name.into())
    }

    #[test]
    fn chats_that_need_you_leave_their_folder_and_only_three_show() {
        let mut rows: Vec<_> = (0..5)
            .map(|id| sample_row(id, "app", RowActivity::NeedsYou(Need::Approval)))
            .collect();
        rows.push(sample_row(5, "app", RowActivity::Resting));
        assert_eq!(
            shape(&groups(&rows, Path::new(""), &[])),
            [
                (Section::NeedsYou, vec![0, 1, 2], 2),
                (project("app"), vec![5], 0)
            ]
        );
        assert_eq!(
            shape(&groups(&rows, Path::new(""), &[Section::NeedsYou]))[0],
            (Section::NeedsYou, vec![0, 1, 2, 3, 4], 0)
        );
    }

    #[test]
    fn a_folder_shows_what_is_going_on_and_only_its_latest_older_chat() {
        let mut open = sample_row(4, "app", RowActivity::Resting);
        open.selected = RowSelection::Active;
        let rows = [
            sample_row(0, "app", RowActivity::Finished),
            sample_row(1, "app", RowActivity::Resting),
            sample_row(2, "app", RowActivity::Resting),
            sample_row(3, "app", RowActivity::Working(gpui::rgb(0))),
            open,
            sample_row(5, "app", RowActivity::Resting),
        ];
        let groups = groups(&rows, Path::new(""), &[]);
        assert_eq!(shape(&groups), [(project("app"), vec![0, 1, 3, 4], 2)]);
        assert_eq!(groups[0].finished, FinishedInside::NotOpenedYet);
    }

    #[test]
    fn folders_keep_their_order_when_a_chat_starts_to_need_you() {
        let mut rows = [
            sample_row(0, "app", RowActivity::Resting),
            sample_row(1, "site", RowActivity::Resting),
            sample_row(2, "app", RowActivity::Resting),
        ];
        let folders = |rows: &[ThreadRow]| -> Vec<Section> {
            groups(rows, Path::new(""), &[])
                .into_iter()
                .map(|group| group.section)
                .filter(|section| *section != Section::NeedsYou)
                .collect()
        };
        let before = folders(&rows);
        rows[0].activity = RowActivity::NeedsYou(Need::Approval);
        assert_eq!(folders(&rows), before);
    }

    #[test]
    fn a_pinned_chat_that_needs_you_shows_once() {
        let mut pinned = sample_row(0, "app", RowActivity::NeedsYou(Need::Answer));
        pinned.pinned = true;
        let rows = [pinned];
        assert_eq!(
            shape(&groups(&rows, Path::new("app"), &[])),
            [(Section::NeedsYou, vec![0], 0), (project("app"), vec![], 0)]
        );
    }

    #[test]
    fn chats_without_a_project_come_last_and_the_open_project_first() {
        let rows = [
            sample_row(0, "", RowActivity::Resting),
            sample_row(1, "site", RowActivity::Resting),
        ];
        assert_eq!(
            shape(&groups(&rows, Path::new("app"), &[])),
            [
                (project("app"), vec![], 0),
                (project("site"), vec![1], 0),
                (Section::Threads, vec![0], 0)
            ]
        );
        assert_eq!(
            shape(&groups(&[], Path::new(""), &[])),
            [(Section::Threads, vec![], 0)]
        );
    }
}
