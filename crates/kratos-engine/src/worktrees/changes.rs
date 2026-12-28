use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use kratos_protocol::{ChangedFile, ChangedFileStatus};

use super::git::{self, Capped, Git};
use super::{PlaceError, Snapshot, Worktrees};

const MAX_PATCH_BYTES: usize = 4 * 1024 * 1024;
const PATCH_START: &str = "diff --git ";
const COMPARE: [&str; 6] = [
    "diff",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--find-renames",
    "--submodule=short",
];

pub(crate) struct TouchedFile {
    pub(crate) before: Snapshot,
    pub(crate) is_shared: bool,
}

pub(crate) struct Changes {
    pub(crate) files: Vec<ChangedFile>,
    pub(crate) is_cut: bool,
}

struct TreeEntry {
    mode: String,
    object: String,
    path: String,
}

struct Compared {
    path: String,
    status: ChangedFileStatus,
    patches: usize,
}

impl Worktrees {
    pub(crate) async fn changes_to(
        &self,
        folder: &Path,
        touched: &HashMap<String, TouchedFile>,
    ) -> Result<Changes, PlaceError> {
        let now = self.snapshot(folder).await?;
        let git = self.own_git(folder).await?.git;
        let before = self.before_touching(&git, folder, touched, &now).await?;
        let trees = [before.tree(), now.tree()];
        let summary_args = [
            &COMPARE[..],
            &["--relative", "--raw", "--numstat", "-z"],
            &trees,
        ]
        .concat();
        let summary = git.run(folder, &summary_args, git::QUICK).await?;
        let (mut compared, lines) = read_summary(&summary);
        if compared.is_empty() {
            return Ok(Changes {
                files: Vec::new(),
                is_cut: false,
            });
        }
        self.tell_untracked_from_added(folder, &mut compared)
            .await?;
        let patch_args = [&COMPARE[..], &["--relative", "--patch"], &trees].concat();
        let patch = git
            .read_in_index(
                folder,
                &patch_args,
                git::QUICK,
                &self.scratch_index(),
                MAX_PATCH_BYTES,
            )
            .await?;
        Ok(described(compared, &lines, &patch, touched))
    }

    async fn before_touching(
        &self,
        git: &Git,
        folder: &Path,
        touched: &HashMap<String, TouchedFile>,
        now: &Snapshot,
    ) -> Result<Snapshot, PlaceError> {
        let mut present = entries(git, folder, now).await?;
        present.retain(|entry| touched.contains_key(&file_key(&entry.path)));
        let mut restored = Vec::new();
        for before in distinct_trees(touched) {
            let mut starts_here = entries(git, folder, before).await?;
            starts_here.retain(|entry| {
                touched
                    .get(&file_key(&entry.path))
                    .is_some_and(|file| file.before == *before)
            });
            restored.extend(starts_here);
        }
        let restored = without_hidden(folder, &present, restored).await;
        let prefix = git
            .run(folder, &["rev-parse", "--show-prefix"], git::QUICK)
            .await?;
        let index = self.scratch_index();
        git.run_in_index(folder, &["read-tree", now.tree()], git::QUICK, &index)
            .await?;
        let edits = index_edits(&prefix, &present, &restored);
        if !edits.is_empty() {
            let args = ["update-index", "--replace", "-z", "--index-info"];
            git.run_in_index_with_input(folder, &args, edits, git::QUICK, &index)
                .await?;
        }
        let tree = git
            .run_in_index(folder, &["write-tree"], git::QUICK, &index)
            .await?;
        Ok(Snapshot::of_tree(tree))
    }

    async fn tell_untracked_from_added(
        &self,
        folder: &Path,
        compared: &mut [Compared],
    ) -> Result<(), PlaceError> {
        if !compared
            .iter()
            .any(|file| file.status == ChangedFileStatus::Added)
        {
            return Ok(());
        }
        let listed = self
            .git
            .run(folder, &["ls-files", "-z", "--", "."], git::QUICK)
            .await?;
        let tracked: HashSet<&str> = listed.split('\0').collect();
        for file in compared {
            if file.status == ChangedFileStatus::Added && !tracked.contains(file.path.as_str()) {
                file.status = ChangedFileStatus::Untracked;
            }
        }
        Ok(())
    }
}

pub(crate) fn file_key(path: &str) -> String {
    if cfg!(windows) {
        path.to_lowercase()
    } else {
        path.to_owned()
    }
}

async fn without_hidden(
    folder: &Path,
    present: &[TreeEntry],
    restored: Vec<TreeEntry>,
) -> Vec<TreeEntry> {
    let still_listed: HashSet<String> = present.iter().map(|entry| file_key(&entry.path)).collect();
    let mut seen = Vec::new();
    for entry in restored {
        let is_listed = still_listed.contains(&file_key(&entry.path));
        if is_listed || !is_on_disk(folder, &entry.path).await {
            seen.push(entry);
        }
    }
    seen
}

async fn is_on_disk(folder: &Path, path: &str) -> bool {
    tokio::fs::symlink_metadata(folder.join(path))
        .await
        .is_ok_and(|about| !about.is_dir())
}

fn distinct_trees(touched: &HashMap<String, TouchedFile>) -> Vec<&Snapshot> {
    let trees: BTreeMap<&str, &Snapshot> = touched
        .values()
        .map(|file| (file.before.tree(), &file.before))
        .collect();
    trees.into_values().collect()
}

async fn entries(git: &Git, folder: &Path, tree: &Snapshot) -> Result<Vec<TreeEntry>, PlaceError> {
    let args = ["ls-tree", "-r", "-z", tree.tree()];
    let listed = git.run(folder, &args, git::QUICK).await?;
    Ok(listed.split('\0').filter_map(read_entry).collect())
}

