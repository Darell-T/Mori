use kratos_engine::providers::ProviderError;
use kratos_protocol::{
    CompactStart, CompactedSize, Compaction, MessageOrigin, MessageStatus, ThreadEventBody,
    TurnOutcome,
};
use serde_json::{Value, json};

use crate::harness::{Harness, Options, message_id};

const THREAD: &str = "thread-A";
const COMPACT: &str = "thread/compact/start";

fn ended(event: &ThreadEventBody) -> bool {
    matches!(event, ThreadEventBody::TurnCompleted { .. })
}

fn turn(turn_id: &str, status: &str) -> Value {
    json!({ "threadId": THREAD, "turn": { "id": turn_id, "items": [], "status": status } })
}

fn compaction_item(turn_id: &str) -> Value {
    json!({ "threadId": THREAD, "turnId": turn_id, "startedAtMs": 0, "completedAtMs": 0,
            "item": { "type": "contextCompaction", "id": "compact-1" } })
}

pub(crate) fn used(turn_id: &str, tokens: i64) -> Value {
    let count = json!({ "inputTokens": tokens, "cachedInputTokens": 0, "outputTokens": 0,
                        "reasoningOutputTokens": 0, "totalTokens": tokens });
    json!({ "threadId": THREAD, "turnId": turn_id,
            "tokenUsage": { "last": count, "total": count, "modelContextWindow": 272_000 } })
}

async fn after_one_reply() -> Harness {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    harness
        .emit("thread/tokenUsage/updated", used("turn-1", 212_000))
        .await;
    harness.complete(THREAD, "turn-1", "completed").await;
    harness.wait_for(ended).await;
    harness
}

async fn asked_to_compact(harness: &mut Harness) {
    harness
        .provider
        .compact(harness.thread_id.clone())
        .await
        .unwrap();
    let asked = harness.held(COMPACT, 1).await;
    assert_eq!(asked[0]["params"], json!({ "threadId": THREAD }));
}

async fn compact_turn(harness: &mut Harness) {
    asked_to_compact(harness).await;
    harness.settle(COMPACT, json!({})).await;
    harness
        .emit("turn/started", turn("turn-2", "inProgress"))
        .await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnStarted { .. }))
        .await;
}

async fn compacted(harness: &mut Harness) -> Compaction {
    let event = harness
        .wait_for(|event| matches!(event, ThreadEventBody::ContextCompacted { .. }))
        .await;
    let ThreadEventBody::ContextCompacted { compaction } = event else {
        unreachable!("the wait ends at a compaction");
    };
    compaction
}

#[tokio::test]
async fn compacting_on_request_runs_as_a_turn_and_tells_both_reported_sizes() {
    let mut harness = after_one_reply().await;
    compact_turn(&mut harness).await;

    harness
        .emit("item/started", compaction_item("turn-2"))
        .await;
    harness
        .emit("thread/tokenUsage/updated", used("turn-2", 54_000))
        .await;
    harness
        .emit("item/completed", compaction_item("turn-2"))
        .await;
    assert_eq!(
        compacted(&mut harness).await,
        Compaction {
            started: CompactStart::Asked,
            size: CompactedSize::BeforeAndAfter {
                before_tokens: 212_000,
                after_tokens: 54_000,
            },
            summary: None,
        }
    );
    harness.complete(THREAD, "turn-2", "completed").await;
    let end = harness.wait_for(ended).await;

    assert!(matches!(
        end,
        ThreadEventBody::TurnCompleted {
            outcome: TurnOutcome::Completed,
            ..
        }
    ));
    let details = harness.details().await;
    assert_eq!((details.paused, details.queue), (None, Vec::new()));
    harness.send("b", "go on").await;
    assert_eq!(harness.held("turn/start", 2).await.len(), 2);
}

#[tokio::test]
async fn compacting_in_the_middle_of_a_reply_is_automatic() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;

    harness
        .emit("item/started", compaction_item("turn-1"))
        .await;
    harness
        .emit("item/completed", compaction_item("turn-1"))
        .await;

    assert_eq!(
        compacted(&mut harness).await,
        Compaction {
            started: CompactStart::Automatic,
            size: CompactedSize::Unreported,
            summary: None,
        }
    );
}

#[tokio::test]
async fn a_failed_compaction_gives_codex_s_reason_and_does_not_pause_the_chat() {
    let mut harness = after_one_reply().await;
    compact_turn(&mut harness).await;
    harness.send("b", "waiting").await;

    let mut failed = turn("turn-2", "failed");
    failed["turn"]["error"] = json!({ "message": "stream disconnected" });
    harness.emit("turn/completed", failed).await;

    let event = harness
        .wait_for(|event| matches!(event, ThreadEventBody::CompactFailed { .. }))
        .await;
    assert_eq!(
        event,
        ThreadEventBody::CompactFailed {
            error: "stream disconnected".to_owned()
        }
    );
    assert_eq!(harness.held("turn/start", 2).await.len(), 2);
    assert_eq!(harness.details().await.paused, None);
}

#[tokio::test]
async fn a_refused_compaction_leaves_nothing_waiting_in_the_chat() {
    let mut harness = after_one_reply().await;
    asked_to_compact(&mut harness).await;
    harness.refuse(COMPACT, -32600, "not now").await;
    harness.held(COMPACT, 2).await;
    harness.refuse(COMPACT, -32600, "not now").await;

    let event = harness
        .wait_for(|event| matches!(event, ThreadEventBody::CompactFailed { .. }))
        .await;

    assert_eq!(
        event,
        ThreadEventBody::CompactFailed {
            error: "not now".to_owned()
        }
    );
    let details = harness.details().await;
    assert_eq!((details.paused, details.queue), (None, Vec::new()));
}

#[tokio::test]
async fn a_message_cannot_be_put_into_a_compaction() {
    let mut harness = after_one_reply().await;
    compact_turn(&mut harness).await;
    harness.send_as("b", "also this", MessageOrigin::User).await;

    let steered = harness
        .provider
        .steer(harness.thread_id.clone(), message_id("b"))
        .await;

    assert!(
        matches!(steered, Err(ProviderError::Conflict(_))),
        "{steered:?}"
    );
    assert_eq!(harness.message("b").await.status, MessageStatus::Queued);
}
