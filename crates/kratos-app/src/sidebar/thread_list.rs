use std::path::{Path, PathBuf};

use super::{RowActivity, RowSelection, Section, ThreadRow, Work};
use crate::{project_block::ProjectState, threads::ThreadId};

const OLDER_SHOWN: usize = 1;

pub(super) struct Group<'a> {
    pub(super) section: Section,
    pub(super) shown: Vec<&'a ThreadRow>,
    pub(super) hidden: usize,
}

pub(super) fn groups<'a>(
    rows: &'a [ThreadRow],
    active_project: &Path,
    expanded: &[Section],
) -> Vec<Group<'a>> {
    let (pinned, others): (Vec<&ThreadRow>, Vec<&ThreadRow>) =
        rows.iter().partition(|row| row.pinned);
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

pub(crate) fn next_waiting(
    rows: &[ThreadRow],
    active_project: &Path,
) -> Option<(Section, ThreadId)> {
    let groups = groups(rows, active_project, &[]);
    let order: Vec<(&Section, &ThreadRow)> = groups
        .iter()
        .flat_map(|group| group.shown.iter().map(|&row| (&group.section, row)))
        .collect();
    let after_open_chat = order
        .iter()
        .position(|(_, row)| row.selected == RowSelection::Active)
        .map_or(0, |at| at + 1);
    let (before, after) = order.split_at(after_open_chat);
    after
        .iter()
        .chain(before)
        .find(|(_, row)| row.needs_you())
        .map(|&(section, row)| (section.clone(), row.id))
}

impl<'a> Group<'a> {
    fn new(section: Section, rows: Vec<&'a ThreadRow>, expanded: &[Section]) -> Self {
        let total = rows.len();
        let shown = if expanded.contains(&section) {
            rows
        } else {
            section.first_rows(rows)
        };
        Self {
            hidden: total - shown.len(),
            section,
            shown,
        }
    }

    pub(super) fn news(&self) -> impl Iterator<Item = &'a ThreadRow> {
        self.shown
            .iter()
            .copied()
            .filter(|row| row.activity != RowActivity::Resting)
    }

    pub(super) fn state(&self) -> ProjectState {
        let needs_you = self.shown.iter().any(|row| row.needs_you());
        let working = self.shown.iter().find_map(|row| match &row.activity {
            RowActivity::Working(Work { color, .. }) => Some(*color),
            _ => None,
        });
        match (needs_you, working) {
            (true, Some(_)) => ProjectState::NeedsYouWhileWorking,
            (true, None) => ProjectState::NeedsYou,
            (false, Some(color)) => ProjectState::Working(color),
            (false, None) => ProjectState::Resting,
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
    pub(super) fn needs_you(&self) -> bool {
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

    fn working(color: u32) -> RowActivity {
        RowActivity::Working(Work {
            color: gpui::rgb(color),
            doing: "Thinking".into(),
        })
    }

    #[test]
    fn chats_that_need_you_stay_where_they_are_and_all_show() {
        let mut rows: Vec<_> = (0..5)
            .map(|id| sample_row(id, "app", RowActivity::Resting))
            .collect();
        rows.push(sample_row(5, "site", RowActivity::Resting));
        let calm = shape(&groups(&rows, Path::new(""), &[project("app")]));
        for id in [1, 2, 3, 4] {
            rows[id].activity = RowActivity::NeedsYou(Need::Approval);
        }
        assert_eq!(
            shape(&groups(&rows, Path::new(""), &[project("app")])),
            calm
        );
        assert_eq!(
            shape(&groups(&rows, Path::new(""), &[])),
            [
                (project("app"), vec![0, 1, 2, 3, 4], 0),
                (project("site"), vec![5], 0)
            ]
        );
    }

    #[test]
    fn a_project_turns_for_work_and_is_amber_when_you_are_needed() {
        let state = |activities: &[RowActivity]| {
            let rows: Vec<_> = activities
                .iter()
                .map(|activity| sample_row(0, "app", activity.clone()))
                .collect();
            groups(&rows, Path::new(""), &[])[0].state()
        };
        let needs = RowActivity::NeedsYou(Need::Answer);
        assert_eq!(
            state(&[RowActivity::Resting, RowActivity::Finished]),
            ProjectState::Resting
        );
        assert_eq!(
            state(&[RowActivity::Resting, working(1), working(2)]),
            ProjectState::Working(gpui::rgb(1))
        );
        assert_eq!(state(std::slice::from_ref(&needs)), ProjectState::NeedsYou);
        assert_eq!(
            state(&[working(1), needs]),
            ProjectState::NeedsYouWhileWorking
        );
    }

    #[test]
    fn the_next_waiting_chat_is_the_one_below_the_open_one_and_starts_over() {
        let needs = || RowActivity::NeedsYou(Need::Approval);
        let mut rows = [
            sample_row(0, "app", needs()),
            sample_row(1, "site", needs()),
            sample_row(2, "app", RowActivity::Resting),
            sample_row(3, "app", needs()),
            sample_row(4, "", needs()),
        ];
        rows[3].pinned = true;
        let visited: Vec<_> = (0..5)
            .map(|_| {
                let (section, id) = next_waiting(&rows, Path::new("")).expect("one waits");
                for row in &mut rows {
                    row.selected = if row.id == id {
                        RowSelection::Active
                    } else {
                        RowSelection::Normal
                    };
                }
                (section, id)
            })
            .collect();
        assert_eq!(
            visited,
            [
                (Section::Pinned, 3),
                (project("app"), 0),
                (project("site"), 1),
                (Section::Threads, 4),
                (Section::Pinned, 3),
            ]
        );
        for row in &mut rows {
            row.activity = RowActivity::Resting;
        }
        assert_eq!(next_waiting(&rows, Path::new("")), None);
    }

    #[test]
    fn a_folder_shows_what_is_going_on_and_only_its_latest_older_chat() {
        let mut open = sample_row(4, "app", RowActivity::Resting);
        open.selected = RowSelection::Active;
        let rows = [
            sample_row(0, "app", RowActivity::Finished),
            sample_row(1, "app", RowActivity::Resting),
            sample_row(2, "app", RowActivity::Resting),
            sample_row(3, "app", working(0)),
            open,
            sample_row(5, "app", RowActivity::Resting),
        ];
        let groups = groups(&rows, Path::new(""), &[]);
        assert_eq!(shape(&groups), [(project("app"), vec![0, 1, 3, 4], 2)]);
        let news: Vec<_> = groups[0].news().map(|row| row.id).collect();
        assert_eq!(news, [0, 3]);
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
                .collect()
        };
        let before = folders(&rows);
        rows[0].activity = RowActivity::NeedsYou(Need::Approval);
        assert_eq!(folders(&rows), before);
    }

    #[test]
    fn a_pinned_chat_that_needs_you_stays_pinned() {
        let mut pinned = sample_row(0, "app", RowActivity::NeedsYou(Need::Answer));
        pinned.pinned = true;
        let rows = [pinned];
        assert_eq!(
            shape(&groups(&rows, Path::new("app"), &[])),
            [(Section::Pinned, vec![0], 0), (project("app"), vec![], 0)]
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
