use std::time::{Duration, Instant};

use kratos_protocol::{HookState, LiveUpdate, ThreadEventBody, TurnOutcome};
use serde_json::{Value, json};

use crate::common::poll_until;
use crate::harness::{Harness, Launch, Options};

const A: &str = "11111111-1111-4111-8111-111111111111";
const B: &str = "22222222-2222-4222-8222-222222222222";
const LONG: Duration = Duration::from_secs(60);

fn hook(subtype: &str, id: &str, event: &str) -> Value {
    json!({ "type": "system", "subtype": subtype, "hook_id": id, "hook_name": event,
            "hook_event": event, "session_id": "s" })
}

fn said(text: &str) -> Value {
    json!({ "type": "assistant", "uuid": "said", "session_id": "s", "parent_tool_use_id": null,
            "message": { "id": "msg", "role": "assistant", "model": "claude-test",
                         "content": [{ "type": "text", "text": text }] } })
}

fn shown(harness: &Harness) -> Vec<String> {
    match harness.hub.watch_live(&harness.thread_id).0 {
        Some(LiveUpdate::Snapshot { hooks, .. }) => hooks
            .into_iter()
            .map(|hook| hook.hook_id.as_str().to_owned())
            .collect(),
        _ => Vec::new(),
    }
}

async fn shows(harness: &Harness, expected: &[&str]) {
    poll_until(|| async {
        let shown = shown(harness);
        if shown == expected {
            Ok(())
        } else {
            Err(format!("the chat shows {shown:?}, not {expected:?}"))
        }
    })
    .await;
}

async fn stuck_on_a_hook(options: Options) -> (Harness, Launch) {
    let harness = Harness::start(options).await;
    let launch = harness.begin(A, 1).await;
    harness.interrupts(&launch, "hang").await;
    harness
        .emit(&launch, hook("hook_started", "slow", "Stop"))
        .await;
    shows(&harness, &["slow"]).await;
    (harness, launch)
}

async fn outcome(harness: &mut Harness) -> TurnOutcome {
    let ended = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    match ended {
        ThreadEventBody::TurnCompleted { outcome, .. } => outcome,
        other => panic!("wait_for picked the end of a turn, not {other:?}"),
    }
}

#[tokio::test]
async fn hooks_running_at_once_each_show_until_they_end_and_a_reconnect_sees_them() {
    let harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.emit(&launch, said("Done.")).await;
    for message in [
        hook("hook_started", "kratos-own", "PreToolUse"),
        hook("hook_started", "lint", "Stop"),
        hook("hook_started", "test", "SubagentStop"),
    ] {
        harness.emit(&launch, message).await;
    }
    shows(&harness, &["lint", "test"]).await;

    harness
        .emit(&launch, hook("hook_progress", "lint", "Stop"))
        .await;
    harness
        .emit(&launch, hook("hook_response", "lint", "Stop"))
        .await;
    shows(&harness, &["test"]).await;
}

#[tokio::test]
async fn new_output_and_the_turn_s_end_each_clear_a_hook_that_never_reported_back() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    let started = |id| hook("hook_started", id, "Stop");
    harness.emit(&launch, started("first")).await;
    shows(&harness, &["first"]).await;
    harness.emit(&launch, said("One more thing.")).await;
    shows(&harness, &[]).await;

    harness.emit(&launch, started("second")).await;
    shows(&harness, &["second"]).await;
    let (_, mut live) = harness.hub.watch_live(&harness.thread_id);
    harness.finish(&launch, &[A], json!({})).await;

    assert_eq!(outcome(&mut harness).await, TurnOutcome::Completed);
    let mut updates = Vec::new();
    while let Ok(update) = live.try_recv() {
        updates.push(update);
    }
    assert!(
        updates.iter().any(|update| matches!(
            update,
            LiveUpdate::Hook { hook_id, state: HookState::Finished, .. }
                if hook_id.as_str() == "second"
        )),
        "{updates:?}"
    );
}

#[tokio::test]
async fn stop_ends_a_turn_held_by_a_hook_in_about_two_seconds_and_never_before_claude_is_gone() {
    let (mut harness, launch) = stuck_on_a_hook(Options {
        stop_timeout: LONG,
        exit_delay: LONG,
        ..Options::default()
    })
    .await;

    let asked = Instant::now();
    let stop = tokio::spawn({
        let (provider, thread_id) = (harness.provider.clone(), harness.thread_id.clone());
        async move { provider.stop(thread_id).await }
    });
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(
        harness.is_running(&launch),
        "Claude gets a moment to stop by itself"
    );

    assert_eq!(outcome(&mut harness).await, TurnOutcome::Interrupted);
    let took = asked.elapsed();
    assert!(!harness.is_running(&launch), "the turn ended before Claude");
    assert!(took < Duration::from_secs(5), "Stop took {took:?}");
    stop.await.unwrap().unwrap();
    shows(&harness, &[]).await;
}

#[tokio::test]
async fn a_hook_that_starts_after_stop_was_asked_does_not_hold_the_turn_either() {
    let mut harness = Harness::start(Options {
        stop_timeout: LONG,
        exit_delay: LONG,
        ..Options::default()
    })
    .await;
    let launch = harness.begin(A, 1).await;
    harness
        .provider
        .stop(harness.thread_id.clone())
        .await
        .unwrap();
    let started = Instant::now();
    harness
        .emit(&launch, hook("hook_started", "late", "Stop"))
        .await;

    assert_eq!(outcome(&mut harness).await, TurnOutcome::Interrupted);
    let took = started.elapsed();
    assert!(took < Duration::from_secs(5), "Stop took {took:?}");
}

#[tokio::test]
async fn stopping_a_stuck_hook_does_not_count_as_claude_failing_to_start() {
    let (mut harness, _) = stuck_on_a_hook(Options {
        stop_timeout: Duration::from_millis(300),
        restart_wait: LONG,
        max_restarts: 1,
        ..Options::default()
    })
    .await;
    harness
        .provider
        .stop(harness.thread_id.clone())
        .await
        .unwrap();
    assert_eq!(outcome(&mut harness).await, TurnOutcome::Interrupted);

    harness.send(B, "B").await;
    let second = harness.launch(2).await;
    harness.wait_written(&second, &[B]).await;
}

#[tokio::test]
async fn a_busy_database_does_not_delay_stop() {
    let harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    let (release, held) = std::sync::mpsc::channel::<()>();
    let store = harness.store.clone();
    let busy = tokio::spawn(async move { store.call(move |_| held.recv()).await });

    let stop = tokio::spawn({
        let (provider, thread_id) = (harness.provider.clone(), harness.thread_id.clone());
        async move { provider.stop(thread_id).await }
    });
    poll_until(|| async {
        match harness.controls(&launch, "interrupt").await {
            0 => Err("Claude was not told to stop while the database was busy".to_owned()),
            _ => Ok(()),
        }
    })
    .await;

    release.send(()).unwrap();
    busy.await.unwrap().unwrap();
    stop.await.unwrap().unwrap();
}

#[tokio::test]
async fn claude_reports_hooks_only_when_its_version_is_known_to() {
    for (installed, asked) in [("2.1.358", true), ("a build from source", false)] {
        let harness = Harness::start(Options::default()).await;
        std::fs::write(harness.root.path().join("release"), installed).unwrap();
        harness.send(A, A).await;
        let launch = harness.launch(1).await;
        assert_eq!(launch.has("--include-hook-events"), asked, "{installed}");
    }
}
