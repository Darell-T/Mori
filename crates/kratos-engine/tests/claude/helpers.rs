use kratos_protocol::{AgentItem, HelperEnd, HelperMessageDirection, ThreadEventBody};
use serde_json::{Value, json};

use crate::harness::{A, Harness, Launch, Options};
use crate::requests::response;

const HELPER: &str = "helper-1";

fn said(uuid: &str, model: &str, content: Value) -> Value {
    json!({ "type": "assistant", "uuid": uuid, "session_id": "s", "parent_tool_use_id": null,
            "message": { "id": uuid, "model": model, "content": content } })
}

fn helper_said(helper: &str, uuid: &str, content: Value) -> Value {
    let mut message = said(uuid, "claude-haiku-test", content);
    message["parent_tool_use_id"] = json!("toolu-agent");
    message["agent_id"] = json!(helper);
    message
}

fn text(text: &str) -> Value {
    json!([{ "type": "text", "text": text }])
}

fn reads(path: &str) -> Value {
    json!([{ "type": "tool_use", "id": path, "name": "Read", "input": { "file_path": path } }])
}

fn main_agents_items(events: &[ThreadEventBody]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            ThreadEventBody::ItemCompleted { item, .. } => Some(item),
            _ => None,
        })
        .map(|item| match item {
            AgentItem::Message { text, .. } => text.clone(),
            AgentItem::Other { target, .. } => target.clone().unwrap_or_default(),
            other => format!("{other:?}"),
        })
        .collect()
}

async fn everything_before_is_read(harness: &Harness, launch: &Launch) {
    let input = json!({ "hook_event_name": "PostToolUse", "tool_name": "Read", "tool_input": {},
        "tool_response": {}, "tool_use_id": uuid::Uuid::new_v4().to_string() });
    hook(harness, launch, "kratos-post", input).await;
}

#[tokio::test]
async fn a_helpers_steps_are_not_the_main_agents_steps() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    for message in [
        said("m-1", "claude-opus-test", text("I'll ask a helper.")),
        helper_said(HELPER, "h-1", reads("src/helper_reads_this.rs")),
        helper_said(HELPER, "h-2", text("The helper found it.")),
        said("m-2", "claude-opus-test", text("It is in one place.")),
    ] {
        harness.emit(&launch, message).await;
    }
    harness.finish(&launch, &[A], json!({})).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    assert_eq!(
        main_agents_items(&harness.log().await),
        ["I'll ask a helper.", "It is in one place."]
    );
}

