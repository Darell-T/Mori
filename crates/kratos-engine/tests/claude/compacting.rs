use kratos_protocol::{
    CompactStart, CompactedSize, Compaction, ContextItem, ContextPart, ContextReport, LiveUpdate,
    MessageStatus, ThreadEventBody, TurnOutcome,
};
use serde_json::{Value, json};

use crate::common::poll_until;
use crate::harness::{A, B, Harness, Launch, Options, interrupted};

async fn after_one_reply() -> (Harness, Launch) {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.finish(&launch, &[A], json!({})).await;
    harness.wait_for(ended).await;
    (harness, launch)
}

fn ended(event: &ThreadEventBody) -> bool {
    matches!(event, ThreadEventBody::TurnCompleted { .. })
}

async fn asked_to_compact(harness: &Harness, launch: &Launch) -> String {
    harness
        .provider
        .compact(harness.thread_id.clone())
        .await
        .unwrap();
    let sent = poll_until(|| async {
        let written = harness.written(launch).await;
        written
            .get(1)
            .cloned()
            .ok_or_else(|| "the compact command was never written".to_owned())
    })
    .await;
    let frames = harness.received(launch).await;
    let command = frames
        .iter()
        .find(|frame| frame["uuid"] == sent.as_str())
        .unwrap();
    assert_eq!(command["message"]["content"][0]["text"], "/compact");
    sent
}

fn boundary(trigger: &str, metadata: Value) -> Value {
    let mut metadata = metadata;
    metadata["trigger"] = json!(trigger);
    json!({ "type": "system", "subtype": "compact_boundary", "compact_metadata": metadata })
}

fn failures(log: &[ThreadEventBody]) -> Vec<&str> {
    log.iter()
        .filter_map(|event| match event {
            ThreadEventBody::CompactFailed { error } => Some(error.as_str()),
            _ => None,
        })
        .collect()
}

