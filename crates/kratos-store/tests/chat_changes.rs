use kratos_protocol::{HelperKind, HelperOf, ThreadId, Timestamp, WorkspaceId};
use kratos_store::{ChatBaseline, ChatFile, NewPlace, NewThread, Store, TouchedFiles};
use serde_json::json;
use tempfile::TempDir;

fn at(second: u32) -> Timestamp {
    Timestamp::try_from(format!("2030-01-01T00:00:{second:02}.000Z")).unwrap()
}

fn store_in(home: &TempDir) -> (Store, WorkspaceId) {
    let store = Store::open(home.path()).unwrap();
    let request = serde_json::from_value(json!({ "name": "repo", "path": "/repo" })).unwrap();
    let workspace = store.create_workspace(&request).unwrap();
    (store, workspace.id)
}

fn chat(store: &mut Store, workspace: &WorkspaceId, kind: &NewThread<'_>) -> ThreadId {
    let request = serde_json::from_value(
        json!({ "workspaceId": workspace, "title": "chat", "provider": "codex" }),
    )
    .unwrap();
    let place = NewPlace::ProjectFolder {
        folder: "/repo".to_owned(),
    };
    store.insert_thread(kind, &request, &place).unwrap().id
}

fn touch(store: &mut Store, chat: &ThreadId, tree: &str, before: u32, touched: u32) {
    let touched = TouchedFiles {
        before_tree: tree.to_owned(),
        before_at: at(before),
        touched_at: at(touched),
        files: vec![("/repo/a.rs".to_owned(), false)],
    };
    store
        .touch_chat_files(std::slice::from_ref(chat), &touched)
        .unwrap();
}

fn only_file(store: &Store, chat: &ThreadId) -> ChatFile {
    let mut files = store.chat_files(chat).unwrap();
    assert_eq!(files.len(), 1);
    files.remove(0)
}

#[test]
fn a_chat_keeps_its_first_tree_and_its_latest_and_a_failed_copy_loses_neither() {
    let home = TempDir::new().unwrap();
    let (mut store, workspace) = store_in(&home);
    let chat = chat(&mut store, &workspace, &NewThread::OnItsOwn);
    assert_eq!(store.chat_baseline(&chat).unwrap(), None);

    store.begin_chat_turn(&chat, None, &at(1)).unwrap();
    assert_eq!(
        store.chat_baseline(&chat).unwrap(),
        Some(ChatBaseline::Unavailable)
    );
    for (tree, second) in [(Some("first"), 2), (Some("second"), 3), (None, 4)] {
        store.begin_chat_turn(&chat, tree, &at(second)).unwrap();
    }

    assert_eq!(
        store.chat_baseline(&chat).unwrap(),
        Some(ChatBaseline::Trees {
            first: "first".to_owned(),
            latest: "second".to_owned(),
            latest_at: at(3),
        })
    );
}

#[test]
fn a_file_keeps_the_earliest_tree_from_before_it_was_touched() {
    let home = TempDir::new().unwrap();
    let (mut store, workspace) = store_in(&home);
    let chat = chat(&mut store, &workspace, &NewThread::OnItsOwn);

    for (tree, before) in [("second", 5), ("first", 1), ("third", 8)] {
        touch(&mut store, &chat, tree, before, before + 1);
    }

    assert_eq!(only_file(&store, &chat).before_tree, "first");
}

#[test]
fn a_file_is_shared_once_an_unrelated_chat_touches_it_after_this_chat_began_with_it() {
    let home = TempDir::new().unwrap();
    let (mut store, workspace) = store_in(&home);
    let first = chat(&mut store, &workspace, &NewThread::OnItsOwn);
    let second = chat(&mut store, &workspace, &NewThread::OnItsOwn);
    let role = HelperOf {
        parent: first.clone(),
        kind: HelperKind::Builder,
    };
    let helper = chat(&mut store, &workspace, &NewThread::HelperOf(&role));
    touch(&mut store, &first, "one", 1, 2);
    touch(&mut store, &helper, "two", 3, 4);
    assert!(!only_file(&store, &first).is_shared);

    touch(&mut store, &second, "three", 5, 6);

    assert!(only_file(&store, &first).is_shared);
    assert!(only_file(&store, &helper).is_shared);
    assert!(!only_file(&store, &second).is_shared);
    assert_eq!(store.with_parents(&helper).unwrap(), [helper, first]);
}
