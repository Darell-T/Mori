pub(crate) mod judge;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kratos_protocol::{
    AgentItem, FileChangeKind, ItemStatus, Permission, ProjectTests, RunTestsWhen, TestCommand,
    TestProof, ThreadEvent, ThreadEventBody, ThreadId, TurnId, TurnOutcome, VanishedTests,
    WorkProof, WorkspaceId,
};
use kratos_store::{ProviderThread, StoreError};
use kratos_test_runs::{find_test_command, same_command, vanished_tests};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::crews::{ThreadKind, thread_kind};
use crate::hub::Hub;
use crate::store_thread::StoreThread;
use crate::test_runs::TestRuns;
use crate::worktrees::{Snapshot, Worktrees};
use judge::{Freshness, JudgedRun, ObservedRun, deciding_run, needs_no_test, observe, proof_of};

#[derive(Clone)]
pub(crate) struct WorkProofs {
    pub(crate) hub: Hub,
    pub(crate) store: StoreThread,
    pub(crate) worktrees: Arc<Worktrees>,
    pub(crate) test_runs: TestRuns,
    pub(crate) finished: mpsc::UnboundedSender<FinishedWork>,
}

#[derive(Clone)]
pub(crate) struct FinishedWork {
    pub(crate) thread_id: ThreadId,
    pub(crate) turn_id: TurnId,
    pub(crate) files: Vec<String>,
    pub(crate) snapshots: Option<TurnSnapshots>,
}

#[derive(Clone)]
pub(crate) struct TurnSnapshots {
    pub(crate) before: Snapshot,
    pub(crate) at_end: Snapshot,
}

struct WatchedTurn {
    thread: ProviderThread,
    turn_id: TurnId,
    folder: PathBuf,
    before: Option<Snapshot>,
    project: ProjectTests,
    runs: Vec<WatchedRun>,
    edited: Vec<String>,
}

struct WatchedRun {
    observed: ObservedRun,
    snapshot_after_test: Option<Snapshot>,
    edited_since: Vec<String>,
}

impl WorkProofs {
    #[must_use = "watching stops when this is dropped"]
    pub(crate) fn watch(self) -> JoinSet<()> {
        let mut events = self.hub.listen_to_every_thread();
        let mut watching = JoinSet::new();
        watching.spawn(async move {
            let mut following = JoinSet::new();
            let mut turns: HashMap<ThreadId, mpsc::UnboundedSender<ThreadEventBody>> =
                HashMap::new();
            while let Some(ThreadEvent {
                thread_id, event, ..
            }) = events.recv().await
            {
                match event {
                    ThreadEventBody::TurnStarted { turn_id, .. } => {
                        let (turn, steps) = mpsc::unbounded_channel();
                        turns.insert(thread_id.clone(), turn);
                        let proofs = self.clone();
                        while following.try_join_next().is_some() {}
                        following.spawn(async move {
                            if let Err(error) =
                                proofs.follow(thread_id.clone(), turn_id, steps).await
                            {
                                eprintln!(
                                    "Kratos could not check thread {thread_id}'s work: {error}"
                                );
                            }
                        });
                    }
                    ThreadEventBody::ItemCompleted { .. } => {
                        if let Some(turn) = turns.get(&thread_id) {
                            let _ = turn.send(event);
                        }
                    }
                    ThreadEventBody::TurnCompleted { .. } => {
                        if let Some(turn) = turns.remove(&thread_id) {
                            let _ = turn.send(event);
                        }
                    }
                    _ => {}
                }
            }
        });
        watching
    }

    async fn follow(
        &self,
        thread_id: ThreadId,
        turn_id: TurnId,
        mut steps: mpsc::UnboundedReceiver<ThreadEventBody>,
    ) -> Result<(), StoreError> {
        if thread_kind(&self.store, &thread_id).await? != ThreadKind::Normal {
            return Ok(());
        }
        let mut turn = self.begin(thread_id, turn_id).await?;
        while let Some(step) = steps.recv().await {
            match step {
                ThreadEventBody::ItemCompleted { item, .. } => self.take(&mut turn, &item).await,
                ThreadEventBody::TurnCompleted {
                    outcome: TurnOutcome::Completed,
                    ..
                } => return self.finish(turn).await,
                _ => return Ok(()),
            }
        }
        Ok(())
    }

    async fn begin(&self, thread_id: ThreadId, turn_id: TurnId) -> Result<WatchedTurn, StoreError> {
        let (thread, project) = self.load(thread_id).await?;
        let folder = PathBuf::from(&thread.folder);
        let before = self.worktrees.snapshot(&folder).await.ok();
        Ok(WatchedTurn {
            thread,
            turn_id,
            folder,
            before,
            project,
            runs: Vec::new(),
            edited: Vec::new(),
        })
    }