#[tokio::test]
async fn a_helpers_model_does_not_become_the_chats_model() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness
        .emit(&launch, said("m-1", "claude-opus-test", text("Looking.")))
        .await;
    harness
        .emit(&launch, helper_said(HELPER, "h-1", reads("a.rs")))
        .await;
    let usage = json!({ "input_tokens": 10, "output_tokens": 5,
        "iterations": [{ "input_tokens": 10, "output_tokens": 5,
            "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0 }] });
    let windows = json!({ "claude-opus-test": { "contextWindow": 1_000_000 },
        "claude-haiku-test": { "contextWindow": 200_000 } });
    harness
        .finish(
            &launch,
            &[A],
            json!({ "usage": usage, "modelUsage": windows }),
        )
        .await;
    let ended = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    let ThreadEventBody::TurnCompleted { context, .. } = ended else {
        unreachable!("only a completed turn was waited for");
    };
    assert_eq!(
        context.and_then(|usage| usage.context_window),
        Some(1_000_000)
    );
}

#[tokio::test]
async fn a_helper_still_working_after_the_turn_starts_no_turn_of_its_own() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.finish(&launch, &[A], json!({})).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    harness
        .emit(
            &launch,
            json!({ "type": "system", "subtype": "task_notification", "task_id": "helper-2",
                    "status": "completed", "summary": "The other helper is done" }),
        )
        .await;
    harness
        .emit(&launch, helper_said(HELPER, "h-1", reads("a.rs")))
        .await;
    everything_before_is_read(&harness, &launch).await;
    let turns = harness
        .log()
        .await
        .iter()
        .filter(|event| matches!(event, ThreadEventBody::TurnStarted { .. }))
        .count();
    assert_eq!(turns, 1, "only the turn the message started");
}

fn started(helper: &str, run: &str, is_backgrounded: bool) -> Value {
    json!({ "type": "system", "subtype": "task_started", "task_id": helper, "run_id": run,
            "tool_use_id": "toolu-agent", "description": "Find the width", "task_type": "local_agent",
            "is_backgrounded": is_backgrounded, "prompt": "Where is the width set?" })
}

fn notified(helper: &str, run: &str, status: &str, summary: &str) -> Value {
    json!({ "type": "system", "subtype": "task_notification", "task_id": helper, "run_id": run,
            "status": status, "summary": summary })
}

fn calls(tool_use_id: &str, tool: &str, input: Value) -> Value {
    let call = json!([{ "type": "tool_use", "id": tool_use_id, "name": tool, "input": input }]);
    said(tool_use_id, "claude-opus-test", call)
}

async fn hook(harness: &Harness, launch: &Launch, callback: &str, input: Value) {
    let id = format!("{callback}-{input}");
    let request = json!({ "subtype": "hook_callback", "callback_id": callback,
        "tool_use_id": input["tool_use_id"], "input": input });
    harness
        .call(
            launch,
            "test/ask",
            json!({ "requestId": id, "request": request }),
        )
        .await;
    assert_eq!(response(harness, launch, &id).await["continue"], true);
}

async fn stops_talking(harness: &Harness, launch: &Launch, last_words: &str) {
    let input = json!({ "hook_event_name": "SubagentStop", "agent_id": HELPER,
        "agent_type": "Explore", "last_assistant_message": last_words });
    hook(harness, launch, "kratos-helper-stopped", input).await;
}

async fn uses_tool(harness: &Harness, launch: &Launch, tool: &str, input: Value) {
    let input = json!({ "hook_event_name": "PostToolUse", "agent_id": HELPER, "tool_name": tool,
        "tool_use_id": "toolu-helper", "tool_input": input, "tool_response": {} });
    hook(harness, launch, "kratos-post", input).await;
}

async fn agent_call_returns(harness: &Harness, launch: &Launch, response: Value) {
    let input = json!({ "hook_event_name": "PostToolUse", "tool_name": "Agent",
        "tool_use_id": "toolu-agent", "tool_input": {}, "tool_response": response });
    hook(harness, launch, "kratos-post", input).await;
}

fn step(item: &AgentItem) -> String {
    match item {
        AgentItem::Command { command, .. } => format!("ran {command}"),
        AgentItem::Other { target, .. } => format!("used {}", target.clone().unwrap_or_default()),
        other => format!("{other:?}"),
    }
}

fn helper_story(events: &[ThreadEventBody]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            ThreadEventBody::HelperStarted { helper } => {
                Some(format!("{} starts", helper.name.as_str()))
            }
            ThreadEventBody::HelperModelKnown { model, .. } => {
                Some(format!("runs on {}", model.as_str()))
            }
            ThreadEventBody::HelperMessaged {
                direction, text, ..
            } => Some(match direction {
                HelperMessageDirection::ToHelper => format!("asked: {}", text.text),
                HelperMessageDirection::FromHelper => format!("replied: {}", text.text),
            }),
            ThreadEventBody::HelperStep { item, .. } => Some(step(item)),
            ThreadEventBody::HelperEnded { end, .. } => Some(match end {
                HelperEnd::Done => "done".to_owned(),
                HelperEnd::Failed { why } => format!("failed: {why}"),
                HelperEnd::Stopped => "stopped".to_owned(),
            }),
            _ => None,
        })
        .collect()
}

async fn story(harness: &Harness, launch: &Launch) -> Vec<String> {
    everything_before_is_read(harness, launch).await;
    helper_story(&harness.log().await)
}

#[tokio::test]
async fn a_background_helper_is_followed_after_the_turn_that_started_it() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.emit(&launch, started(HELPER, "run-1", true)).await;
    agent_call_returns(
        &harness,
        &launch,
        json!({ "status": "async_launched", "agentId": HELPER, "prompt": "Where is the width set?" }),
    )
    .await;
    harness.finish(&launch, &[A], json!({})).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    harness
        .emit(&launch, helper_said(HELPER, "h-1", reads("sidebar.rs")))
        .await;
    uses_tool(&harness, &launch, "Bash", json!({ "command": "rg width" })).await;
    stops_talking(&harness, &launch, "It is set in sidebar.rs.").await;
    harness
        .emit(
            &launch,
            notified(HELPER, "run-1", "completed", "Agent finished"),
        )
        .await;
    assert_eq!(
        story(&harness, &launch).await,
        [
            "Find the width starts",
            "asked: Where is the width set?",
            "runs on claude-haiku-test",
            "used sidebar.rs",
            "ran rg width",
            "replied: It is set in sidebar.rs.",
            "done",
        ]
    );
    assert!(main_agents_items(&harness.log().await).is_empty());
}

