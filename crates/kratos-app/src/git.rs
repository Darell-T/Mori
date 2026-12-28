use std::{
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicU64, Ordering},
    time::SystemTime,
};

use crate::{
    cli::{CommandError, run, run_with},
    diff::{self, Diff},
};

const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const MOST_OF_A_NEW_FILE: u64 = 1024 * 1024;
const MOST_OF_ALL_NEW_FILES: u64 = 16 * 1024 * 1024;

fn read(folder: &Path, args: &[&str]) -> Result<String, CommandError> {
    #[cfg(test)]
    crate::perf::count(crate::perf::Counted::GitProcess);
    let args = [&["-c", "diff.autoRefreshIndex=false"], args].concat();
    run_with("git", folder, &args, &[("GIT_OPTIONAL_LOCKS", "0")])
}

fn write(folder: &Path, args: &[&str]) -> Result<String, CommandError> {
    #[cfg(test)]
    crate::perf::count(crate::perf::Counted::GitProcess);
    run("git", folder, args)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Head {
    Branch(String),
    Detached,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Branch {
    pub(crate) head: Head,
    pub(crate) upstream: Option<String>,
    pub(crate) ahead: u32,
    pub(crate) behind: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Added,
    Untracked,
    Modified,
    Deleted,
    Renamed { from: String },
    Conflicted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChangedFile {
    pub(crate) path: String,
    pub(crate) change: Change,
    pub(crate) added: u32,
    pub(crate) removed: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Status {
    pub(crate) branch: Branch,
    pub(crate) files: Vec<ChangedFile>,
}

fn porcelain(folder: &Path) -> Result<String, CommandError> {
    read(
        folder,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=all",
            "-z",
        ],
    )
}

fn history(folder: &Path, porcelain: &str) -> History {
    let is_unborn = porcelain
        .split('\0')
        .any(|entry| entry == "# branch.oid (initial)");
    if is_unborn {
        History::Unborn
    } else {
        History::Committed { base: base(folder) }
    }
}

fn count_lines(folder: &Path, files: &mut [ChangedFile]) -> Result<(), CommandError> {
    let numstat = read(folder, &["diff", "HEAD", "--numstat", "-z"])?;
    let counts: HashMap<_, _> = parse_numstat(&numstat)
        .into_iter()
        .map(|(path, added, removed)| (path, (added, removed)))
        .collect();
    for file in files {
        (file.added, file.removed) = counts.get(&*file.path).copied().unwrap_or_default();
    }
    Ok(())
}

fn read_new_file(path: &Path, room: &mut u64) -> String {
    let length = fs::metadata(path).map_or(0, |file| file.len());
    if length > MOST_OF_A_NEW_FILE.min(*room) {
        return String::new();
    }
    *room -= length;
    fs::read_to_string(path).unwrap_or_default()
}

fn read_new_files(folder: &Path, scope: Scope, files: &mut [ChangedFile], diffs: &mut Vec<Diff>) {
    let from_git: HashMap<String, usize> = diffs
        .iter()
        .map(|diff| (diff.path.to_string(), diff.counts().0))
        .collect();
    let mut room = MOST_OF_ALL_NEW_FILES;
    for file in files {
        if !matches!(file.change, Change::Added | Change::Untracked) {
            continue;
        }
        if let Some(added) = from_git.get(&file.path) {
            file.added = file.added.max(*added as u32);
            continue;
        }
        let text = read_new_file(&folder.join(&file.path), &mut room);
        let diff = Diff::added_file(&file.path, &text);
        file.added = diff.counts().0 as u32;
        if scope == Scope::Uncommitted {
            diffs.push(diff);
        }
    }
}

fn parse_status(porcelain: &str) -> (Branch, Vec<ChangedFile>) {
    let mut branch = Branch {
        head: Head::Detached,
        upstream: None,
        ahead: 0,
        behind: 0,
    };
    let mut files = Vec::new();
    let mut entries = porcelain.split('\0').filter(|entry| !entry.is_empty());
    while let Some(entry) = entries.next() {
        let (tag, rest) = entry.split_at(entry.find(' ').unwrap_or(entry.len()));
        let rest = rest.trim_start();
        match tag {
            "#" => read_header(&mut branch, rest),
            "?" => files.push(changed_file(Change::Untracked, rest)),
            "u" => files.extend(
                rest.splitn(10, ' ')
                    .nth(9)
                    .map(|path| changed_file(Change::Conflicted, path)),
            ),
            "1" | "2" => files.extend(parse_tracked(tag, rest, &mut entries)),
            _ => {}
        }
    }
    (branch, files)
}

fn changed_file(change: Change, path: &str) -> ChangedFile {
    ChangedFile {
        path: path.to_owned(),
        change,
        added: 0,
        removed: 0,
    }
}

fn parse_tracked<'a>(
    tag: &str,
    fields: &'a str,
    entries: &mut impl Iterator<Item = &'a str>,
) -> Option<ChangedFile> {
    let (n, skip) = if tag == "1" { (8, 6) } else { (9, 7) };
    let mut parts = fields.splitn(n, ' ');
    let (xy, path) = parts.next().zip(parts.nth(skip))?;
    let change = if tag == "2" {
        let from = entries.next().unwrap_or_default().to_owned();
        if xy.contains('R') {
            Change::Renamed { from }
        } else {
            change_of(xy)
        }
    } else {
        change_of(xy)
    };
    Some(changed_file(change, path))
}

fn read_header(branch: &mut Branch, header: &str) {
    let Some((key, value)) = header.split_once(' ') else {
        return;
    };
    match key {
        "branch.head" if value != "(detached)" => branch.head = Head::Branch(value.to_owned()),
        "branch.upstream" => branch.upstream = Some(value.to_owned()),
        "branch.ab" => {
            let mut counts = value
                .split(' ')
                .map(|count| count.trim_start_matches(['+', '-']).parse().unwrap_or(0));
            branch.ahead = counts.next().unwrap_or(0);
            branch.behind = counts.next().unwrap_or(0);
        }
        _ => {}
    }
}

fn change_of(xy: &str) -> Change {
    let mut sides = xy.chars();
    let staged = sides.next().unwrap_or('.');
    let unstaged = sides.next().unwrap_or('.');
    match if unstaged == '.' { staged } else { unstaged } {
        'A' | 'C' => Change::Added,
        'D' => Change::Deleted,
        _ => Change::Modified,
    }
}

fn parse_numstat(numstat: &str) -> Vec<(&str, u32, u32)> {
    let mut counts = Vec::new();
    let mut entries = numstat.split('\0');
    while let Some(entry) = entries.next() {
        let mut fields = entry.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let path = if path.is_empty() {
            entries.next();
            entries.next().unwrap_or_default()
        } else {
            path
        };
        counts.push((
            path,
            added.parse().unwrap_or(0),
            removed.parse().unwrap_or(0),
        ));
    }
    counts
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    Uncommitted,
    Branch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum History {
    Unborn,
    Committed { base: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub(crate) status: Status,
    pub(crate) diffs: Vec<Diff>,
    pub(crate) history: History,
}

impl Snapshot {
    pub(crate) fn base(&self) -> Option<&str> {
        match &self.history {
            History::Unborn => None,
            History::Committed { base } => base.as_deref(),
        }
    }

    pub(crate) fn has_commits(&self) -> bool {
        matches!(self.history, History::Committed { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Fork {
    base: String,
    commit: String,
}

impl Fork {
    fn from(folder: &Path, base: &str) -> Result<Self, CommandError> {
        let commit = read(folder, &["merge-base", "HEAD", base])?;
        Ok(Self {
            base: base.to_owned(),
            commit: commit.trim().to_owned(),
        })
    }

    fn still_holds(&self, folder: &Path) -> bool {
        Self::from(folder, &self.base).is_ok_and(|now| now == *self)
    }
}

type Stamp = Option<(u64, SystemTime)>;

fn stamp(path: &Path) -> Stamp {
    let file = fs::symlink_metadata(path).ok()?;
    Some((file.len(), file.modified().ok()?))
}

#[derive(Clone, Debug)]
pub(crate) struct Seen {
    scope: Scope,
    porcelain: String,
    stamps: Vec<Stamp>,
    fork: Option<Fork>,
}

impl Seen {
    fn still_holds(&self, folder: &Path, scope: Scope, porcelain: &str, stamps: &[Stamp]) -> bool {
        self.scope == scope
            && self.porcelain == porcelain
            && self.stamps == stamps
            && self
                .fork
                .as_ref()
                .is_none_or(|fork| fork.still_holds(folder))
    }
}

pub(crate) enum Look {
    SameAsBefore,
    Changed(Box<Snapshot>, Seen),
}

pub(crate) fn look(
    folder: &Path,
    scope: Scope,
    before: Option<&Seen>,
) -> Result<Look, CommandError> {
    let porcelain = porcelain(folder)?;
    let (branch, mut files) = parse_status(&porcelain);
    let stamps: Vec<_> = files
        .iter()
        .map(|file| stamp(&folder.join(&file.path)))
        .collect();
    if before.is_some_and(|before| before.still_holds(folder, scope, &porcelain, &stamps)) {
        return Ok(Look::SameAsBefore);
    }
    #[cfg(test)]
    crate::perf::count(crate::perf::Counted::GitSnapshot);
    let history = history(folder, &porcelain);
    if history != History::Unborn {
        count_lines(folder, &mut files)?;
    }
    let (mut diffs, fork) = diffs_in(folder, scope, &history)?;
    read_new_files(folder, scope, &mut files, &mut diffs);
    let seen = Seen {
        scope,
        porcelain,
        stamps,
        fork,
    };
    let snapshot = Snapshot {
        status: Status { branch, files },
        diffs,
        history,
    };
    Ok(Look::Changed(Box::new(snapshot), seen))
}

fn diffs_in(
    folder: &Path,
    scope: Scope,
    history: &History,
) -> Result<(Vec<Diff>, Option<Fork>), CommandError> {
    match (scope, history) {
        (Scope::Uncommitted, History::Unborn) => Ok((diff_against(folder, EMPTY_TREE)?, None)),
        (Scope::Uncommitted, History::Committed { .. }) => {
            Ok((diff_against(folder, "HEAD")?, None))
        }
        (Scope::Branch, History::Committed { base: Some(base) }) => {
            let fork = Fork::from(folder, base)?;
            Ok((diff_against(folder, &fork.commit)?, Some(fork)))
        }
        (Scope::Branch, _) => Ok((Vec::new(), None)),
    }
}

fn diff_against(folder: &Path, commit: &str) -> Result<Vec<Diff>, CommandError> {
    let text = read(
        folder,
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            commit,
            "--no-color",
            "--no-ext-diff",
            "--find-renames",
        ],
    )?;
    Ok(diff::parse(&text))
}

fn base(folder: &Path) -> Option<String> {
    if let Ok(remote) = read(
        folder,
        &[
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ],
    ) {
        return Some(remote.trim().to_owned());
    }
    ["main", "master"]
        .into_iter()
        .find(|name| read(folder, &["rev-parse", "--verify", "--quiet", name]).is_ok())
        .map(str::to_owned)
}

pub(crate) fn undo(folder: &Path, diff: &Diff, index: usize) -> Result<(), CommandError> {
    static NEXT_PATCH: AtomicU64 = AtomicU64::new(0);
    let Some(hunk) = diff.hunks.get(index) else {
        return Err(CommandError::Failed(
            "That change is no longer there.".into(),
        ));
    };
    let seq = NEXT_PATCH.fetch_add(1, Ordering::Relaxed);
    let patch = env::temp_dir().join(format!("kratos-undo-{}-{seq}.patch", process::id()));
    fs::write(&patch, hunk.patch(&diff.path))
        .map_err(|error| CommandError::Failed(format!("Couldn't write the undo: {error}")))?;
    let undone = write(folder, &["apply", "--reverse", &patch.to_string_lossy()]);
    fs::remove_file(&patch).ok();
    undone.map(drop)
}

pub(crate) fn commit(folder: &Path, paths: &[&str], message: &str) -> Result<(), CommandError> {
    if paths.is_empty() {
        return Err(CommandError::Failed(
            "Choose at least one file to commit.".into(),
        ));
    }
    write(folder, &[&["add", "--all", "--"], paths].concat())?;
    write(
        folder,
        &[&["commit", "--message", message, "--only", "--"], paths].concat(),
    )?;
    Ok(())
}

pub(crate) fn push(folder: &Path, branch: &Branch) -> Result<(), CommandError> {
    match branch.upstream {
        Some(_) => write(folder, &["push"]),
        None => write(folder, &["push", "--set-upstream", "origin", "HEAD"]),
    }
    .map(drop)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorktreeEntry {
    pub(crate) path: PathBuf,
    pub(crate) label: String,
    pub(crate) is_main: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum RepoState {
    #[default]
    NoRepo,
    Git {
        branch: String,
        worktrees: Vec<WorktreeEntry>,
    },
}

pub(crate) fn worktrees(folder: &Path) -> RepoState {
    if folder.as_os_str().is_empty() {
        return RepoState::NoRepo;
    }
    match read(folder, &["worktree", "list", "--porcelain"]) {
        Ok(output) => parse_worktrees(&output),
        Err(_) => RepoState::NoRepo,
    }
}

fn parse_worktrees(porcelain: &str) -> RepoState {
    let mut entries = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut branch: Option<String> = None;
    for line in porcelain.lines().chain(std::iter::once("")) {
        let line = line.trim();
        if line.is_empty() {
            if let Some(worktree_path) = path.take() {
                let is_main = entries.is_empty();
                let label = branch.take().unwrap_or_else(|| {
                    worktree_path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "HEAD".to_owned())
                });
                entries.push(WorktreeEntry {
                    path: worktree_path,
                    label,
                    is_main,
                });
            }
            branch = None;
        } else if let Some(rest) = line.strip_prefix("worktree ") {
            path = Some(PathBuf::from(rest));
        } else if let Some(rest) = line.strip_prefix("branch ") {
            branch = Some(rest.strip_prefix("refs/heads/").unwrap_or(rest).to_owned());
        }
    }
    let Some(main) = entries.first() else {
        return RepoState::NoRepo;
    };
    RepoState::Git {
        branch: main.label.clone(),
        worktrees: entries,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::perf::{Counted, work_done_by};

    fn snapshot(folder: &Path, scope: Scope) -> Result<Snapshot, CommandError> {
        look_again(folder, scope, None).map(|(snapshot, _)| snapshot)
    }

    fn look_again(
        folder: &Path,
        scope: Scope,
        before: Option<&Seen>,
    ) -> Result<(Snapshot, Seen), CommandError> {
        match look(folder, scope, before)? {
            Look::Changed(snapshot, seen) => Ok((*snapshot, seen)),
            Look::SameAsBefore => Err(CommandError::Failed("nothing changed".into())),
        }
    }

    fn is_unchanged(folder: &Path, scope: Scope, before: &Seen) -> bool {
        matches!(
            look(folder, scope, Some(before)).expect("a look"),
            Look::SameAsBefore
        )
    }

    fn file(path: &str, change: Change, added: u32, removed: u32) -> ChangedFile {
        ChangedFile {
            path: path.to_owned(),
            change,
            added,
            removed,
        }
    }

    #[test]
    fn status_reads_the_branch_and_each_kind_of_change() {
        let porcelain = [
            "# branch.oid 0123abc",
            "# branch.head theme-dots",
            "# branch.upstream origin/theme-dots",
            "# branch.ab +2 -1",
            "1 .M N... 100644 100644 100644 aaa bbb src/theme.rs",
            "1 A. N... 000000 100644 100644 000 ccc src/new file.rs",
            "1 D. N... 100644 000000 000000 ddd 000 src/old.rs",
            "2 R. N... 100644 100644 100644 eee eee R100 src/glass.rs",
            "src/frost.rs",
            "u UU N... 100644 100644 100644 100644 f1 f2 f3 Cargo.lock",
            "? notes.md",
            "",
        ]
        .join("\0");
        let (branch, files) = parse_status(&porcelain);
        assert_eq!(
            branch,
            Branch {
                head: Head::Branch("theme-dots".into()),
                upstream: Some("origin/theme-dots".into()),
                ahead: 2,
                behind: 1,
            }
        );
        assert_eq!(
            files,
            [
                file("src/theme.rs", Change::Modified, 0, 0),
                file("src/new file.rs", Change::Added, 0, 0),
                file("src/old.rs", Change::Deleted, 0, 0),
                file(
                    "src/glass.rs",
                    Change::Renamed {
                        from: "src/frost.rs".into()
                    },
                    0,
                    0
                ),
                file("Cargo.lock", Change::Conflicted, 0, 0),
                file("notes.md", Change::Untracked, 0, 0),
            ]
        );
    }

    #[test]
    fn a_detached_head_has_no_branch() {
        let (branch, _) = parse_status("# branch.oid abc\0# branch.head (detached)\0");
        assert_eq!(branch.head, Head::Detached);
        assert_eq!(branch.upstream, None);
    }

    #[test]
    fn parse_worktrees_lists_main_branch_and_linked_worktrees() {
        let porcelain = [
            "worktree /repo/dev-tool",
            "HEAD 1111111",
            "branch refs/heads/main",
            "",
            "worktree /repo/.worktrees/feature-a",
            "HEAD 2222222",
            "branch refs/heads/feature-a",
            "",
            "worktree /repo/.worktrees/detached-wt",
            "HEAD 3333333",
            "detached",
            "",
        ]
        .join("\n");
        assert_eq!(
            parse_worktrees(&porcelain),
            RepoState::Git {
                branch: "main".to_owned(),
                worktrees: vec![
                    WorktreeEntry {
                        path: PathBuf::from("/repo/dev-tool"),
                        label: "main".to_owned(),
                        is_main: true,
                    },
                    WorktreeEntry {
                        path: PathBuf::from("/repo/.worktrees/feature-a"),
                        label: "feature-a".to_owned(),
                        is_main: false,
                    },
                    WorktreeEntry {
                        path: PathBuf::from("/repo/.worktrees/detached-wt"),
                        label: "detached-wt".to_owned(),
                        is_main: false,
                    },
                ],
            }
        );
        assert_eq!(parse_worktrees(""), RepoState::NoRepo);
    }

    #[test]
    fn numstat_counts_lines_and_keeps_renames_under_their_new_path() {
        let numstat = [
            "12\t3\tsrc/theme.rs",
            "-\t-\tlogo.png",
            "5\t0\t",
            "src/frost.rs",
            "src/glass.rs",
            "",
        ]
        .join("\0");
        assert_eq!(
            parse_numstat(&numstat),
            [
                ("src/theme.rs", 12, 3),
                ("logo.png", 0, 0),
                ("src/glass.rs", 5, 0)
            ]
        );
    }

    fn repo() -> tempfile::TempDir {
        let folder = tempfile::tempdir().expect("temp folder");
        let path = folder.path();
        for args in [
            &["init", "--quiet", "--initial-branch=main"][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "test@example.com"],
            &["config", "commit.gpgsign", "false"],
        ] {
            write(path, args).expect("git set up");
        }
        fs::write(path.join("kept.txt"), "one\ntwo\n").unwrap();
        write(path, &["add", "kept.txt"]).unwrap();
        write(path, &["commit", "--quiet", "--message", "first"]).unwrap();
        folder
    }

    #[test]
    fn a_real_repository_lists_its_changes_with_line_counts() {
        let folder = repo();
        let path = folder.path();
        fs::write(path.join("kept.txt"), "one\nTWO\nthree\n").unwrap();
        fs::write(path.join("new.txt"), "a\nb\nc\n").unwrap();
        let status = snapshot(path, Scope::Uncommitted).expect("status").status;
        assert_eq!(status.branch.head, Head::Branch("main".into()));
        assert_eq!(
            status.files,
            [
                file("kept.txt", Change::Modified, 2, 1),
                file("new.txt", Change::Untracked, 3, 0),
            ]
        );
    }

    #[test]
    fn looking_at_the_changes_never_writes_the_index() {
        let folder = repo();
        let path = folder.path();
        let kept = fs::File::options()
            .write(true)
            .open(path.join("kept.txt"))
            .unwrap();
        kept.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000))
            .unwrap();
        drop(kept);
        let index = || fs::read(path.join(".git/index")).unwrap();
        let before = index();
        snapshot(path, Scope::Uncommitted).expect("a snapshot");
        assert_eq!(index(), before, "an agent may hold the lock");
        write(path, &["status"]).unwrap();
        assert_ne!(index(), before, "git would have refreshed it");
    }

    #[test]
    fn a_new_file_that_is_not_text_counts_no_lines() {
        let folder = repo();
        let path = folder.path();
        fs::write(
            path.join("logo.png"),
            [0x89, b'P', b'N', b'G', 0xff, 0xfe, 0x00],
        )
        .unwrap();
        assert_eq!(
            snapshot(path, Scope::Uncommitted)
                .expect("status")
                .status
                .files,
            [file("logo.png", Change::Untracked, 0, 0)]
        );
    }

    #[test]
    fn a_commit_leaves_other_staged_files_staged_and_uncommitted() {
        let folder = repo();
        let path = folder.path();
        fs::write(path.join("staged.txt"), "staged\n").unwrap();
        write(path, &["add", "staged.txt"]).unwrap();
        fs::write(path.join("chosen.txt"), "chosen\n").unwrap();
        commit(path, &["chosen.txt"], "Add chosen").expect("commit");
        assert_eq!(
            write(path, &["show", "--name-only", "--format=", "HEAD"])
                .unwrap()
                .trim(),
            "chosen.txt"
        );
        assert_eq!(
            write(path, &["diff", "--cached", "--name-only"])
                .unwrap()
                .trim(),
            "staged.txt"
        );
    }

    #[test]
    fn commit_takes_only_the_chosen_files() {
        let folder = repo();
        let path = folder.path();
        fs::write(path.join("kept.txt"), "changed\n").unwrap();
        fs::write(path.join("new.txt"), "new\n").unwrap();
        commit(path, &["new.txt"], "Add new").expect("commit");
        let left: Vec<String> = snapshot(path, Scope::Uncommitted)
            .unwrap()
            .status
            .files
            .into_iter()
            .map(|file| file.path)
            .collect();
        assert_eq!(
            left,
            ["kept.txt"],
            "the file not chosen is still uncommitted"
        );
        assert_eq!(
            write(path, &["log", "-1", "--format=%s"]).unwrap().trim(),
            "Add new"
        );
    }

    #[test]
    fn a_snapshot_has_each_change_as_a_diff() {
        let folder = repo();
        let path = folder.path();
        fs::write(path.join("kept.txt"), "one\nTWO\n").unwrap();
        fs::create_dir(path.join("notes")).unwrap();
        fs::write(path.join("notes/new.txt"), "a\nb\n").unwrap();
        let snapshot = snapshot(path, Scope::Uncommitted).expect("snapshot");
        let paths: Vec<&str> = snapshot
            .diffs
            .iter()
            .map(|diff| diff.path.as_ref())
            .collect();
        assert_eq!(
            paths,
            ["kept.txt", "notes/new.txt"],
            "a new file inside a new folder is listed by itself"
        );
        assert_eq!(snapshot.diffs[0].counts(), (1, 1));
        assert_eq!(snapshot.diffs[1].counts(), (2, 0));
        assert_eq!(snapshot.base(), Some("main"));
        assert!(snapshot.has_commits());
    }

    #[test]
    fn a_second_look_at_the_same_changes_only_asks_for_the_status() {
        let folder = repo();
        let path = folder.path();
        fs::write(path.join("kept.txt"), "one\nTWO\n").unwrap();
        fs::write(path.join("new.txt"), "a\n").unwrap();
        let (_, seen) = look_again(path, Scope::Uncommitted, None).expect("a first look");
        let work = work_done_by(|| assert!(is_unchanged(path, Scope::Uncommitted, &seen)));
        assert_eq!(work.of(Counted::GitProcess), 1);
        assert_eq!(work.of(Counted::GitSnapshot), 0);
        assert!(!is_unchanged(path, Scope::Branch, &seen));
    }

    #[test]
    fn another_edit_to_a_changed_file_is_noticed() {
        let folder = repo();
        let path = folder.path();
        fs::write(path.join("kept.txt"), "one\nTWO\n").unwrap();
        fs::write(path.join("new.txt"), "a\n").unwrap();
        let (_, seen) = look_again(path, Scope::Uncommitted, None).expect("a first look");
        fs::write(path.join("kept.txt"), "one\nTWO\nthree\n").unwrap();
        let (now, seen) = look_again(path, Scope::Uncommitted, Some(&seen)).expect("news");
        assert_eq!(now.diffs[0].counts(), (2, 1));
        fs::write(path.join("new.txt"), "a\nb\n").unwrap();
        let (now, _) = look_again(path, Scope::Uncommitted, Some(&seen)).expect("news");
        assert_eq!(now.diffs[1].counts(), (2, 0));
    }

    #[test]
    fn the_branch_is_read_again_when_its_base_catches_up() {
        let folder = repo();
        let path = folder.path();
        write(path, &["switch", "--quiet", "--create", "feature"]).unwrap();
        fs::write(path.join("done.txt"), "committed\n").unwrap();
        commit(path, &["done.txt"], "Add done").unwrap();
        let (first, seen) = look_again(path, Scope::Branch, None).expect("a first look");
        assert_eq!(first.diffs.len(), 1);
        assert!(is_unchanged(path, Scope::Branch, &seen));
        write(path, &["branch", "--force", "main", "feature"]).unwrap();
        let (now, _) = look_again(path, Scope::Branch, Some(&seen)).expect("news");
        assert!(now.diffs.is_empty());
    }

    #[test]
    fn a_huge_new_file_is_listed_but_not_read() {
        let folder = repo();
        let path = folder.path();
        let lines = "x\n".repeat(MOST_OF_A_NEW_FILE as usize);
        fs::write(path.join("dump.txt"), lines).unwrap();
        let now = snapshot(path, Scope::Uncommitted).expect("a snapshot");
        assert_eq!(
            now.status.files,
            [file("dump.txt", Change::Untracked, 0, 0)]
        );
        assert!(now.diffs[0].hunks.is_empty());
    }

    #[test]
    fn a_folder_with_no_commits_yet_lists_its_files() {
        let folder = tempfile::tempdir().expect("temp folder");
        let path = folder.path();
        write(path, &["init", "--quiet"]).unwrap();
        fs::write(path.join("staged.txt"), "a\nb\n").unwrap();
        write(path, &["add", "staged.txt"]).unwrap();
        fs::write(path.join("new.txt"), "a\n").unwrap();
        let now = snapshot(path, Scope::Uncommitted).expect("a snapshot");
        assert!(!now.has_commits());
        let counts: Vec<_> = now.status.files.iter().map(|file| file.added).collect();
        assert_eq!(counts, [2, 1]);
        assert_eq!(now.diffs.len(), 2);
    }

    #[test]
    fn the_branch_scope_shows_everything_since_the_branch_left_main() {
        let folder = repo();
        let path = folder.path();
        write(path, &["switch", "--quiet", "--create", "feature"]).unwrap();
        fs::write(path.join("done.txt"), "committed\n").unwrap();
        commit(path, &["done.txt"], "Add done").unwrap();
        fs::write(path.join("kept.txt"), "one\ntwo\nthree\n").unwrap();
        let branch = snapshot(path, Scope::Branch).expect("snapshot");
        let paths: Vec<&str> = branch.diffs.iter().map(|diff| diff.path.as_ref()).collect();
        assert_eq!(paths, ["done.txt", "kept.txt"]);
        let uncommitted = snapshot(path, Scope::Uncommitted).expect("snapshot");
        assert_eq!(uncommitted.diffs.len(), 1, "only kept.txt is uncommitted");
    }

    #[test]
    fn undo_puts_back_one_stretch_and_keeps_the_rest() {
        let folder = repo();
        let path = folder.path();
        let lines: Vec<String> = (1..=30).map(|n| format!("line {n}")).collect();
        fs::write(path.join("long.txt"), lines.join("\n") + "\n").unwrap();
        commit(path, &["long.txt"], "Add long").unwrap();
        let mut edited = lines;
        edited[1] = "line two".into();
        edited[27] = "line twenty-eight".into();
        fs::write(path.join("long.txt"), edited.join("\n") + "\n").unwrap();
        let diffs = snapshot(path, Scope::Uncommitted).unwrap().diffs;
        let long = diffs
            .iter()
            .find(|diff| diff.path == "long.txt")
            .expect("changed");
        assert_eq!(long.hunks.len(), 2);
        undo(path, long, 0).expect("undo");
        let now = fs::read_to_string(path.join("long.txt")).unwrap();
        let now: Vec<&str> = now.lines().collect();
        assert_eq!(now[1], "line 2", "the first change is undone");
        assert_eq!(now[27], "line twenty-eight", "the second change stays");
    }

    #[test]
    fn a_commit_with_no_files_chosen_commits_nothing() {
        let folder = repo();
        let path = folder.path();
        fs::write(
            path.join("kept.txt"),
            "changed
",
        )
        .unwrap();
        assert!(commit(path, &[], "Nothing").is_err());
        assert_eq!(
            write(path, &["log", "-1", "--format=%s"]).unwrap().trim(),
            "first"
        );
    }
}