    async fn take(&self, turn: &mut WatchedTurn, item: &AgentItem) {
        for path in edited_files(item, &turn.folder) {
            for run in &mut turn.runs {
                add(&mut run.edited_since, &path);
            }
            add(&mut turn.edited, &path);
        }
        if ran_elsewhere(item, &turn.folder) {
            return;
        }
        if let Some(observed) = observe(item, turn.project.test_command.command()) {
            let snapshot_after_test = self.snapshot_of(turn).await;
            turn.runs.push(WatchedRun {
                observed,
                snapshot_after_test,
                edited_since: Vec::new(),
            });
        }
    }

    async fn snapshot_of(&self, turn: &WatchedTurn) -> Option<Snapshot> {
        turn.before.as_ref()?;
        self.worktrees.snapshot(&turn.folder).await.ok()
    }

    async fn finish(&self, turn: WatchedTurn) -> Result<(), StoreError> {
        let at_end = self.snapshot_of(&turn).await;
        let files = self
            .between(&turn, turn.before.as_ref(), at_end.as_ref())
            .await
            .unwrap_or_else(|| turn.edited.clone());
        let work = FinishedWork {
            thread_id: turn.thread.thread.id.clone(),
            turn_id: turn.turn_id.clone(),
            files: files.clone(),
            snapshots: turn
                .before
                .clone()
                .zip(at_end.clone())
                .map(|(before, at_end)| TurnSnapshots { before, at_end }),
        };
        let proven = self.prove(turn, files, at_end).await;
        let _ = self.finished.send(work);
        proven
    }

    async fn prove(
        &self,
        turn: WatchedTurn,
        files: Vec<String>,
        at_end: Option<Snapshot>,
    ) -> Result<(), StoreError> {
        let decided = deciding_run(self.judged_runs(&turn, &files, at_end.as_ref()).await);
        if decided.is_none() && needs_no_test(&files) {
            return Ok(());
        }
        let vanished = self.vanished(&turn, at_end.as_ref()).await;
        let (thread, project) = self.load(turn.thread.thread.id.clone()).await?;
        let (tests, changed_since_test) = match decided {
            Some(run) => (proof_of(&run), run.freshness.into_changed_files()),
            None => (not_run(&project.test_command), Vec::new()),
        };
        let proof = WorkProof {
            turn_id: turn.turn_id,
            files,
            changed_since_test,
            tests,
            vanished,
        };
        let had_full_access = has_full_access(&turn.thread) && has_full_access(&thread);
        let runs_itself = had_full_access && wants_automatic_run(&project, &proof);
        self.hub
            .append(
                thread.thread.id.clone(),
                ThreadEventBody::WorkProven { proof },
            )
            .await?;
        if runs_itself {
            self.test_runs.run_after_work(&thread).await;
        }
        Ok(())
    }

    async fn judged_runs(
        &self,
        turn: &WatchedTurn,
        files: &[String],
        at_end: Option<&Snapshot>,
    ) -> Vec<JudgedRun> {
        let mut judged = Vec::new();
        for run in &turn.runs {
            let mut changed: Vec<String> = run
                .edited_since
                .iter()
                .filter(|path| files.contains(path))
                .cloned()
                .collect();
            let by_git = self
                .between(turn, run.snapshot_after_test.as_ref(), at_end)
                .await;
            let freshness = match by_git {
                None if changed.is_empty() => Freshness::Unknown,
                by_git => {
                    for path in by_git.unwrap_or_default() {
                        add(&mut changed, &path);
                    }
                    Freshness::new(Some(changed))
                }
            };
            judged.push(JudgedRun {
                observed: run.observed.clone(),
                freshness,
            });
        }
        judged
    }

    async fn load(
        &self,
        thread_id: ThreadId,
    ) -> Result<(ProviderThread, ProjectTests), StoreError> {
        let thread = self
            .store
            .call(move |store| store.provider_thread(&thread_id))
            .await?;
        let folder = Path::new(&thread.folder);
        let project = project_tests(&self.store, &thread.thread.workspace_id, folder).await?;
        Ok((thread, project))
    }

    async fn between(
        &self,
        turn: &WatchedTurn,
        before: Option<&Snapshot>,
        after: Option<&Snapshot>,
    ) -> Option<Vec<String>> {
        let (before, after) = before.zip(after)?;
        self.worktrees
            .files_between(&turn.folder, before, after)
            .await
            .ok()
    }