#[tokio::test]
async fn a_foreground_helper_ends_with_its_call_and_its_reply_is_kept_once() {
    let harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.emit(&launch, started(HELPER, "run-1", false)).await;
    stops_talking(&harness, &launch, "In sidebar.rs.").await;
    agent_call_returns(
        &harness,
        &launch,
        json!({ "status": "completed", "agentId": HELPER,
                "content": [{ "type": "text", "text": "In sidebar.rs." }] }),
    )
    .await;
    assert_eq!(
        story(&harness, &launch).await,
        [
            "Find the width starts",
            "asked: Where is the width set?",
            "replied: In sidebar.rs.",
            "done"
        ]
    );
}

#[tokio::test]
async fn a_report_that_was_handed_back_is_the_reply_and_not_the_closing_words() {
    let harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.emit(&launch, started(HELPER, "run-1", false)).await;
    let report = json!({ "message": "The full report." });
    let hand_back = json!([{ "type": "tool_use", "id": "toolu-helper", "name": "SubagentHandback",
        "input": report }]);
    harness
        .emit(&launch, helper_said(HELPER, "h-1", hand_back))
        .await;
    uses_tool(&harness, &launch, "SubagentHandback", report).await;
    stops_talking(&harness, &launch, "I sent my report.").await;
    agent_call_returns(
        &harness,
        &launch,
        json!({ "status": "completed", "agentId": HELPER,
                "content": [{ "type": "text", "text": "Handed back." }] }),
    )
    .await;
    assert_eq!(
        story(&harness, &launch).await[2..],
        [
            "runs on claude-haiku-test",
            "replied: The full report.",
            "done"
        ]
    );
}

#[tokio::test]
async fn a_follow_up_reaches_a_named_helper_and_late_news_of_its_first_run_changes_nothing() {
    let harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    let launching = json!({ "name": "width-finder", "prompt": "Where is the width set?" });
    let follow_up = json!({ "to": "width-finder", "message": "Check the tests too" });
    for message in [
        calls("toolu-agent", "Agent", launching),
        started(HELPER, "run-1", true),
        notified(HELPER, "run-1", "completed", "Agent finished"),
        calls("toolu-send", "SendMessage", follow_up),
        started(HELPER, "run-2", true),
        notified(HELPER, "run-1", "completed", "Agent finished"),
    ] {
        harness.emit(&launch, message).await;
    }
    let so_far = [
        "Find the width starts",
        "asked: Where is the width set?",
        "done",
        "asked: Check the tests too",
        "Find the width starts",
    ];
    assert_eq!(story(&harness, &launch).await, so_far);
    harness
        .emit(&launch, notified(HELPER, "run-2", "stopped", "Stopped"))
        .await;
    assert_eq!(story(&harness, &launch).await[so_far.len()..], ["stopped"]);
}

#[tokio::test]
async fn a_helper_that_fails_says_why_once() {
    let harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    for message in [
        started(HELPER, "run-1", true),
        json!({ "type": "system", "subtype": "task_updated", "task_id": HELPER, "run_id": "run-1",
                "patch": { "status": "failed", "error": "Out of tokens" } }),
        notified(HELPER, "run-1", "failed", "Agent failed"),
    ] {
        harness.emit(&launch, message).await;
    }
    assert_eq!(
        story(&harness, &launch).await[2..],
        ["failed: Out of tokens"]
    );
}

#[tokio::test]
async fn a_foreground_helper_stops_with_the_turn_and_a_background_one_with_claude() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.emit(&launch, started(HELPER, "run-1", false)).await;
    harness
        .emit(&launch, started("helper-2", "run-1", true))
        .await;
    harness.finish(&launch, &[A], json!({})).await;
    let ended = |event: &ThreadEventBody| {
        matches!(event, ThreadEventBody::HelperEnded { helper_id, end: HelperEnd::Stopped }
            if helper_id.as_str() == HELPER)
    };
    harness.wait_for(ended).await;
    assert_eq!(story(&harness, &launch).await.len(), 5);
    harness.exit(&launch, 1).await;
    harness
        .wait_for(|event| {
            matches!(event, ThreadEventBody::HelperEnded { helper_id, end: HelperEnd::Stopped }
                if helper_id.as_str() == "helper-2")
        })
        .await;
}

