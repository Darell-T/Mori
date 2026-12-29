use std::time::Duration;

use kratos_protocol::{
    AgentItem, CommandPurpose, EditActivity, LiveUpdate, ReplySoFar, ThreadEventBody, TurnChanges,
};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::harness::{Harness, Options, WAIT};

const THREAD: &str = "thread-A";

async fn next_live(updates: &mut broadcast::Receiver<LiveUpdate>) -> LiveUpdate {
    tokio::time::timeout(WAIT, updates.recv())
        .await
        .expect("a live update arrives")
        .unwrap()
}

fn delta(text: &str) -> Value {
    json!({ "threadId": THREAD, "turnId": "turn-1", "itemId": "reply-1", "delta": text })
}

fn completed(item: Value) -> Value {
    json!({ "threadId": THREAD, "turnId": "turn-1", "completedAtMs": 0, "item": item })
}

fn command_item(id: &str) -> Value {
    json!({ "type": "commandExecution", "id": id, "command": "cargo test", "commandActions": [],
            "cwd": "/work", "status": "completed", "exitCode": 0, "aggregatedOutput": "ok" })
}

fn patch_item(id: &str, path: &str) -> Value {
    json!({ "type": "fileChange", "id": id, "status": "completed",
            "changes": [{ "path": path, "kind": { "type": "update" }, "diff": "+x" }] })
}

#[tokio::test]
async fn reply_text_streams_live_and_a_late_watcher_gets_it_whole() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    let (_, mut early) = harness.hub.watch_live(&harness.thread_id);

    harness
        .emit("item/agentMessage/delta", delta("Hello"))
        .await;
    harness
        .emit("item/agentMessage/delta", delta(" world"))
        .await;

    for expected in ["Hello", " world"] {
        let update = next_live(&mut early).await;
        assert!(
            matches!(update, LiveUpdate::ReplyDelta { ref delta, .. } if delta == expected),
            "{update:?}"
        );
    }
    let (snapshot, _) = harness.hub.watch_live(&harness.thread_id);
    let Some(LiveUpdate::Snapshot { replies, .. }) = snapshot else {
        panic!("a running turn's reply comes as a snapshot: {snapshot:?}");
    };
    assert_eq!(
        replies,
        [ReplySoFar {
            item_id: "reply-1".into(),
            text: "Hello world".into()
        }]
    );

    harness.complete(THREAD, "turn-1", "completed").await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    assert!(
        harness.hub.watch_live(&harness.thread_id).0.is_none(),
        "the log holds the reply now"
    );
}

#[tokio::test]
async fn finished_items_are_logged_and_the_turn_reports_what_it_changed() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;

    harness
        .emit(
            "item/completed",
            completed(patch_item("patch-1", "src/a.rs")),
        )
        .await;
    harness
        .emit("item/completed", completed(command_item("cmd-1")))
        .await;
    harness
        .emit(
            "item/completed",
            completed(patch_item("patch-2", "src/b.rs")),
        )
        .await;
    harness
        .emit(
            "item/completed",
            completed(json!({ "type": "agentMessage", "id": "reply-1", "text": "Done." })),
        )
        .await;
    harness.complete(THREAD, "turn-1", "completed").await;

    let mut items = Vec::new();
    let changes = loop {
        match harness.next_event().await.event {
            ThreadEventBody::ItemCompleted { item, .. } => items.push(item),
            ThreadEventBody::TurnCompleted { changes, .. } => break changes,
            _ => {}
        }
    };
    assert_eq!(items.len(), 4);
    assert!(matches!(&items[3], AgentItem::Message { text, .. } if text == "Done."));
    assert_eq!(
        changes,
        TurnChanges {
            files: vec!["src/a.rs".into(), "src/b.rs".into()],
            activity: EditActivity::EditedAfterCommand,
        }
    );
}

#[tokio::test]
async fn a_provider_error_is_logged_against_its_turn() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;

    harness
        .emit(
            "error",
            json!({ "threadId": THREAD, "turnId": "turn-1", "willRetry": true,
                    "error": { "message": "stream disconnected" } }),
        )
        .await;

    let error = harness
        .wait_for(|event| matches!(event, ThreadEventBody::ProviderError { .. }))
        .await;
    assert!(matches!(
        error,
        ThreadEventBody::ProviderError { ref message, will_retry: true, .. } if message == "stream disconnected"
    ));
}

#[tokio::test]
async fn context_use_reaches_watchers_live_and_the_log_at_the_turn_s_end() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    let (_, mut updates) = harness.hub.watch_live(&harness.thread_id);
    let breakdown = json!({ "cachedInputTokens": 10, "inputTokens": 100, "outputTokens": 20,
                            "reasoningOutputTokens": 5, "totalTokens": 120 });

    harness
        .emit(
            "thread/tokenUsage/updated",
            json!({ "threadId": THREAD, "turnId": "turn-1",
                    "tokenUsage": { "last": breakdown, "total": breakdown, "modelContextWindow": 200000 } }),
        )
        .await;
    let live = next_live(&mut updates).await;
    assert!(
        matches!(live, LiveUpdate::Context { ref usage, .. } if usage.context_window == Some(200_000))
    );
    harness.complete(THREAD, "turn-1", "completed").await;

    let ended = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    let ThreadEventBody::TurnCompleted { context, .. } = ended else {
        unreachable!("wait_for picked the turn's end");
    };
    assert_eq!(context.map(|context| context.total_tokens), Some(120));
}

