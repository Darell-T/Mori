use kratos_protocol::{AgentItem, MessageId, MessageStatus, ThreadEventBody, TurnOutcome};
use serde_json::{Value, json};

use crate::common::{TEST_LIMITS, is_warning, poll_until, runaway_stop, warning_id};
use crate::harness::{A, B, Harness, Launch, Options, interrupted};

fn assistant(id: &str) -> Value {
    json!({"type":"assistant", "uuid": id, "session_id":"s", "message":{
        "id":id, "role":"assistant", "content":[{"type":"text", "text":id}]
    }})
}

fn start(id: &str) -> Value {
    json!({"type":"stream_event", "session_id":"s", "event":{"type":"message_start", "message":{"id":id}}})
}

async fn warned() -> (Harness, Launch, MessageId) {
    let mut harness = Harness::start(Options {
        runaway: TEST_LIMITS,
        ..Options::default()
    })
    .await;
    let launch = harness.begin(A, 1).await;
    let mut helper = start("helper");
    helper["parent_tool_use_id"] = json!("child");
    harness.emit(&launch, helper).await;
    harness.emit(&launch, start("first")).await;
    harness.emit(&launch, assistant("first")).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::ItemCompleted { .. }))
        .await;
    assert!(!harness.log().await.iter().any(is_warning));

    harness.emit(&launch, start("second")).await;
    let id = warning_id(harness.wait_for(is_warning).await);
    harness.wait_written(&launch, &[A, id.as_str()]).await;
    (harness, launch, id)
}

#[tokio::test]
async fn counts_streams_and_direct_replies_once_then_preserves_progress_on_interrupt() {
    let (mut harness, launch, warning) = warned().await;
    harness.accept(&launch, warning.as_str()).await;
    harness.emit(&launch, assistant("second")).await;
    harness.emit(&launch, assistant("third")).await;
    harness
        .wait_for(|event| {
            matches!(event, ThreadEventBody::ItemCompleted {
        item: AgentItem::Message { text, .. }, .. } if text == "third")
        })
        .await;
    assert_eq!(harness.controls(&launch, "interrupt").await, 0);

    harness.emit(&launch, assistant("fourth")).await;
    poll_until(|| async {
        (harness.controls(&launch, "interrupt").await == 1)
            .then_some(())
            .ok_or("no interrupt".into())
    })
    .await;
    harness
        .finish(&launch, &[A, warning.as_str()], interrupted())
        .await;
    let end = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    assert!(
        matches!(end, ThreadEventBody::TurnCompleted { outcome, .. } if outcome == runaway_stop())
    );
    assert!(
        matches!(harness.message(warning.as_str()).await.status, MessageStatus::Accepted { turn_id } if turn_id.as_str() == A)
    );
    assert_eq!(
        harness.log().await.iter().filter(|e| is_warning(e)).count(),
        1
    );
}

#[tokio::test]
async fn a_warning_claude_never_took_cannot_start_a_turn_even_with_a_late_replay() {
    let (mut harness, launch, warning) = warned().await;
    harness.finish(&launch, &[A], json!({})).await;
    harness
        .wait_for(|event| {
            matches!(
                event,
                ThreadEventBody::TurnCompleted {
                    outcome: TurnOutcome::Completed,
                    ..
                }
            )
        })
        .await;
    harness.accept(&launch, warning.as_str()).await;
    harness.send(B, "next task").await;
    harness
        .wait_written(&launch, &[A, warning.as_str(), B])
        .await;
    harness.accept(&launch, B).await;
    harness
        .message_becomes(B, |status| matches!(status, MessageStatus::Accepted { .. }))
        .await;
    assert_eq!(
        harness.message(warning.as_str()).await.status,
        MessageStatus::Cancelled
    );
    assert_eq!(
        harness
            .log()
            .await
            .iter()
            .filter(|e| matches!(e, ThreadEventBody::TurnStarted { .. }))
            .count(),
        2
    );
}
