use std::time::{Duration, Instant};

use kratos_protocol::{LiveUpdate, ThreadEventBody, TurnOutcome};
use serde_json::{Value, json};

use crate::common::poll_until;
use crate::harness::{Harness, Options};

const THREAD: &str = "thread-A";

fn hook(id: &str, turn_id: Value, changes: Value) -> Value {
    let mut run = json!({
        "id": id, "eventName": "stop", "executionMode": "sync", "handlerType": "command",
        "scope": "turn", "sourcePath": "/hooks.json", "startedAt": 0, "status": "running",
        "displayOrder": 0, "entries": [], "statusMessage": null,
    });
    if let Value::Object(changes) = changes {
        run.as_object_mut().unwrap().extend(changes);
    }
    json!({ "threadId": THREAD, "turnId": turn_id, "run": run })
}

async fn shows(harness: &Harness, expected: &[&str]) {
    poll_until(|| async {
        let shown: Vec<String> = match harness.hub.watch_live(&harness.thread_id).0 {
            Some(LiveUpdate::Snapshot { hooks, .. }) => {
                hooks.into_iter().map(|hook| hook.label).collect()
            }
            _ => Vec::new(),
        };
        if shown == expected {
            Ok(())
        } else {
            Err(format!("the chat shows {shown:?}, not {expected:?}"))
        }
    })
    .await;
}

#[tokio::test]
async fn hooks_show_by_name_until_each_ends_with_or_without_a_turn_id() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    let named = json!({ "statusMessage": "Checking types" });
    let started = "hook/started";
    for params in [
        hook("other", json!("turn-0"), json!({})),
        hook(
            "aside",
            json!("turn-1"),
            json!({ "executionMode": "async" }),
        ),
        hook("types", json!("turn-1"), named),
        hook("plain", Value::Null, json!({})),
    ] {
        harness.emit(started, params).await;
    }
    shows(&harness, &["Checking types", "Running your stop hook…"]).await;

    let done = json!({ "status": "completed" });
    harness
        .emit("hook/completed", hook("types", json!("turn-1"), done))
        .await;
    shows(&harness, &["Running your stop hook…"]).await;

    harness.complete(THREAD, "turn-1", "completed").await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    shows(&harness, &[]).await;
}

#[tokio::test]
async fn only_sync_stop_hooks_show_and_completion_matches_by_hook_id() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    for event in [
        "sessionStart",
        "userPromptSubmit",
        "subagentStart",
        "preToolUse",
    ] {
        let run = json!({ "eventName": event, "statusMessage": "Loading ponytail mode" });
        harness
            .emit("hook/started", hook(event, json!("turn-1"), run))
            .await;
    }
    for event in ["stop", "subagentStop"] {
        let run = json!({ "eventName": event, "statusMessage": event });
        harness
            .emit("hook/started", hook(event, json!("turn-1"), run))
            .await;
    }
    shows(&harness, &["stop", "subagentStop"]).await;

    let done = json!({ "status": "completed" });
    harness
        .emit("hook/completed", hook("stop", json!("turn-0"), done))
        .await;
    shows(&harness, &["subagentStop"]).await;
    let done = json!({ "eventName": "subagentStop", "status": "completed" });
    harness
        .emit("hook/completed", hook("subagentStop", Value::Null, done))
        .await;
    shows(&harness, &[]).await;
}

#[tokio::test]
async fn new_output_or_a_step_clears_a_stop_hook() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    let started = |item: Value| {
        json!({
            "threadId": THREAD, "turnId": "turn-1", "startedAtMs": 0, "item": item
        })
    };
    for (method, params) in [
        (
            "item/agentMessage/delta",
            json!({ "threadId": THREAD, "turnId": "turn-1",
            "itemId": "reply", "delta": "Hello" }),
        ),
        (
            "item/started",
            started(json!({ "type": "reasoning", "id": "think" })),
        ),
        (
            "item/reasoning/summaryTextDelta",
            json!({ "threadId": THREAD, "turnId": "turn-1",
            "itemId": "think", "summaryIndex": 0, "delta": "Thinking" }),
        ),
        (
            "item/started",
            started(json!({ "type": "commandExecution", "id": "cmd",
            "command": "cargo test", "commandActions": [], "cwd": "/work", "status": "inProgress" })),
        ),
        (
            "item/started",
            started(json!({ "type": "agentMessage", "id": "answer", "text": "" })),
        ),
    ] {
        let run = json!({ "statusMessage": "Checking types" });
        harness
            .emit("hook/started", hook("types", json!("turn-1"), run))
            .await;
        shows(&harness, &["Checking types"]).await;
        harness.emit(method, params).await;
        shows(&harness, &[]).await;
    }
}

#[tokio::test]
async fn a_hook_that_starts_before_codex_names_the_turn_shows_once_it_does() {
    let mut harness = Harness::start(Options::default()).await;
    harness.send("a", "first").await;
    harness.held("turn/start", 1).await;
    harness
        .emit("hook/started", hook("early", json!("turn-1"), json!({})))
        .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    shows(&harness, &[]).await;

    harness.settle_start("turn-1", "inProgress").await;
    shows(&harness, &["Running your stop hook…"]).await;
}

#[tokio::test]
async fn stop_ends_a_turn_held_by_a_hook_in_about_two_seconds() {
    let mut harness = Harness::start(Options {
        stop_timeout: Duration::from_secs(60),
        ..Options::default()
    })
    .await;
    harness.running_turn("a", "turn-1").await;
    harness
        .emit("hook/started", hook("slow", json!("turn-1"), json!({})))
        .await;
    shows(&harness, &["Running your stop hook…"]).await;

    let asked = Instant::now();
    let (provider, thread_id) = (harness.provider.clone(), harness.thread_id.clone());
    let stop = tokio::spawn(async move { provider.stop(thread_id).await });
    let ended = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;

    let took = asked.elapsed();
    assert!(
        matches!(
            ended,
            ThreadEventBody::TurnCompleted {
                outcome: TurnOutcome::Interrupted,
                ..
            }
        ),
        "{ended:?}"
    );
    assert!(
        (Duration::from_millis(1_500)..Duration::from_secs(5)).contains(&took),
        "Stop took {took:?}"
    );
    stop.await.unwrap().unwrap();
    shows(&harness, &[]).await;
}