#[tokio::test]
async fn a_completion_repeated_for_a_finished_turn_changes_nothing() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    harness.complete(THREAD, "turn-1", "completed").await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    harness.running_turn("b", "turn-2").await;

    harness.complete(THREAD, "turn-1", "completed").await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    assert_eq!(
        harness
            .details()
            .await
            .running_turn
            .map(|turn| turn.as_str().to_owned()),
        Some("turn-2".to_owned())
    );
}

#[tokio::test]
async fn the_heading_of_what_codex_thinks_about_is_live_once_it_is_whole() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    let (_, mut live) = harness.hub.watch_live(&harness.thread_id);
    harness
        .emit(
            "item/started",
            json!({ "threadId": THREAD, "turnId": "turn-1", "startedAtMs": 0,
                    "item": { "type": "reasoning", "id": "think-1" } }),
        )
        .await;
    for (index, text) in [
        (0, "**Reading the"),
        (0, " parser**"),
        (0, "\n\nIt has **two** parts."),
        (1, "**Planning the fix**"),
    ] {
        harness
            .emit(
                "item/reasoning/summaryTextDelta",
                json!({ "threadId": THREAD, "turnId": "turn-1", "itemId": "think-1",
                        "summaryIndex": index, "delta": text }),
            )
            .await;
    }
    for expected in [None, Some("Reading the parser"), Some("Planning the fix")] {
        let update = next_live(&mut live).await;
        assert!(
            matches!(&update, LiveUpdate::Thinking { heading, .. } if heading.as_deref() == expected),
            "{update:?} is not {expected:?}"
        );
    }
}

#[tokio::test]
async fn a_command_codex_calls_a_read_or_a_search_says_so() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    let mut purposes = Vec::new();
    for (id, actions) in [
        (
            "read",
            json!([{ "type": "read", "command": "cat a.rs", "name": "a.rs", "path": "src/a.rs" }]),
        ),
        (
            "search",
            json!([{ "type": "search", "command": "rg spin", "query": "spin", "path": null }]),
        ),
        (
            "both",
            json!([{ "type": "read", "command": "cat a.rs", "name": "a.rs", "path": "src/a.rs" },
                   { "type": "unknown", "command": "make" }]),
        ),
    ] {
        let mut item = command_item(id);
        item["commandActions"] = actions;
        harness.emit("item/completed", completed(item)).await;
        let event = harness
            .wait_for(|event| matches!(event, ThreadEventBody::ItemCompleted { .. }))
            .await;
        if let ThreadEventBody::ItemCompleted {
            item: AgentItem::Command { purpose, .. },
            ..
        } = event
        {
            purposes.push(purpose);
        }
    }
    assert_eq!(
        purposes,
        [
            CommandPurpose::Read {
                path: "src/a.rs".into()
            },
            CommandPurpose::Search {
                query: "spin".into()
            },
            CommandPurpose::Run,
        ]
    );
}

#[tokio::test]
async fn a_step_keeps_the_thought_that_came_right_before_it() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    let (_, mut live) = harness.hub.watch_live(&harness.thread_id);
    let thought = json!({ "threadId": THREAD, "turnId": "turn-1", "itemId": "think-1",
                          "summaryIndex": 0, "delta": "**Testing the change**" });
    harness
        .emit("item/reasoning/summaryTextDelta", thought)
        .await;
    for id in ["cmd-1", "cmd-2"] {
        let mut started = completed(command_item(id));
        started["startedAtMs"] = json!(0);
        harness.emit("item/started", started).await;
        harness
            .emit("item/completed", completed(command_item(id)))
            .await;
    }
    let mut kept = Vec::new();
    while kept.len() < 2 {
        if let ThreadEventBody::ItemCompleted { reason, .. } = harness.next_event().await.event {
            kept.push(reason);
        }
    }
    assert_eq!(kept, [Some("Testing the change".to_owned()), None]);
    next_live(&mut live).await;
    assert!(matches!(
        next_live(&mut live).await,
        LiveUpdate::ItemStarted { reason: Some(reason), .. } if reason == "Testing the change"
    ));
}

#[tokio::test]
async fn a_running_command_and_the_to_do_list_are_followed_live() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    let (_, mut live) = harness.hub.watch_live(&harness.thread_id);
    harness
        .emit(
            "item/commandExecution/outputDelta",
            json!({ "threadId": THREAD, "turnId": "turn-1", "itemId": "cmd-1", "delta": "ok\n" }),
        )
        .await;
    harness
        .emit(
            "turn/plan/updated",
            json!({ "threadId": THREAD, "turnId": "turn-1", "plan": [
                { "step": "Read it", "status": "completed" },
                { "step": "Fix it", "status": "inProgress" },
            ] }),
        )
        .await;
    assert!(matches!(
        next_live(&mut live).await,
        LiveUpdate::OutputDelta { item_id, delta, .. } if item_id == "cmd-1" && delta == "ok\n"
    ));
    let LiveUpdate::Todos { todos, .. } = next_live(&mut live).await else {
        panic!("the list comes next");
    };
    assert_eq!(todos.len(), 2);
    assert_eq!(todos[1].text, "Fix it");
    assert_eq!(todos[1].status, kratos_protocol::TodoStatus::InProgress);
}

#[tokio::test]
async fn every_turn_asks_codex_for_its_thought_headings() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    let starts = harness.held("turn/start", 1).await;
    assert_eq!(starts[0]["params"]["summary"], "auto");
}
