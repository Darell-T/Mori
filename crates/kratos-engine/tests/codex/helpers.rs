use kratos_protocol::{AgentItem, Helper, HelperEnd, HelperMessageDirection, ThreadEventBody};
use serde_json::{Value, json};

use crate::harness::{Harness, Options};

const CHAT: &str = "thread-A";
const HELPER: &str = "helper-1";
const NESTED: &str = "helper-2";

fn collab(tool: &str, receiver: &str, prompt: &str) -> Value {
    json!({ "type": "collabAgentToolCall", "id": format!("{tool}-{receiver}"), "tool": tool,
            "status": "completed", "senderThreadId": CHAT, "receiverThreadIds": [receiver],
            "prompt": prompt, "model": "helper-model", "agentsStates": {} })
}

fn activity(kind: &str, receiver: &str, path: &str) -> Value {
    json!({ "type": "subAgentActivity", "id": format!("{kind}-{receiver}"), "kind": kind,
            "agentThreadId": receiver, "agentPath": path })
}

fn command(id: &str) -> Value {
    json!({ "type": "commandExecution", "id": id, "command": "cargo test", "commandActions": [],
            "cwd": "/work", "status": "completed", "exitCode": 0, "aggregatedOutput": "ok" })
}

fn reply(text: &str) -> Value {
    json!({ "type": "agentMessage", "id": "helper-reply", "text": text })
}

async fn item(harness: &mut Harness, native_id: &str, item: Value) {
    let params =
        json!({ "threadId": native_id, "turnId": "turn-1", "completedAtMs": 0, "item": item });
    harness.emit("item/completed", params).await;
}

async fn turn_began(harness: &mut Harness, native_id: &str) {
    let turn = json!({ "id": "helper-turn", "items": [], "status": "inProgress" });
    harness
        .emit(
            "turn/started",
            json!({ "threadId": native_id, "turn": turn }),
        )
        .await;
}

fn id_of(item: &AgentItem) -> &str {
    match item {
        AgentItem::Command { id, .. } | AgentItem::Other { id, .. } => id,
        _ => unreachable!("these tests only run commands and start helpers: {item:?}"),
    }
}

fn started_line(helper: &Helper) -> String {
    let name = helper.name.as_str();
    helper.launched_by.as_ref().map_or_else(
        || format!("started {name}"),
        |launcher| format!("{} started {name}", launcher.as_str()),
    )
}

fn end_line(end: &HelperEnd) -> String {
    match end {
        HelperEnd::Done => "done".into(),
        HelperEnd::Failed { why } => format!("failed {why}"),
        HelperEnd::Stopped => "stopped".into(),
    }
}

fn message_line(direction: &HelperMessageDirection, text: &str) -> String {
    match direction {
        HelperMessageDirection::ToHelper => format!("asked {text}"),
        HelperMessageDirection::FromHelper => format!("replied {text}"),
    }
}

fn told(event: &ThreadEventBody) -> Option<String> {
    Some(match event {
        ThreadEventBody::HelperStarted { helper } => started_line(helper),
        ThreadEventBody::HelperModelKnown { model, .. } => format!("model {}", model.as_str()),
        ThreadEventBody::HelperMessaged {
            direction, text, ..
        } => message_line(direction, &text.text),
        ThreadEventBody::HelperStep { item, .. } => format!("step {}", id_of(item)),
        ThreadEventBody::HelperEnded { end, .. } => end_line(end),
        ThreadEventBody::ItemCompleted { item, .. } => format!("main agent {}", id_of(item)),
        ThreadEventBody::TurnCompleted { .. } => "main agent finished".into(),
        _ => return None,
    })
}

async fn expect_story(harness: &mut Harness, expected: &[&str]) {
    let mut story = Vec::new();
    while story.len() < expected.len() {
        story.extend(told(&harness.next_event().await.event));
    }
    assert_eq!(story, expected);
}

async fn started() -> Harness {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    harness
}

#[tokio::test]
async fn a_helpers_work_is_saved_apart_from_the_main_agents() {
    let mut harness = started().await;
    item(
        &mut harness,
        CHAT,
        collab("spawnAgent", HELPER, "Find the bug"),
    )
    .await;
    turn_began(&mut harness, HELPER).await;
    item(&mut harness, HELPER, command("look")).await;
    item(&mut harness, HELPER, reply("It is in the parser")).await;
    harness.complete(HELPER, "helper-turn", "completed").await;
    item(&mut harness, CHAT, command("own")).await;
    harness.complete(CHAT, "turn-1", "completed").await;

    expect_story(
        &mut harness,
        &[
            "started Find the bug",
            "model helper-model",
            "asked Find the bug",
            "step look",
            "replied It is in the parser",
            "done",
            "main agent own",
            "main agent finished",
        ],
    )
    .await;
}