fn read_entry(listed: &str) -> Option<TreeEntry> {
    let (about, path) = listed.split_once('\t')?;
    let mut fields = about.split(' ');
    let mode = fields.next()?;
    let object = fields.nth(1)?;
    Some(TreeEntry {
        mode: mode.to_owned(),
        object: object.to_owned(),
        path: path.to_owned(),
    })
}

fn index_edits(prefix: &str, removed: &[TreeEntry], restored: &[TreeEntry]) -> Vec<u8> {
    let mut edits = String::new();
    for entry in removed {
        let no_object = "0".repeat(entry.object.len());
        edits.push_str(&format!("0 {no_object}\t{prefix}{}\0", entry.path));
    }
    for entry in restored {
        edits.push_str(&format!(
            "{} {}\t{prefix}{}\0",
            entry.mode, entry.object, entry.path
        ));
    }
    edits.into_bytes()
}

fn read_summary(summary: &str) -> (Vec<Compared>, HashMap<String, (u64, u64)>) {
    let mut fields = summary.split('\0').filter(|field| !field.is_empty());
    let mut compared = Vec::new();
    let mut lines = HashMap::new();
    while let Some(field) = fields.next() {
        if let Some(about) = field.strip_prefix(':') {
            compared.extend(read_compared(about, &mut fields));
        } else if let Some((path, counts)) = read_counts(field, &mut fields) {
            lines.insert(path, counts);
        }
    }
    (compared, lines)
}

fn read_compared<'a>(about: &str, fields: &mut impl Iterator<Item = &'a str>) -> Option<Compared> {
    const TYPE_CHANGE_PATCHES: usize = 2;
    let letter = about.rsplit(' ').next()?.chars().next()?;
    let first = fields.next()?.to_owned();
    let (path, status) = match letter {
        'A' => (first, ChangedFileStatus::Added),
        'D' => (first, ChangedFileStatus::Deleted),
        'R' => (
            fields.next()?.to_owned(),
            ChangedFileStatus::Renamed { from: first },
        ),
        _ => (first, ChangedFileStatus::Modified),
    };
    let patches = if letter == 'T' {
        TYPE_CHANGE_PATCHES
    } else {
        1
    };
    Some(Compared {
        path,
        status,
        patches,
    })
}

fn read_counts<'a>(
    field: &str,
    fields: &mut impl Iterator<Item = &'a str>,
) -> Option<(String, (u64, u64))> {
    let mut parts = field.splitn(3, '\t');
    let counts = (line_count(parts.next()?), line_count(parts.next()?));
    let path = match parts.next()? {
        "" => fields.nth(1)?,
        path => path,
    };
    Some((path.to_owned(), counts))
}

fn line_count(shown: &str) -> u64 {
    shown.parse().unwrap_or_default()
}

fn described(
    compared: Vec<Compared>,
    lines: &HashMap<String, (u64, u64)>,
    patch: &Capped,
    touched: &HashMap<String, TouchedFile>,
) -> Changes {
    let is_shared = |path: &str| {
        touched
            .get(&file_key(path))
            .is_some_and(|file| file.is_shared)
    };
    let mut patches = split_patch(&patch.text).into_iter();
    let files = compared
        .into_iter()
        .map(|file| {
            let (added, removed) = lines.get(&file.path).copied().unwrap_or_default();
            let was_shared = match &file.status {
                ChangedFileStatus::Renamed { from } => is_shared(from),
                _ => false,
            };
            ChangedFile {
                shared: was_shared || is_shared(&file.path),
                diff: patches.by_ref().take(file.patches).collect(),
                path: file.path,
                status: file.status,
                added,
                removed,
            }
        })
        .collect();
    Changes {
        files,
        is_cut: patch.is_cut,
    }
}

fn split_patch(patch: &str) -> Vec<&str> {
    let mut starts: Vec<usize> = patch
        .match_indices(PATCH_START)
        .map(|(at, _)| at)
        .filter(|&at| at == 0 || patch.as_bytes()[at - 1] == b'\n')
        .collect();
    starts.push(patch.len());
    starts
        .windows(2)
        .map(|ends| &patch[ends[0]..ends[1]])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_summary_names_each_status_and_counts_lines_by_the_new_path() {
        let summary = ":000000 100644 0 1 A\0b.bin\0:100644 100644 1 2 R083\0old.txt\0new.txt\0\
                       :100644 120000 1 2 T\0link\0-\t-\tb.bin\x001\t2\t\0old.txt\0new.txt\x003\t4\tlink\0";

        let (compared, lines) = read_summary(summary);

        let shown: Vec<_> = compared
            .into_iter()
            .map(|file| (file.path, file.status, file.patches))
            .collect();
        let from = "old.txt".to_owned();
        assert_eq!(
            shown,
            [
                ("b.bin".to_owned(), ChangedFileStatus::Added, 1),
                ("new.txt".to_owned(), ChangedFileStatus::Renamed { from }, 1),
                ("link".to_owned(), ChangedFileStatus::Modified, 2),
            ]
        );
        assert_eq!(lines["b.bin"], (0, 0));
        assert_eq!(lines["new.txt"], (1, 2));
        assert_eq!(lines["link"], (3, 4));
    }

    #[test]
    fn a_patch_splits_only_where_a_file_starts() {
        let first = "diff --git a/a b/a\n@@ -1 +1 @@\n-x\n+diff --git a/z b/z\n";
        let second = "diff --git a/b b/b\n@@ -1 +1 @@\n-x\n+y\n";

        assert_eq!(split_patch(&format!("{first}{second}")), [first, second]);
        assert!(split_patch("").is_empty());
    }
}
