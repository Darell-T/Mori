use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kratos_protocol::{ChangesBaseline, ThreadChanges, ThreadId, Timestamp};
use kratos_store::{ChatBaseline, ProviderThread, Store, StoreError, TouchedFiles};
use tokio::sync::watch;

use crate::store_thread::StoreThread;
use crate::work_proof::{inside, plain};
use crate::worktrees::{PlaceError, Snapshot, TouchedFile, Worktrees, file_key};

const RECORD_WAIT: Duration = Duration::from_secs(10);

pub(crate) struct Edits {
    thread_id: ThreadId,
    paths: Mutex<Vec<String>>,
}

impl Edits {
    pub(crate) fn add(&self, paths: Vec<String>) {
        self.paths().extend(paths);
    }

    fn files_in(&self, folder: &str) -> HashSet<String> {
        self.paths()
            .iter()
            .filter_map(|path| full_path(folder, path))
            .collect()
    }

    fn paths(&self) -> MutexGuard<'_, Vec<String>> {
        self.paths.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct RunningTurn {
    edits: Arc<Edits>,
    beside: Mutex<Vec<Arc<Edits>>>,
}

impl RunningTurn {
    fn beside(&self) -> MutexGuard<'_, Vec<Arc<Edits>>> {
        self.beside.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Clone, Default)]
pub struct RunningTurns(Arc<watch::Sender<Vec<Arc<RunningTurn>>>>);

#[must_use = "the turn counts as recorded once this is dropped"]
pub(crate) struct TurnWindow {
    turn: Arc<RunningTurn>,
    running: RunningTurns,
}

impl RunningTurns {
    pub(crate) fn begin(&self, thread_id: ThreadId) -> TurnWindow {
        let edits = Arc::new(Edits {
            thread_id,
            paths: Mutex::default(),
        });
        let turn = Arc::new(RunningTurn {
            edits: edits.clone(),
            beside: Mutex::default(),
        });
        self.0.send_modify(|running| {
            for other in running.iter() {
                other.beside().push(edits.clone());
                turn.beside().push(other.edits.clone());
            }
            running.push(turn.clone());
        });
        TurnWindow {
            turn,
            running: self.clone(),
        }
    }

    async fn until_recorded(&self, thread_id: &ThreadId) {
        let mut running = self.0.subscribe();
        let recorded = running.wait_for(|running| {
            !running
                .iter()
                .any(|turn| turn.edits.thread_id == *thread_id)
        });
        let _ = tokio::time::timeout(RECORD_WAIT, recorded).await;
    }
}

impl TurnWindow {
    pub(crate) fn edits(&self) -> Arc<Edits> {
        self.turn.edits.clone()
    }
}

impl Drop for TurnWindow {
    fn drop(&mut self) {
        self.running
            .0
            .send_modify(|running| running.retain(|turn| !Arc::ptr_eq(turn, &self.turn)));
    }
}

pub(crate) struct TurnStart<'a> {
    pub(crate) thread: &'a ProviderThread,
    pub(crate) before: &'a Snapshot,
    pub(crate) at: &'a Timestamp,
}

pub(crate) async fn record_edits(
    store: &StoreThread,
    start: &TurnStart<'_>,
    paths: &[String],
    at: &Timestamp,
) -> Result<(), StoreError> {
    let folder = &start.thread.folder;
    let files: Vec<(String, bool)> = paths
        .iter()
        .filter_map(|path| full_path(folder, path))
        .map(|file| (file, false))
        .collect();
    if files.is_empty() {
        return Ok(());
    }
    let (thread, touched) = (start.thread.clone(), start.touching(files, at));
    store
        .call(move |store| {
            let chats = chats_credited(store, &thread)?;
            store.touch_chat_files(&chats, &touched)
        })
        .await
}

pub(crate) async fn record_turn(
    store: &StoreThread,
    start: &TurnStart<'_>,
    window: &TurnWindow,
    changed: &[String],
    at: &Timestamp,
) -> Result<(), StoreError> {
    let folder = &start.thread.folder;
    let own = window.turn.edits.files_in(folder);
    let changed: Vec<String> = changed
        .iter()
        .filter_map(|path| full_path(folder, path))
        .collect();
    let beside = window.turn.beside().clone();
    let (thread, mut touched) = (start.thread.clone(), start.touching(Vec::new(), at));
    store
        .call(move |store| {
            let others = edits_of_other_chats(store, &thread, &beside)?;
            touched.files = credited(&own, changed, &others);
            let chats = chats_credited(store, &thread)?;
            store.touch_chat_files(&chats, &touched)
        })
        .await
}

impl TurnStart<'_> {
    fn touching(&self, files: Vec<(String, bool)>, at: &Timestamp) -> TouchedFiles {
        TouchedFiles {
            before_tree: self.before.tree().to_owned(),
            before_at: self.at.clone(),
            touched_at: at.clone(),
            files,
        }
    }
}