#[tokio::test]
async fn news_that_comes_before_the_helper_is_announced_is_kept() {
    let mut harness = started().await;
    turn_began(&mut harness, HELPER).await;
    item(&mut harness, HELPER, command("look")).await;
    harness.complete(HELPER, "helper-turn", "completed").await;
    let announced = activity("started", HELPER, "/root/find_the_bug");
    item(&mut harness, CHAT, announced).await;

    expect_story(&mut harness, &["started find the bug", "step look", "done"]).await;
}

#[tokio::test]
async fn a_follow_up_puts_a_finished_helper_back_to_work() {
    let mut harness = started().await;
    item(
        &mut harness,
        CHAT,
        collab("spawnAgent", HELPER, "Find the bug"),
    )
    .await;
    turn_began(&mut harness, HELPER).await;
    harness.complete(HELPER, "helper-turn", "completed").await;
    item(
        &mut harness,
        CHAT,
        collab("sendInput", HELPER, "Look again"),
    )
    .await;
    turn_began(&mut harness, HELPER).await;
    item(&mut harness, HELPER, reply("Found it")).await;
    harness.complete(HELPER, "helper-turn", "interrupted").await;

    expect_story(
        &mut harness,
        &[
            "started Find the bug",
            "model helper-model",
            "asked Find the bug",
            "done",
            "asked Look again",
            "started Find the bug",
            "replied Found it",
            "stopped",
        ],
    )
    .await;
}

#[tokio::test]
async fn a_helper_started_by_a_helper_names_its_launcher() {
    let mut harness = started().await;
    item(
        &mut harness,
        CHAT,
        activity("started", HELPER, "/root/builder"),
    )
    .await;
    turn_began(&mut harness, HELPER).await;
    let nested = activity("started", NESTED, "/root/builder/checker");
    item(&mut harness, HELPER, nested).await;

    expect_story(
        &mut harness,
        &["started builder", "helper-1 started checker"],
    )
    .await;
}

#[tokio::test]
async fn a_working_helper_is_stopped_when_codex_exits() {
    let mut harness = started().await;
    item(
        &mut harness,
        CHAT,
        activity("started", HELPER, "/root/builder"),
    )
    .await;
    turn_began(&mut harness, HELPER).await;
    expect_story(&mut harness, &["started builder"]).await;

    harness.exit_fake(1).await;

    expect_story(&mut harness, &["stopped"]).await;
}

#[tokio::test]
async fn closing_a_helper_thread_stops_the_working_helper() {
    let mut harness = started().await;
    item(
        &mut harness,
        CHAT,
        activity("started", HELPER, "/root/builder"),
    )
    .await;
    turn_began(&mut harness, HELPER).await;
    expect_story(&mut harness, &["started builder"]).await;

    harness
        .emit("thread/closed", json!({ "threadId": HELPER }))
        .await;
    item(&mut harness, CHAT, command("own")).await;

    let mut story = Vec::new();
    while !story.iter().any(|line| line == "main agent own") {
        story.extend(told(&harness.next_event().await.event));
    }
    assert_eq!(story, ["stopped", "main agent own"]);
}

#[tokio::test]
async fn closing_an_idle_main_thread_stops_any_working_helper() {
    let mut harness = started().await;
    item(
        &mut harness,
        CHAT,
        activity("started", HELPER, "/root/builder"),
    )
    .await;
    turn_began(&mut harness, HELPER).await;
    harness.complete(CHAT, "turn-1", "completed").await;
    expect_story(&mut harness, &["started builder", "main agent finished"]).await;

    harness
        .emit("thread/closed", json!({ "threadId": CHAT }))
        .await;

    expect_story(&mut harness, &["stopped"]).await;
}

#[tokio::test]
async fn a_failed_spawn_agent_call_does_not_leave_a_helper_working_forever() {
    let mut harness = started().await;
    let mut failed_spawn = collab("spawnAgent", HELPER, "Find the bug");
    failed_spawn["status"] = json!("failed");
    item(&mut harness, CHAT, failed_spawn).await;
    harness.complete(CHAT, "turn-1", "completed").await;

    expect_story(
        &mut harness,
        &["main agent spawnAgent-helper-1", "main agent finished"],
    )
    .await;
}

#[tokio::test]
async fn held_helper_news_comes_after_the_helpers_model_and_initial_prompt() {
    let mut harness = started().await;
    turn_began(&mut harness, HELPER).await;
    item(&mut harness, HELPER, command("look")).await;
    harness.complete(HELPER, "helper-turn", "completed").await;
    item(
        &mut harness,
        CHAT,
        collab("spawnAgent", HELPER, "Find the bug"),
    )
    .await;

    expect_story(
        &mut harness,
        &[
            "started Find the bug",
            "model helper-model",
            "asked Find the bug",
            "step look",
            "done",
        ],
    )
    .await;
}