fn compactions(log: &[ThreadEventBody]) -> Vec<Compaction> {
    log.iter()
        .filter_map(|event| match event {
            ThreadEventBody::ContextCompacted { compaction } => Some(compaction.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn compacting_on_request_tells_the_sizes_and_the_summary_claude_gave() {
    let (mut harness, launch) = after_one_reply().await;
    let (_, mut live) = harness.hub.watch_live(&harness.thread_id);
    let sent = asked_to_compact(&harness, &launch).await;

    harness
        .emit(
            &launch,
            json!({ "type": "system", "subtype": "status", "status": "compacting" }),
        )
        .await;
    loop {
        let update = tokio::time::timeout(crate::harness::WAIT, live.recv())
            .await
            .expect("the chat says it compacts")
            .unwrap();
        if matches!(update, LiveUpdate::Compacting { .. }) {
            break;
        }
    }
    harness
        .call(
            &launch,
            "test/ask",
            json!({ "requestId": "summary", "request": {
                "subtype": "hook_callback", "callback_id": "kratos-compacted",
                "input": { "hook_event_name": "PostCompact", "trigger": "manual",
                           "compact_summary": "They fixed the login test." } } }),
        )
        .await;
    harness
        .emit(
            &launch,
            boundary(
                "manual",
                json!({ "pre_tokens": 212_000, "post_tokens": 54_000 }),
            ),
        )
        .await;
    harness.finish(&launch, &[&sent], json!({})).await;
    harness.wait_for(ended).await;

    let log = harness.log().await;
    assert_eq!(
        compactions(&log),
        [Compaction {
            started: CompactStart::Asked,
            size: CompactedSize::BeforeAndAfter {
                before_tokens: 212_000,
                after_tokens: 54_000,
            },
            summary: Some("They fixed the login test.".to_owned()),
        }]
    );
    assert!(failures(&log).is_empty());
    assert_eq!(harness.details().await.paused, None);
}

#[tokio::test]
async fn compacting_by_itself_is_told_apart_and_makes_up_no_size() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;

    harness
        .emit(&launch, boundary("auto", json!({ "pre_tokens": 180_000 })))
        .await;
    harness.finish(&launch, &[A], json!({})).await;
    harness.wait_for(ended).await;

    assert_eq!(
        compactions(&harness.log().await),
        [Compaction {
            started: CompactStart::Automatic,
            size: CompactedSize::Before {
                before_tokens: 180_000
            },
            summary: None,
        }]
    );
}

#[tokio::test]
async fn a_request_that_compacts_nothing_says_why_and_leaves_the_chat_usable() {
    let (mut harness, launch) = after_one_reply().await;
    let sent = asked_to_compact(&harness, &launch).await;

    harness
        .finish(
            &launch,
            &[&sent],
            json!({ "result": "Not enough messages to compact." }),
        )
        .await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::CompactFailed { .. }))
        .await;

    let log = harness.log().await;
    assert_eq!(failures(&log), ["Not enough messages to compact."]);
    assert!(compactions(&log).is_empty());
    assert_eq!(harness.details().await.paused, None);
    harness.send(B, "go on").await;
    harness.wait_written(&launch, &[A, &sent, B]).await;
}

#[tokio::test]
async fn a_failure_claude_already_explained_is_told_once() {
    let (mut harness, launch) = after_one_reply().await;
    let sent = asked_to_compact(&harness, &launch).await;

    harness
        .emit(
            &launch,
            json!({ "type": "system", "subtype": "status", "status": null,
                    "compact_result": "failed", "compact_error": "The summary was empty" }),
        )
        .await;
    harness
        .finish(
            &launch,
            &[&sent],
            json!({ "subtype": "error_during_execution", "is_error": true,
                    "errors": ["Compaction failed"] }),
        )
        .await;
    harness.wait_for(ended).await;

    assert_eq!(failures(&harness.log().await), ["The summary was empty"]);
    assert_eq!(harness.details().await.paused, None);
}

#[tokio::test]
async fn stopping_a_compaction_is_not_a_failure() {
    let (mut harness, launch) = after_one_reply().await;
    let sent = asked_to_compact(&harness, &launch).await;
    harness.accept(&launch, &sent).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnStarted { .. }))
        .await;

    let stop = harness.provider.stop(harness.thread_id.clone());
    let end = async {
        poll_until(|| async {
            match harness.controls(&launch, "interrupt").await {
                0 => Err("Claude was never interrupted".to_owned()),
                _ => Ok(()),
            }
        })
        .await;
        harness.finish(&launch, &[&sent], interrupted()).await;
    };
    let (stopped, ()) = tokio::join!(stop, end);
    stopped.unwrap();
    let end = harness.wait_for(ended).await;

    assert!(matches!(
        end,
        ThreadEventBody::TurnCompleted {
            outcome: TurnOutcome::Interrupted,
            ..
        }
    ));
    assert!(failures(&harness.log().await).is_empty());
}

#[tokio::test]
async fn a_claude_that_exits_before_it_compacts_neither_pauses_the_chat_nor_tries_again() {
    let (mut harness, launch) = after_one_reply().await;
    asked_to_compact(&harness, &launch).await;

    harness.exit(&launch, 1).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::CompactFailed { .. }))
        .await;

    let details = harness.details().await;
    assert_eq!(details.paused, None);
    assert!(details.queue.is_empty(), "{:?}", details.queue);
    assert_eq!(harness.launches().len(), 1);
}