pub(crate) async fn record_late_edits(
    store: &StoreThread,
    thread_id: ThreadId,
    helper: ThreadId,
    paths: Vec<String>,
    at: Timestamp,
) -> Result<(), StoreError> {
    store
        .call(move |store| {
            let has_own_turns = store.helper_of(&helper)?.is_some();
            let baseline = store.chat_baseline(&thread_id)?;
            let (
                false,
                Some(ChatBaseline::Trees {
                    latest, latest_at, ..
                }),
            ) = (has_own_turns, baseline)
            else {
                return Ok(());
            };
            let thread = store.provider_thread(&thread_id)?;
            let touched = TouchedFiles {
                before_tree: latest,
                before_at: latest_at,
                touched_at: at,
                files: paths
                    .iter()
                    .filter_map(|path| full_path(&thread.folder, path))
                    .map(|file| (file, false))
                    .collect(),
            };
            let chats = chats_credited(store, &thread)?;
            store.touch_chat_files(&chats, &touched)
        })
        .await
}

fn chats_credited(store: &Store, thread: &ProviderThread) -> Result<Vec<ThreadId>, StoreError> {
    let folder = folder_key(&thread.folder);
    let mut chats = Vec::new();
    for chat in store.with_parents(&thread.thread.id)? {
        if folder_key(&store.provider_thread(&chat)?.folder) == folder {
            chats.push(chat);
        }
    }
    Ok(chats)
}

fn edits_of_other_chats(
    store: &Store,
    thread: &ProviderThread,
    beside: &[Arc<Edits>],
) -> Result<Vec<HashSet<String>>, StoreError> {
    let mut others = Vec::new();
    for edits in beside {
        if store.work_together(&thread.thread.id, &edits.thread_id)? {
            continue;
        }
        let folder = store.provider_thread(&edits.thread_id)?.folder;
        if share_files(&thread.folder, &folder) {
            others.push(edits.files_in(&folder));
        }
    }
    Ok(others)
}

fn credited(
    own: &HashSet<String>,
    changed: Vec<String>,
    others: &[HashSet<String>],
) -> Vec<(String, bool)> {
    let by_another = |file: &String| others.iter().any(|edits| edits.contains(file));
    let unexplained = changed
        .into_iter()
        .filter(|file| !own.contains(file) && !by_another(file))
        .map(|file| (file, !others.is_empty()));
    own.iter()
        .map(|file| (file.clone(), by_another(file)))
        .chain(unexplained)
        .collect()
}

fn full_path(folder: &str, path: &str) -> Option<String> {
    let inner = inside(Path::new(folder), path).filter(|inner| !inner.is_empty())?;
    Some(format!("{}{}", folder_key(folder), file_key(&inner)))
}

fn folder_key(folder: &str) -> String {
    file_key(&format!("{}/", plain(folder)))
}

fn share_files(one: &str, other: &str) -> bool {
    let (one, other) = (folder_key(one), folder_key(other));
    one.starts_with(&other) || other.starts_with(&one)
}

pub(crate) async fn changes_of(
    store: &StoreThread,
    worktrees: &Worktrees,
    turns: &RunningTurns,
    thread: &ProviderThread,
) -> Result<ThreadChanges, PlaceError> {
    let thread_id = thread.thread.id.clone();
    if thread.lifecycle.running_turn().is_none() {
        turns.until_recorded(&thread_id).await;
    }
    let (baseline, files) = store
        .call(move |store| {
            let baseline = store.chat_baseline(&thread_id)?;
            Ok::<_, StoreError>((baseline, store.chat_files(&thread_id)?))
        })
        .await?;
    let baseline = match baseline {
        None => ChangesBaseline::NoTurnYet,
        Some(ChatBaseline::Unavailable) => ChangesBaseline::Unavailable,
        Some(ChatBaseline::Trees { first, .. }) => ChangesBaseline::Tree { tree: first },
    };
    let folder = folder_key(&thread.folder);
    let touched: HashMap<String, TouchedFile> = files
        .into_iter()
        .filter_map(|touched| {
            let path = touched.file.strip_prefix(&folder)?.to_owned();
            let file = TouchedFile {
                before: Snapshot::of_tree(touched.before_tree),
                is_shared: touched.is_shared,
            };
            Some((path, file))
        })
        .collect();
    if touched.is_empty() {
        return Ok(ThreadChanges::none_since(baseline));
    }
    let changes = worktrees
        .changes_to(Path::new(&thread.folder), &touched)
        .await?;
    Ok(ThreadChanges {
        baseline,
        files: changes.files,
        truncated: changes.is_cut,
    })
}

#[cfg(test)]
mod tests;