    async fn vanished(&self, turn: &WatchedTurn, at_end: Option<&Snapshot>) -> VanishedTests {
        let Some((before, at_end)) = turn.before.as_ref().zip(at_end) else {
            return VanishedTests::default();
        };
        match self
            .worktrees
            .patch_between(&turn.folder, before, at_end)
            .await
        {
            Ok(patch) => vanished_tests(&patch),
            Err(_) => VanishedTests::default(),
        }
    }
}

pub(crate) async fn project_tests(
    store: &StoreThread,
    workspace_id: &WorkspaceId,
    folder: &Path,
) -> Result<ProjectTests, StoreError> {
    let lookup = workspace_id.clone();
    let saved = store
        .call(move |store| store.project_tests(&lookup))
        .await?;
    let test_command = match saved.test_command {
        Some(command) => TestCommand::User { command },
        None => found_in(folder.to_path_buf()).await,
    };
    Ok(ProjectTests {
        workspace_id: workspace_id.clone(),
        test_command,
        run_when: saved.run_when,
    })
}

async fn found_in(folder: PathBuf) -> TestCommand {
    let found = tokio::task::spawn_blocking(move || find_test_command(&folder))
        .await
        .ok()
        .flatten();
    match found.and_then(|command| kratos_protocol::RequiredText::new(&command)) {
        Some(command) => TestCommand::Project { command },
        None => TestCommand::Unknown,
    }
}

fn not_run(command: &TestCommand) -> TestProof {
    match command.command() {
        Some(command) => TestProof::NotRun {
            command: command.to_owned(),
        },
        None => TestProof::NoneInProject,
    }
}

fn has_full_access(thread: &ProviderThread) -> bool {
    thread.settings.permission == Permission::FullAccess && !thread.settings.plan_mode
}

fn wants_automatic_run(project: &ProjectTests, proof: &WorkProof) -> bool {
    project.run_when == RunTestsWhen::FilesChanged
        && !proof.files.is_empty()
        && !already_passed(&proof.tests, &project.test_command)
}

fn already_passed(proof: &TestProof, wanted: &TestCommand) -> bool {
    match (proof, wanted.command()) {
        (TestProof::Passed { run }, Some(wanted)) => same_command(&run.command, wanted),
        _ => false,
    }
}

fn add(paths: &mut Vec<String>, path: &str) {
    if !paths.iter().any(|known| known == path) {
        paths.push(path.to_owned());
    }
}

fn edited_files(item: &AgentItem, folder: &Path) -> Vec<String> {
    let AgentItem::FileChanges {
        status: ItemStatus::Completed,
        changes,
        ..
    } = item
    else {
        return Vec::new();
    };
    changes
        .iter()
        .flat_map(|change| {
            let moved = match &change.kind {
                FileChangeKind::Update { move_path } => move_path.as_deref(),
                FileChangeKind::Add | FileChangeKind::Delete => None,
            };
            [Some(change.path.as_str()), moved]
        })
        .flatten()
        .filter_map(|path| inside(folder, path))
        .collect()
}

fn ran_elsewhere(item: &AgentItem, folder: &Path) -> bool {
    match item {
        AgentItem::Command { cwd: Some(cwd), .. } => {
            Path::new(cwd).is_absolute() && inside(folder, cwd).is_none()
        }
        _ => false,
    }
}

fn inside(folder: &Path, path: &str) -> Option<String> {
    let path = plain(path);
    if !Path::new(&path).is_absolute() {
        return Some(path);
    }
    let folder = plain(&folder.to_string_lossy());
    let is_inside = path
        .get(..folder.len())
        .is_some_and(|start| same_path(start, &folder));
    let rest = is_inside.then(|| &path[folder.len()..])?;
    if rest.is_empty() || rest.starts_with('/') {
        Some(rest.trim_start_matches('/').to_owned())
    } else {
        None
    }
}

fn plain(path: &str) -> String {
    let path = path.replace('\\', "/");
    path.strip_prefix("//?/")
        .unwrap_or(&path)
        .trim_end_matches('/')
        .to_owned()
}

fn same_path(left: &str, right: &str) -> bool {
    if cfg!(windows) {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_named_from_the_folder_it_is_in() {
        let folder = std::env::temp_dir().join("app");
        let file = folder.join("src").join("a.rs");
        assert_eq!(
            inside(&folder, &file.to_string_lossy()).as_deref(),
            Some("src/a.rs")
        );
        assert_eq!(inside(&folder, "src/a.rs").as_deref(), Some("src/a.rs"));
        let neighbour = std::env::temp_dir().join("app-copy").join("a.rs");
        assert_eq!(inside(&folder, &neighbour.to_string_lossy()), None);
    }
}
