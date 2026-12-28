use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use kratos_protocol::{
    AgentItem, CappedText, ChangedFileStatus, CreateThread, CreateWorkspace, FileChange,
    FileChangeKind, HelperId, HelperKind, HelperOf, ItemStatus, ThreadEventBody, TurnChanges,
    TurnId, TurnOrigin, TurnOutcome, Workspace,
};
use kratos_store::{NewPlace, NewThread};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::*;
use crate::hub::Hub;
use crate::store_thread;
use crate::test_runs::TestRuns;
use crate::work_proof::{FinishedWork, WorkProofs};

const WAIT: Duration = Duration::from_secs(20);
const TURN: &str = "turn";

struct Room {
    folder: PathBuf,
    workspace: Workspace,
    hub: Hub,
    store: StoreThread,
    worktrees: Arc<Worktrees>,
    turns: RunningTurns,
    _finished: mpsc::UnboundedReceiver<FinishedWork>,
    _watching: JoinSet<()>,
    _root: TempDir,
}

fn git(folder: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn contents_of(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut contents = BTreeMap::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            contents.extend(contents_of(&path));
        } else {
            contents.insert(path.clone(), std::fs::read(&path).unwrap());
        }
    }
    contents
}

fn file_changes(paths: &[PathBuf]) -> AgentItem {
    AgentItem::FileChanges {
        id: "edit".to_owned(),
        status: ItemStatus::Completed,
        changes: paths
            .iter()
            .map(|path| FileChange {
                path: path.to_str().unwrap().to_owned(),
                kind: FileChangeKind::Update { move_path: None },
                diff: CappedText::new("", 0),
            })
            .collect(),
    }
}

impl Room {
    async fn in_a_repository() -> Room {
        Room::prepared(|folder| {
            git(folder, &["init", "--quiet", "--initial-branch=main"]);
            git(folder, &["config", "core.autocrlf", "false"]);
            std::fs::write(folder.join("a.txt"), "one\ntwo\nthree\n").unwrap();
            std::fs::write(folder.join("b.txt"), "one\n").unwrap();
            git(folder, &["add", "."]);
            git(folder, &["commit", "--quiet", "--message", "first"]);
        })
        .await
    }

    async fn prepared(prepare: impl FnOnce(&Path)) -> Room {
        let root = TempDir::new().unwrap();
        let folder = root.path().join("project");
        std::fs::create_dir(&folder).unwrap();
        prepare(&folder);
        let home = root.path().join("kratos");
        let opened = Store::open(&home).unwrap();
        let request: CreateWorkspace =
            serde_json::from_value(json!({ "name": "project", "path": folder })).unwrap();
        let workspace = opened.create_workspace(&request).unwrap();
        let (store, jobs) = store_thread::channel();
        std::thread::spawn(move || jobs.run(opened));
        let hub = Hub::new(store.clone());
        let worktrees = Arc::new(Worktrees::open(&home, "gh".into()).unwrap());
        let turns = RunningTurns::default();
        let (finished, finished_work) = mpsc::unbounded_channel();
        let watching = WorkProofs {
            hub: hub.clone(),
            store: store.clone(),
            worktrees: worktrees.clone(),
            test_runs: TestRuns::new(hub.clone(), store.clone(), worktrees.clone()),
            running_turns: turns.clone(),
            finished,
        }
        .watch();
        Room {
            folder,
            workspace,
            hub,
            store,
            worktrees,
            turns,
            _finished: finished_work,
            _watching: watching,
            _root: root,
        }
    }

    async fn chat(&self) -> ThreadId {
        self.chat_of(None).await
    }

    async fn helper_of(&self, parent: &ThreadId) -> ThreadId {
        self.chat_of(Some(HelperOf {
            parent: parent.clone(),
            kind: HelperKind::Builder,
        }))
        .await
    }

