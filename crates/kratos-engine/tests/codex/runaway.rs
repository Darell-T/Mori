use kratos_protocol::{AgentItem, MessageId, MessageStatus, ThreadEventBody};
use serde_json::json;

use crate::common::{TEST_LIMITS, WARNING, is_warning, runaway_stop, warning_id};
use crate::compacting::used;
use crate::harness::{Harness, Options};

async fn usage(harness: &mut Harness, request: i64) {
    harness
        .emit("thread/tokenUsage/updated", used("turn-1", request * 100))
        .await;
}

async fn progress(harness: &mut Harness, id: &str) {
    harness
        .emit(
            "item/completed",
            json!({
                "threadId":"thread-A", "turnId":"turn-1", "completedAtMs":0,
                "item":{"type":"agentMessage", "id":id, "text":"Found the bug"}
            }),
        )
        .await;
    harness
        .wait_for(|event| {
            matches!(event, ThreadEventBody::ItemCompleted {
        item: AgentItem::Message { text, .. }, .. } if text == "Found the bug")
        })
        .await;
}

async fn warned() -> (Harness, MessageId) {
    let mut harness = Harness::start(Options {
        runaway: TEST_LIMITS,
        ..Options::default()
    })
    .await;
    harness.running_turn("a", "turn-1").await;
    usage(&mut harness, 1).await;
    progress(&mut harness, "one").await;
    assert!(
        harness
            .turn_requests()
            .await
            .iter()
            .all(|request| request["method"] != "turn/steer")
    );
    usage(&mut harness, 2).await;
    let id = warning_id(harness.wait_for(is_warning).await);
    let request = &harness.held("turn/steer", 1).await[0]["params"];
    assert_eq!(request["expectedTurnId"], "turn-1");
    assert_eq!(request["clientUserMessageId"], id.as_str());
    assert_eq!(request["input"][0]["text"], WARNING);
    (harness, id)
}

#[tokio::test]
async fn warns_once_and_interrupts_on_the_fourth_usage_event() {
    let (mut harness, warning) = warned().await;
    harness
        .settle("turn/steer", json!({"turnId":"turn-1"}))
        .await;
    harness
        .wait_for(|event| {
            matches!(event, ThreadEventBody::MessageStatusChanged {
        message_id, status: MessageStatus::Accepted { .. } } if message_id == &warning)
        })
        .await;
    usage(&mut harness, 3).await;
    progress(&mut harness, "three").await;
    assert!(
        harness
            .turn_requests()
            .await
            .iter()
            .all(|request| request["method"] != "turn/interrupt")
    );
    usage(&mut harness, 4).await;
    harness.held("turn/interrupt", 1).await;
    harness.settle("turn/interrupt", json!({})).await;
    harness.complete("thread-A", "turn-1", "interrupted").await;
    let end = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    assert!(
        matches!(end, ThreadEventBody::TurnCompleted { outcome, .. } if outcome == runaway_stop())
    );
    assert_eq!(harness.held("turn/steer", 1).await.len(), 1);
}

#[tokio::test]
async fn a_refused_warning_is_cancelled_and_never_dispatched_in_either_order() {
    for finish_first in [false, true] {
        let (mut harness, warning) = warned().await;
        if finish_first {
            harness.complete("thread-A", "turn-1", "completed").await;
            harness
                .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
                .await;
        }
        harness
            .refuse("turn/steer", -32600, "turn is not steerable")
            .await;
        if !finish_first {
            harness
                .wait_for(|event| {
                    matches!(event, ThreadEventBody::MessageStatusChanged {
                message_id, status: MessageStatus::Cancelled } if message_id == &warning)
                })
                .await;
            harness.complete("thread-A", "turn-1", "completed").await;
        }
        harness.send("next", "next task").await;
        let starts = harness.held("turn/start", 2).await;
        assert_eq!(starts[1]["params"]["clientUserMessageId"], "next");
        assert_eq!(
            harness.message(warning.as_str()).await.status,
            MessageStatus::Cancelled
        );
    }
}
