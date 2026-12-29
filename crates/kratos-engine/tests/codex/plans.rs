use std::path::Path;

use kratos_protocol::{
    AgentItem, CreateThread, MessageOrigin, Permission, Provider, RequiredText, ThreadEventBody,
    ThreadId, ThreadSettings,
};
use kratos_store::{NewPlace, NewThread, Store};
use serde_json::json;
use tempfile::TempDir;

use crate::common::create_thread;
use crate::harness::{Harness, Options};

fn planning(permission: Permission) -> ThreadSettings {
    ThreadSettings {
        permission,
        plan_mode: true,
        ..ThreadSettings::default()
    }
}

fn a_side_chat_in(root: &Path, settings: ThreadSettings) -> ThreadId {
    let folder = root.join("project");
    std::fs::create_dir_all(&folder).unwrap();
    let mut store = Store::open(&root.join("kratos")).unwrap();
    let parent = create_thread(&mut store, &folder, "codex", ThreadSettings::default());
    let request = CreateThread {
        workspace_id: store.thread_details(&parent).unwrap().thread.workspace_id,
        title: RequiredText::new("a question").unwrap(),
        provider: Provider::Codex,
        settings: Some(settings),
        place: None,
    };
    let place = NewPlace::ProjectFolder {
        folder: folder.to_string_lossy().into_owned(),
    };
    store
        .insert_thread(&NewThread::SideChatOf(&parent), &request, &place)
        .unwrap()
        .id
}

async fn finish_with_a_plan(permission: Permission) -> Harness {
    let harness = Harness::start(Options {
        settings: planning(permission),
        ..Options::default()
    })
    .await;
    finish_the_plan_of(harness).await
}

async fn finish_the_plan_of(mut harness: Harness) -> Harness {
    harness.running_turn("a", "turn-1").await;
    harness
        .emit(
            "item/completed",
            json!({ "threadId": "thread-A", "turnId": "turn-1", "completedAtMs": 0,
                    "item": { "type": "plan", "id": "plan-1", "text": "1. Split the pane" } }),
        )
        .await;
    let plan = harness
        .wait_for(|event| matches!(event, ThreadEventBody::ItemCompleted { .. }))
        .await;
    assert!(
        matches!(plan, ThreadEventBody::ItemCompleted { item: AgentItem::Plan { ref text, .. }, .. } if text == "1. Split the pane"),
        "{plan:?}"
    );
    harness.complete("thread-A", "turn-1", "completed").await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    harness
}

#[tokio::test]
async fn a_codex_plan_starts_by_itself_unless_the_thread_asks_first() {
    let mut started = finish_with_a_plan(Permission::ApproveForMe).await;
    started
        .wait_for(|event| {
            matches!(
                event,
                ThreadEventBody::MessageQueued {
                    origin: MessageOrigin::FinishedPlan,
                    ..
                }
            )
        })
        .await;
    assert!(!started.details().await.settings.plan_mode);

    let waiting = finish_with_a_plan(Permission::AskMe).await;
    waiting.send("b", "a note").await;
    assert!(waiting.details().await.settings.plan_mode);
}

#[tokio::test]
async fn a_side_chat_never_builds_even_when_nothing_asks() {
    let root = TempDir::new().unwrap();
    let settings = planning(Permission::FullAccess);
    let side_chat = a_side_chat_in(root.path(), settings.clone());
    let options = Options {
        settings,
        ..Options::default()
    };
    let harness = Harness::start_in(root, options, Some(side_chat)).await;
    let answered = finish_the_plan_of(harness).await;
    answered.send("b", "a note").await;
    assert!(answered.details().await.settings.plan_mode);
}