#[tokio::test]
async fn compacting_waits_for_a_first_reply_and_for_the_agent_to_finish() {
    let mut harness = Harness::start(Options::default()).await;
    let refused = harness.provider.compact(harness.thread_id.clone()).await;
    assert!(
        refused
            .as_ref()
            .is_err_and(|error| error.to_string().contains("has not replied yet")),
        "{refused:?}"
    );

    let launch = harness.begin(A, 1).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnStarted { .. }))
        .await;
    let refused = harness.provider.compact(harness.thread_id.clone()).await;
    assert!(
        refused
            .as_ref()
            .is_err_and(|error| error.to_string().contains("a turn runs")),
        "{refused:?}"
    );
    assert_eq!(harness.written(&launch).await, [A]);
    assert_eq!(harness.message(A).await.status, {
        let turn_id = harness.details().await.running_turn.unwrap();
        MessageStatus::Accepted { turn_id }
    });
}

#[tokio::test]
async fn what_fills_the_context_lists_only_what_claude_reports_biggest_first() {
    let (harness, launch) = after_one_reply().await;
    harness
        .call(
            &launch,
            "test/context",
            json!({
                "totalTokens": 60_000, "maxTokens": 200_000, "autoCompactThreshold": 167_000,
                "isAutoCompactEnabled": true,
                "categories": [
                    { "id": "memory_files", "name": "Memory files", "tokens": 3_000, "kind": "used" },
                    { "id": "messages", "name": "Messages", "tokens": 57_000, "kind": "used" },
                    { "id": "skills", "name": "Skills", "tokens": 0, "kind": "used" },
                    { "id": "autocompact_buffer", "name": "Autocompact buffer", "tokens": 33_000, "kind": "buffer" },
                    { "id": "free_space", "name": "Free space", "tokens": 107_000, "kind": "free" },
                ],
                "memoryFiles": [
                    { "path": "AGENTS.md", "type": "Project", "tokens": 1_000 },
                    { "path": "CLAUDE.md", "type": "User", "tokens": 2_000 },
                ],
            }),
        )
        .await;

    let report = harness
        .provider
        .context(harness.thread_id.clone())
        .await
        .unwrap();

    let item = |name: &str, tokens| ContextItem {
        name: name.to_owned(),
        tokens,
    };
    assert_eq!(
        report,
        ContextReport::Reported {
            used_tokens: 60_000,
            window_tokens: 200_000,
            compacts_at_tokens: Some(167_000),
            parts: vec![
                ContextPart {
                    name: "Messages".to_owned(),
                    tokens: 57_000,
                    items: Vec::new(),
                },
                ContextPart {
                    name: "Memory files".to_owned(),
                    tokens: 3_000,
                    items: vec![item("CLAUDE.md", 2_000), item("AGENTS.md", 1_000)],
                },
            ],
        }
    );
    let asked = harness.received(&launch).await;
    let request = asked
        .iter()
        .find(|frame| frame["request"]["subtype"] == "get_context_usage")
        .unwrap();
    assert_eq!(request["request"]["detail"], "summary");
}

#[tokio::test]
async fn stopping_a_compaction_does_not_overwrite_context_with_the_compact_turns_usage() {
    let (mut harness, launch) = after_one_reply().await;
    let sent = asked_to_compact(&harness, &launch).await;
    harness.accept(&launch, &sent).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnStarted { .. }))
        .await;

    let stop = harness.provider.stop(harness.thread_id.clone());
    let end = async {
        poll_until(|| async {
            match harness.controls(&launch, "interrupt").await {
                0 => Err("Claude was never interrupted".to_owned()),
                _ => Ok(()),
            }
        })
        .await;
        let mut result = interrupted();
        result["usage"] = json!({
            "iterations": [{
                "input_tokens": 900,
                "cache_creation_input_tokens": 0,
                "cache_read_input_tokens": 0,
                "output_tokens": 50
            }]
        });
        harness.finish(&launch, &[&sent], result).await;
    };
    let (stopped, ()) = tokio::join!(stop, end);
    stopped.unwrap();
    let end = harness.wait_for(ended).await;

    assert!(
        matches!(
            end,
            ThreadEventBody::TurnCompleted {
                outcome: TurnOutcome::Interrupted,
                context: None,
                ..
            }
        ),
        "stopping a compact turn recorded its own usage as context: {end:?}"
    );
}
