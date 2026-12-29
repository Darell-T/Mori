use std::collections::BTreeMap;
use std::time::Duration;

use kratos_protocol::{
    AgentItem, LiveUpdate, Question, QuestionId, QuestionOutcome, ThreadEventBody,
};
use serde_json::{Value, json};

use crate::harness::{Harness, Options};

const THREAD: &str = "thread-A";

fn asking() -> Value {
    json!({ "threadId": THREAD, "turnId": "turn-1", "completedAtMs": 0,
            "item": { "type": "agentMessage", "id": "reply-1", "delivery": "async",
                      "text": "Which database?\n- SQLite\n- Postgres\n\nWhich port?",
                      "questions": [{ "title": "Which database?", "options": ["SQLite", "Postgres"] },
                                    { "title": "Which port?", "options": null }] } })
}

async fn asked(harness: &mut Harness) -> Question {
    harness.emit("item/completed", asking()).await;
    let asked = harness
        .wait_for(|event| matches!(event, ThreadEventBody::QuestionAsked { .. }))
        .await;
    let ThreadEventBody::QuestionAsked { question } = asked else {
        unreachable!("wait_for picked a question");
    };
    question
}

fn answers() -> BTreeMap<String, Vec<String>> {
    BTreeMap::from([
        ("1".to_owned(), vec!["SQLite".to_owned()]),
        ("2".to_owned(), vec!["8080".to_owned()]),
    ])
}

const ANSWER: &str = "Which database?\nMy answer: SQLite\n\nWhich port?\nMy answer: 8080";

async fn waiting(harness: &Harness) -> Vec<QuestionId> {
    let questions = harness.details().await.questions;
    questions.into_iter().map(|question| question.id).collect()
}

async fn finish_turn(harness: &mut Harness) {
    harness.complete(THREAD, "turn-1", "completed").await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
}

#[tokio::test]
async fn questions_codex_puts_in_a_reply_become_a_question_and_not_a_message() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    harness
        .emit(
            "item/agentMessage/delta",
            json!({ "threadId": THREAD, "turnId": "turn-1", "itemId": "reply-1",
                    "delta": "Which database?" }),
        )
        .await;
    let question = asked(&mut harness).await;

    let titles: Vec<&str> = question
        .items
        .iter()
        .map(|item| item.question.as_str())
        .collect();
    assert_eq!(titles, ["Which database?", "Which port?"]);
    let options: Vec<&str> = question.items[0]
        .options
        .iter()
        .map(|option| option.label.as_str())
        .collect();
    assert_eq!(options, ["SQLite", "Postgres"]);
    assert!(question.items.iter().all(|item| item.allows_other));

    let snapshot = harness.hub.watch_live(&harness.thread_id).0;
    assert!(
        !matches!(&snapshot, Some(LiveUpdate::Snapshot { replies, .. }) if !replies.is_empty()),
        "the plain copy is gone: {snapshot:?}"
    );
    harness.complete(THREAD, "turn-1", "completed").await;
    loop {
        match harness.next_event().await.event {
            ThreadEventBody::ItemCompleted {
                item: AgentItem::Message { text, .. },
                ..
            } => panic!("the plain copy was kept: {text}"),
            ThreadEventBody::TurnCompleted { .. } => break,
            _ => {}
        }
    }
}

#[tokio::test]
async fn an_answer_joins_the_running_turn_as_one_message() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    let question = asked(&mut harness).await;

    let outcome = harness
        .provider
        .answer(question.id, answers(), None)
        .await
        .unwrap();

    assert_eq!(outcome, QuestionOutcome::Answered);
    let steer = &harness.held("turn/steer", 1).await[0]["params"];
    assert_eq!(steer["input"][0]["text"], ANSWER);
    assert!(waiting(&harness).await.is_empty());
}

#[tokio::test]
async fn an_answer_after_the_turn_and_a_restart_is_the_next_message() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    let question = asked(&mut harness).await;
    finish_turn(&mut harness).await;
    assert_eq!(waiting(&harness).await, std::slice::from_ref(&question.id));

    let (root, thread_id) = harness.stop().await;
    let mut harness = Harness::start_in(root, Options::default(), Some(thread_id)).await;
    assert_eq!(waiting(&harness).await, std::slice::from_ref(&question.id));

    harness
        .provider
        .answer(question.id.clone(), answers(), None)
        .await
        .unwrap();
    let started = harness.held("turn/start", 1).await;
    assert_eq!(started[0]["params"]["input"][0]["text"], ANSWER);
    harness
        .provider
        .answer(question.id, answers(), None)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(harness.held("turn/start", 1).await.len(), 1);
}

#[tokio::test]
async fn skipping_sends_nothing() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    let question = asked(&mut harness).await;
    finish_turn(&mut harness).await;
    let before = harness.turn_requests().await.len();

    let outcome = harness
        .provider
        .answer(question.id, BTreeMap::new(), None)
        .await
        .unwrap();

    assert!(
        matches!(outcome, QuestionOutcome::Closed { .. }),
        "{outcome:?}"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(harness.turn_requests().await.len(), before);
    assert!(waiting(&harness).await.is_empty());
}

#[tokio::test]
async fn a_turn_the_user_did_not_write_closes_the_question() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    asked(&mut harness).await;
    finish_turn(&mut harness).await;

    harness
        .running_turn_as("b", "turn-2", kratos_protocol::MessageOrigin::FinishedPlan)
        .await;

    assert!(waiting(&harness).await.is_empty());
}

#[tokio::test]
async fn the_users_own_message_closes_the_question() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    asked(&mut harness).await;
    finish_turn(&mut harness).await;

    harness.send("b", "Never mind, use a file").await;

    harness
        .wait_for(|event| matches!(event, ThreadEventBody::QuestionClosed { .. }))
        .await;
    assert!(waiting(&harness).await.is_empty());
}