    async fn chat_of(&self, role: Option<HelperOf>) -> ThreadId {
        let request: CreateThread = serde_json::from_value(
            json!({ "workspaceId": self.workspace.id, "title": "chat", "provider": "codex" }),
        )
        .unwrap();
        let place = NewPlace::ProjectFolder {
            folder: self.workspace.path.clone(),
        };
        self.store
            .call(move |store| {
                let kind = role
                    .as_ref()
                    .map_or(NewThread::OnItsOwn, NewThread::HelperOf);
                store.insert_thread(&kind, &request, &place)
            })
            .await
            .unwrap()
            .id
    }

    async fn start(&self, chat: &ThreadId) {
        let turn = TurnId::new(TURN.to_owned());
        let started = self
            .hub
            .write(chat.clone(), |write| {
                write.start_turn(turn, TurnOrigin::Messages)
            })
            .await
            .unwrap();
        let began = started.events.last().unwrap().at.clone();
        let deadline = tokio::time::Instant::now() + WAIT;
        while !self.has_baseline(chat, &began).await {
            assert!(
                tokio::time::Instant::now() < deadline,
                "no snapshot was taken"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn has_baseline(&self, chat: &ThreadId, began: &Timestamp) -> bool {
        let chat = chat.clone();
        match self
            .store
            .call(move |store| store.chat_baseline(&chat))
            .await
            .unwrap()
        {
            Some(ChatBaseline::Trees { latest_at, .. }) => latest_at == *began,
            Some(ChatBaseline::Unavailable) => true,
            None => false,
        }
    }

    async fn edited(&self, chat: &ThreadId, file: &str) {
        let body = ThreadEventBody::ItemCompleted {
            turn_id: TurnId::new(TURN.to_owned()),
            item: file_changes(&[self.folder.join(file)]),
            reason: None,
        };
        self.hub.append(chat.clone(), body).await.unwrap();
    }

    async fn helper_edited(&self, chat: &ThreadId, file: &str) {
        let body = ThreadEventBody::HelperStep {
            helper_id: HelperId::new("native-helper".to_owned()),
            item: file_changes(&[self.folder.join(file)]),
            reason: None,
        };
        self.hub.append(chat.clone(), body).await.unwrap();
    }

    async fn end(&self, chat: &ThreadId) {
        self.end_as(chat, TurnOutcome::Completed).await;
    }

    async fn end_as(&self, chat: &ThreadId, outcome: TurnOutcome) {
        let turn = TurnId::new(TURN.to_owned());
        self.hub
            .write(chat.clone(), |write| {
                write.complete_turn(turn, outcome, TurnChanges::default(), None)
            })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(2)).await;
    }

    async fn changes(&self, chat: &ThreadId) -> ThreadChanges {
        let chat = chat.clone();
        let thread = self
            .store
            .call(move |store| store.provider_thread(&chat))
            .await
            .unwrap();
        changes_of(&self.store, &self.worktrees, &self.turns, &thread)
            .await
            .unwrap()
    }

    async fn shown(&self, chat: &ThreadId) -> Vec<(String, u64, u64, bool)> {
        self.changes(chat)
            .await
            .files
            .into_iter()
            .map(|file| (file.path, file.added, file.removed, file.shared))
            .collect()
    }

    async fn until_shown(&self, chat: &ThreadId, wanted: &[(String, u64, u64, bool)]) {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let shown = self.shown(chat).await;
            if shown == wanted {
                return;
            }
            assert!(tokio::time::Instant::now() < deadline, "{shown:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn write(&self, file: &str, text: &str) {
        std::fs::write(self.folder.join(file), text).unwrap();
    }
}

fn sole(path: &str, added: u64, removed: u64) -> (String, u64, u64, bool) {
    (path.to_owned(), added, removed, false)
}

fn shared(path: &str, added: u64, removed: u64) -> (String, u64, u64, bool) {
    (path.to_owned(), added, removed, true)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_chat_in_a_dirty_repository_changed_nothing() {
    let room = Room::in_a_repository().await;
    room.write("a.txt", &"dirty\n".repeat(160));
    room.write("untracked.txt", "the user's\n");
    let chat = room.chat().await;

    let untouched = room.changes(&chat).await;
    room.start(&chat).await;
    room.end(&chat).await;
    let after_a_turn = room.changes(&chat).await;

    assert_eq!(
        untouched,
        ThreadChanges::none_since(ChangesBaseline::NoTurnYet)
    );
    assert!(matches!(
        after_a_turn.baseline,
        ChangesBaseline::Tree { .. }
    ));
    assert!(after_a_turn.files.is_empty());
    assert_eq!((after_a_turn.added(), after_a_turn.removed()), (0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_no_agent_step_named_shows_only_what_the_turn_changed_in_a_dirty_file() {
    let room = Room::in_a_repository().await;
    room.write("a.txt", "one\ntwo\nthree\nthe user's\n");
    let chat = room.chat().await;
    room.start(&chat).await;
    room.write("a.txt", "one\n2\nthree\nthe user's\nmore\n");
    room.write("made.txt", "x\ny\n");
    room.end(&chat).await;

    let changes = room.changes(&chat).await;

    let [dirty, made] = &changes.files[..] else {
        panic!("{changes:?}");
    };
    assert_eq!(
        (dirty.path.as_str(), &dirty.status),
        ("a.txt", &ChangedFileStatus::Modified)
    );
    assert_eq!((dirty.added, dirty.removed), (2, 1));
    assert!(dirty.diff.starts_with("diff --git a/a.txt b/a.txt\n"));
    assert!(dirty.diff.contains("-two\n+2\n") && dirty.diff.contains("+more\n"));
    assert!(!dirty.diff.contains("+the user's"), "{}", dirty.diff);
    assert_eq!(
        (made.path.as_str(), &made.status),
        ("made.txt", &ChangedFileStatus::Untracked)
    );
    assert!(made.diff.ends_with("+x\n+y\n"), "{}", made.diff);
    assert_eq!((changes.added(), changes.removed()), (4, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_an_agent_step_named_shows_before_the_turn_ends() {
    let room = Room::in_a_repository().await;
    let chat = room.chat().await;
    room.start(&chat).await;
    room.write("a.txt", "one\ntwo\n");
    room.edited(&chat, "a.txt").await;

    room.until_shown(&chat, &[sole("a.txt", 0, 1)]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_turn_keeps_what_it_changed_and_undone_work_is_not_a_change() {
    let room = Room::in_a_repository().await;
    let chat = room.chat().await;
    room.start(&chat).await;
    room.write("a.txt", "one\n");
    room.write("b.txt", "two\n");
    room.end_as(&chat, TurnOutcome::Interrupted).await;
    assert_eq!(
        room.shown(&chat).await,
        [sole("a.txt", 0, 2), sole("b.txt", 1, 1)]
    );

    room.start(&chat).await;
    room.write("b.txt", "one\n");
    room.end(&chat).await;

    assert_eq!(room.shown(&chat).await, [sole("a.txt", 0, 2)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn snapshots_leave_every_file_of_the_users_git_folder_as_it_was() {
    let room = Room::in_a_repository().await;
    git(&room.folder, &["config", "core.splitIndex", "true"]);
    room.write("b.txt", "staged\n");
    git(&room.folder, &["add", "b.txt"]);
    room.write("b.txt", "staged, then edited\n");
    let git_folder = room.folder.join(".git");
    let before = contents_of(&git_folder);
    let chat = room.chat().await;
    room.start(&chat).await;
    room.write("a.txt", "rewritten\n");
    room.write("made.txt", "new\n");
    room.edited(&chat, "a.txt").await;
    room.end(&chat).await;

    let shown = room.shown(&chat).await;

    assert_eq!(shown, [sole("a.txt", 1, 3), sole("made.txt", 1, 0)]);
    let after = contents_of(&git_folder);
    assert_eq!(
        after.keys().collect::<Vec<_>>(),
        before.keys().collect::<Vec<_>>()
    );
    assert!(after == before, "a file in .git changed");
}

#[tokio::test(flavor = "multi_thread")]
async fn work_a_chat_commits_stays_its_change() {
    let room = Room::in_a_repository().await;
    let chat = room.chat().await;
    room.start(&chat).await;
    room.write("made.txt", "new\n");
    git(&room.folder, &["add", "made.txt"]);
    git(&room.folder, &["commit", "--quiet", "--message", "work"]);
    room.end(&chat).await;

    let changes = room.changes(&chat).await;

    assert_eq!(changes.files.len(), 1, "{changes:?}");
    assert_eq!(changes.files[0].status, ChangedFileStatus::Added);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_moved_file_names_where_it_came_from_and_a_deleted_one_says_so() {
    let room = Room::in_a_repository().await;
    let chat = room.chat().await;
    room.start(&chat).await;
    std::fs::rename(room.folder.join("a.txt"), room.folder.join("né w.txt")).unwrap();
    std::fs::remove_file(room.folder.join("b.txt")).unwrap();
    room.end(&chat).await;

    let changes = room.changes(&chat).await;

    let shown: Vec<_> = changes
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.status.clone(), file.removed))
        .collect();
    let from = "a.txt".to_owned();
    assert_eq!(
        shown,
        [
            ("b.txt", ChangedFileStatus::Deleted, 1),
            ("né w.txt", ChangedFileStatus::Renamed { from }, 0),
        ]
    );
    assert!(changes.files[1].diff.contains("rename from a.txt"));
}

#[tokio::test(flavor = "multi_thread")]
async fn chats_side_by_side_keep_their_own_edits_and_share_what_neither_named() {
    let room = Room::in_a_repository().await;
    let (one, two) = (room.chat().await, room.chat().await);
    room.start(&one).await;
    room.start(&two).await;
    room.write("a.txt", "by one\n");
    room.edited(&one, "a.txt").await;
    room.write("b.txt", "by two\n");
    room.edited(&two, "b.txt").await;
    room.write("script.txt", "by a script\n");
    room.end(&one).await;
    room.end(&two).await;

    assert_eq!(
        room.shown(&one).await,
        [sole("a.txt", 1, 3), shared("script.txt", 1, 0)]
    );
    assert_eq!(
        room.shown(&two).await,
        [sole("b.txt", 1, 1), shared("script.txt", 1, 0)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_two_chats_edited_side_by_side_is_shared_by_both() {
    let room = Room::in_a_repository().await;
    let (one, two) = (room.chat().await, room.chat().await);
    room.start(&one).await;
    room.start(&two).await;
    room.write("a.txt", "by one\n");
    room.edited(&one, "a.txt").await;
    room.write("a.txt", "by one\nby two\n");
    room.edited(&two, "a.txt").await;
    room.end(&one).await;
    room.end(&two).await;

    assert_eq!(room.shown(&one).await, [shared("a.txt", 2, 3)]);
    assert_eq!(room.shown(&two).await, [shared("a.txt", 2, 3)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_later_chat_shares_a_file_with_the_earlier_one_but_shows_only_its_own_lines() {
    let room = Room::in_a_repository().await;
    let (earlier, later) = (room.chat().await, room.chat().await);
    room.start(&earlier).await;
    room.write("b.txt", "one\nearlier\n");
    room.end(&earlier).await;
    assert_eq!(room.shown(&earlier).await, [sole("b.txt", 1, 0)]);

    room.start(&later).await;
    room.write("b.txt", "one\nearlier\nlater\n");
    room.end(&later).await;

    assert_eq!(room.shown(&later).await, [sole("b.txt", 1, 0)]);
    assert_eq!(room.shown(&earlier).await, [shared("b.txt", 2, 0)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_first_touched_in_a_later_turn_starts_as_it_was_before_that_turn() {
    let room = Room::in_a_repository().await;
    let chat = room.chat().await;
    room.start(&chat).await;
    room.write("a.txt", "one\ntwo\n");
    room.end(&chat).await;
    room.shown(&chat).await;
    room.write("b.txt", "one\nthe user's\n");

    room.start(&chat).await;
    room.write("b.txt", "one\nthe user's\nthe agent's\n");
    room.end(&chat).await;

    assert_eq!(
        room.shown(&chat).await,
        [sole("a.txt", 0, 1), sole("b.txt", 1, 0)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_is_credited_for_its_helpers_even_after_its_own_turn_ended() {
    let room = Room::in_a_repository().await;
    let chat = room.chat().await;
    let helper = room.helper_of(&chat).await;
    room.start(&chat).await;
    room.start(&helper).await;
    room.end(&chat).await;
    room.write("a.txt", "one\n");
    room.end(&helper).await;
    assert_eq!(room.shown(&helper).await, [sole("a.txt", 0, 2)]);
    assert_eq!(room.shown(&chat).await, [sole("a.txt", 0, 2)]);

    room.write("b.txt", "one\nby a helper inside the agent\n");
    room.helper_edited(&chat, "b.txt").await;

    room.until_shown(&chat, &[sole("a.txt", 0, 2), sole("b.txt", 1, 0)])
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_huge_untracked_file_is_left_out_and_never_shown_as_deleted() {
    const MEBIBYTE: usize = 1024 * 1024;
    let room = Room::in_a_repository().await;
    room.write("grows.log", "small\n");
    let chat = room.chat().await;
    room.start(&chat).await;
    room.write("grows.log", &"x".repeat(5 * MEBIBYTE));
    room.write("huge.bin", &"x".repeat(5 * MEBIBYTE));
    room.write("made.txt", "new\n");
    room.end(&chat).await;

    assert_eq!(room.shown(&chat).await, [sole("made.txt", 1, 0)]);
    let own_objects = contents_of(&room.folder.with_file_name("kratos").join("git-objects"));
    assert!(own_objects.len() > 1, "the snapshots went elsewhere");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_without_commits_is_tracked_even_with_an_empty_one_inside() {
    let room = Room::prepared(|folder| {
        git(folder, &["init", "--quiet"]);
        std::fs::create_dir(folder.join("nested")).unwrap();
        git(&folder.join("nested"), &["init", "--quiet"]);
        std::fs::write(folder.join("nested").join("n.txt"), "n\n").unwrap();
        std::fs::write(folder.join("old.txt"), "old\n").unwrap();
    })
    .await;
    let chat = room.chat().await;
    room.start(&chat).await;
    room.write("made.txt", "new\n");
    room.end(&chat).await;

    assert_eq!(room.shown(&chat).await, [sole("made.txt", 1, 0)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_outside_git_says_its_changes_are_unavailable() {
    let room = Room::prepared(|_| ()).await;
    let chat = room.chat().await;
    room.start(&chat).await;
    room.write("made.txt", "new\n");
    room.edited(&chat, "made.txt").await;
    room.end(&chat).await;

    assert_eq!(
        room.changes(&chat).await,
        ThreadChanges::none_since(ChangesBaseline::Unavailable)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_in_a_subfolder_names_its_files_from_that_folder() {
    let room = Room::prepared(|folder| {
        let top = folder.parent().unwrap();
        git(top, &["init", "--quiet"]);
        std::fs::write(top.join(".gitignore"), "/kratos/\n").unwrap();
        std::fs::write(folder.join("inside.txt"), "one\n").unwrap();
        git(top, &["add", "."]);
        git(top, &["commit", "--quiet", "--message", "first"]);
    })
    .await;
    let chat = room.chat().await;
    room.start(&chat).await;
    room.write("inside.txt", "two\n");
    std::fs::write(room.folder.with_file_name("outside.txt"), "x\n").unwrap();
    room.end(&chat).await;

    assert_eq!(room.shown(&chat).await, [sole("inside.txt", 1, 1)]);
}