#[tokio::test]
async fn a_file_a_helper_changed_still_counts_among_the_turns_changes() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.emit(&launch, started(HELPER, "run-1", false)).await;
    uses_tool(
        &harness,
        &launch,
        "Edit",
        json!({ "file_path": "sidebar.rs" }),
    )
    .await;
    harness.finish(&launch, &[A], json!({})).await;
    let ended = harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    let ThreadEventBody::TurnCompleted { changes, .. } = ended else {
        unreachable!("only a completed turn was waited for");
    };
    assert_eq!(changes.files.len(), 1);
    assert!(main_agents_items(&harness.log().await).is_empty());
}

#[tokio::test]
async fn retiring_a_claude_session_does_not_leave_a_background_helper_working_forever() {
    let mut harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.emit(&launch, started(HELPER, "run-1", true)).await;
    harness.finish(&launch, &[A], json!({})).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;

    let next_settings = kratos_protocol::ThreadSettings {
        model: kratos_protocol::RequiredText::new("claude-sonnet-4-6"),
        ..Default::default()
    };
    harness
        .provider
        .set_settings(harness.thread_id.clone(), next_settings)
        .await
        .unwrap();

    let working = harness
        .store
        .call(|store| store.threads_with_working_helpers())
        .await
        .unwrap();
    let ended = harness
        .log()
        .await
        .into_iter()
        .any(|event| matches!(event, ThreadEventBody::HelperEnded { .. }));
    assert!(
        working.is_empty() && ended,
        "retiring the session left the background helper stuck as working: working={working:?}, ended={ended}"
    );
}

#[tokio::test]
async fn a_helpers_reply_is_kept_once_even_when_the_launching_call_returns_before_subagent_stop() {
    let harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.emit(&launch, started(HELPER, "run-1", false)).await;
    agent_call_returns(
        &harness,
        &launch,
        json!({ "status": "completed", "agentId": HELPER,
                "content": [{ "type": "text", "text": "In sidebar.rs." }] }),
    )
    .await;
    stops_talking(&harness, &launch, "In sidebar.rs.").await;
    assert_eq!(
        story(&harness, &launch).await,
        [
            "Find the width starts",
            "asked: Where is the width set?",
            "replied: In sidebar.rs.",
            "done",
        ]
    );
}

#[tokio::test]
async fn a_helpers_streamed_deltas_and_token_usage_do_not_leak_to_the_main_turn() {
    let harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.emit(&launch, started(HELPER, "run-1", false)).await;
    let (_, mut live) = harness.hub.watch_live(&harness.thread_id);
    harness
        .emit(
            &launch,
            json!({
                "type": "stream_event",
                "session_id": "s",
                "api_message_id": "msg_helper",
                "parent_tool_use_id": "toolu-agent",
                "agent_id": HELPER,
                "event": {
                    "type": "content_block_delta",
                    "delta": { "type": "text_delta", "text": "helper secret text" }
                }
            }),
        )
        .await;
    everything_before_is_read(&harness, &launch).await;
    let mut leaked = Vec::new();
    while let Ok(update) = live.try_recv() {
        if matches!(
            update,
            kratos_protocol::LiveUpdate::ReplyDelta { .. }
                | kratos_protocol::LiveUpdate::Context { .. }
        ) {
            leaked.push(update);
        }
    }
    assert!(
        leaked.is_empty(),
        "helper stream leaked to main turn: {leaked:?}"
    );
}

#[tokio::test]
async fn a_resumed_helper_tracks_its_new_tool_use_id_for_failures() {
    let harness = Harness::start(Options::default()).await;
    let launch = harness.begin(A, 1).await;
    harness.emit(&launch, started(HELPER, "run-1", false)).await;
    harness
        .emit(&launch, notified(HELPER, "run-1", "completed", "done"))
        .await;
    let mut second_run = started(HELPER, "run-2", false);
    second_run["tool_use_id"] = json!("toolu-agent-2");
    harness.emit(&launch, second_run).await;
    hook(
        &harness,
        &launch,
        "kratos-failed",
        json!({
            "hook_event_name": "PostToolUseFailure",
            "tool_name": "Agent",
            "tool_use_id": "toolu-agent-2",
            "tool_input": {},
            "error": "Boom"
        }),
    )
    .await;
    assert_eq!(
        story(&harness, &launch).await,
        [
            "Find the width starts",
            "asked: Where is the width set?",
            "done",
            "Find the width starts",
            "failed: Boom",
        ]
    );
}
