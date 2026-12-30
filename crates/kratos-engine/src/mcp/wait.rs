use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use kratos_api_client::ClientError;
use kratos_protocol::{
    AgentItem, Approval, PauseReason, Question, Seq, ThreadDetails, ThreadEventBody, ThreadId,
    TurnOutcome,
};
use serde::Serialize;

use super::Call;

const CANCEL_CHECK: Duration = Duration::from_secs(1);

#[derive(Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(super) enum WaitOutcome {
    Idle,
    Archived,
    WaitingForInput {
        approvals: Vec<Approval>,
        questions: Vec<Question>,
    },
    Paused {
        reason: PauseReason,
    },
    TurnEnded {
        outcome: TurnOutcome,
        reply: Option<String>,
    },
    TimedOut {
        last_seq: Seq,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WaitResult {
    pub(super) thread_id: ThreadId,
    #[serde(flatten)]
    pub(super) outcome: WaitOutcome,
    #[serde(skip)]
    pub(super) settled_seq: Seq,
    #[serde(skip)]
    pub(super) own_helper: bool,
}

pub(super) fn all(
    call: &Call,
    mut threads: Vec<ThreadDetails>,
    deadline: Instant,
) -> Result<Vec<WaitResult>, String> {
    let wait_one = |details: ThreadDetails| {
        let thread_id = details.thread.id.clone();
        let own_helper = details
            .helper_of
            .as_ref()
            .is_some_and(|role| role.parent == call.caller.thread_id);
        let (outcome, settled_seq) = wait(call, details, deadline)?;
        Ok(WaitResult {
            thread_id,
            outcome,
            settled_seq,
            own_helper,
        })
    };
    if threads.len() == 1 {
        return wait_one(threads.remove(0)).map(|result| vec![result]);
    }
    std::thread::scope(|scope| {
        let mut pending = Vec::with_capacity(threads.len());
        for details in threads {
            let handle = std::thread::Builder::new()
                .spawn_scoped(scope, move || wait_one(details))
                .map_err(|error| format!("Cannot start wait: {error}"))?;
            pending.push(handle);
        }
        pending
            .into_iter()
            .map(|handle| handle.join().map_err(|_| "Thread wait failed".to_owned())?)
            .collect()
    })
}

fn wait(
    call: &Call,
    details: ThreadDetails,
    deadline: Instant,
) -> Result<(WaitOutcome, Seq), String> {
    let thread_id = details.thread.id.clone();
    let mut last_seq = details.last_seq;
    if let Some(outcome) = settled(details) {
        return Ok((outcome, last_seq));
    }
    let mut follower = call.caller.client.follow(thread_id, last_seq);
    let mut reply = None;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        if call.cancelled.load(Ordering::Relaxed) {
            return Err("Cancelled".to_owned());
        }
        let event = match follower.next_event(left.min(CANCEL_CHECK)) {
            Ok(event) => event,
            Err(ClientError::TimedOut(_)) => continue,
            Err(error) => return Err(format!("Kratos is unreachable: {error}")),
        };
        last_seq = event.seq;
        if let Some(outcome) = apply_event(&mut reply, event.event) {
            return Ok((outcome, last_seq));
        }
    }
    Ok((WaitOutcome::TimedOut { last_seq }, last_seq))
}

fn apply_event(reply: &mut Option<String>, event: ThreadEventBody) -> Option<WaitOutcome> {
    match event {
        ThreadEventBody::ItemCompleted {
            item: AgentItem::Message { text, .. },
            ..
        } => {
            *reply = Some(text);
            None
        }
        ThreadEventBody::TurnCompleted { outcome, .. } => Some(WaitOutcome::TurnEnded {
            outcome,
            reply: reply.take(),
        }),
        ThreadEventBody::ApprovalRequested { approval } => Some(WaitOutcome::WaitingForInput {
            approvals: vec![approval],
            questions: Vec::new(),
        }),
        ThreadEventBody::QuestionAsked { question } => Some(WaitOutcome::WaitingForInput {
            approvals: Vec::new(),
            questions: vec![question],
        }),
        ThreadEventBody::ThreadPaused { reason } => Some(WaitOutcome::Paused { reason }),
        ThreadEventBody::ThreadArchived => Some(WaitOutcome::Archived),
        ThreadEventBody::UserMessage { .. }
        | ThreadEventBody::MessageQueued { .. }
        | ThreadEventBody::HandedOff { .. }
        | ThreadEventBody::ContextCompacted { .. }
        | ThreadEventBody::CompactFailed { .. }
        | ThreadEventBody::HelperStarted { .. }
        | ThreadEventBody::HelperModelKnown { .. }
        | ThreadEventBody::HelperMessaged { .. }
        | ThreadEventBody::HelperStep { .. }
        | ThreadEventBody::HelperEnded { .. }
        | ThreadEventBody::WorkProven { .. }
        | ThreadEventBody::ReviewChanged { .. }
        | ThreadEventBody::ReviewChoiceChanged { .. }
        | ThreadEventBody::AdvisorChanged { .. }
        | ThreadEventBody::MessageStatusChanged { .. }
        | ThreadEventBody::TurnStarted { .. }
        | ThreadEventBody::ItemCompleted { .. }
        | ThreadEventBody::ApprovalDecided { .. }
        | ThreadEventBody::ApprovalClosed { .. }
        | ThreadEventBody::QuestionAnswered { .. }
        | ThreadEventBody::QuestionClosed { .. }
        | ThreadEventBody::ThreadResumed
        | ThreadEventBody::ThreadRestored
        | ThreadEventBody::SettingsChanged { .. }
        | ThreadEventBody::ProviderError { .. }
        | ThreadEventBody::ContinuationChanged { .. }
        | ThreadEventBody::ProviderSession { .. } => None,
    }
}

fn settled(details: ThreadDetails) -> Option<WaitOutcome> {
    if !details.approvals.is_empty() || !details.questions.is_empty() {
        return Some(WaitOutcome::WaitingForInput {
            approvals: details.approvals,
            questions: details.questions,
        });
    }
    if let Some(reason) = details.paused {
        return Some(WaitOutcome::Paused { reason });
    }
    (details.running_turn.is_none() && details.queue.is_empty()).then_some(WaitOutcome::Idle)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use axum::extract::WebSocketUpgrade;
    use axum::extract::ws::Message;
    use axum::{Router, routing};
    use kratos_api_client::Client;
    use serde_json::{Value, json};

    use super::*;
    use crate::mcp::Caller;

    fn busy(id: &str) -> ThreadDetails {
        serde_json::from_value(json!({
            "id": id, "workspaceId": "workspace", "title": "work", "provider": "codex",
            "createdAt": "2026-10-30T12:00:00.000Z", "updatedAt": "2026-10-30T12:00:00.000Z",
            "place": { "kind": "projectFolder" },
            "settings": { "model": null, "permission": "askMe", "planMode": false,
                          "contextLimitTokens": null },
            "runningTurn": "turn", "paused": null, "queue": [], "drafts": [], "approvals": [],
            "questions": [], "lastSeq": 10
        }))
        .unwrap()
    }

    async fn after_events(events: Vec<Value>) -> Value {
        let results = after_subscriptions(vec![busy("target")], events).await;
        json!(results[0].outcome)
    }

    async fn after_subscriptions(
        threads: Vec<ThreadDetails>,
        events: Vec<Value>,
    ) -> Vec<WaitResult> {
        let subscribed = Arc::new(tokio::sync::Barrier::new(threads.len()));
        let expected_seq = Seq::new(10 + events.len() as u64);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Client::new(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let app = Router::new().route(
            "/api/events",
            routing::get(move |upgrade: WebSocketUpgrade| async move {
                upgrade.on_upgrade(move |mut socket| async move {
                    let Some(Ok(Message::Text(subscription))) = socket.recv().await else {
                        panic!("the follower must subscribe before reading events");
                    };
                    let request: Value = serde_json::from_str(&subscription).unwrap();
                    assert_eq!(request["type"], "subscribe");
                    assert_eq!(request["after"], 10);
                    subscribed.wait().await;
                    for (index, event) in events.into_iter().enumerate() {
                        let message = json!({ "type": "event", "event": {
                            "threadId": request["threadId"], "seq": index + 11,
                            "at": "2026-10-30T12:00:00.000Z", "event": event
                        }});
                        socket
                            .send(Message::Text(message.to_string().into()))
                            .await
                            .unwrap();
                    }
                })
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let outcome = tokio::task::spawn_blocking(move || {
            let caller = Caller::new(client, ThreadId::new("caller".to_owned()));
            let cancelled = AtomicBool::new(false);
            let call = Call {
                caller: &caller,
                cancelled: &cancelled,
            };
            let results = all(&call, threads, Instant::now() + Duration::from_secs(5)).unwrap();
            for result in &results {
                assert_eq!(result.settled_seq, expected_seq);
            }
            results
        })
        .await
        .unwrap();
        server.abort();
        outcome
    }

    #[tokio::test]
    async fn a_batch_subscribes_to_both_threads_before_either_can_finish() {
        let results = after_subscriptions(
            vec![busy("b"), busy("a")],
            vec![json!({ "kind": "thread.archived" })],
        )
        .await;
        assert_eq!(
            json!(results),
            json!([
                {"threadId": "b", "state": "archived"},
                {"threadId": "a", "state": "archived"}
            ])
        );
    }

    #[tokio::test]
    async fn a_wait_keeps_the_latest_reply_across_unrelated_events_until_the_turn_ends() {
        let outcome = after_events(vec![
            json!({ "kind": "item.completed", "turnId": "turn",
                    "item": { "type": "message", "id": "first", "text": "Earlier." } }),
            json!({ "kind": "item.completed", "turnId": "turn",
                    "item": { "type": "message", "id": "last", "text": "Latest. 日本語" } }),
            json!({ "kind": "user.message", "text": "An unrelated message" }),
            json!({ "kind": "turn.completed", "turnId": "turn", "outcome": "failed",
                    "error": "provider stopped", "context": null,
                    "changes": { "files": [], "editedSinceCommand": false, "ranCommand": false } }),
        ])
        .await;

        assert_eq!(
            outcome,
            json!({ "state": "turnEnded", "reply": "Latest. 日本語",
                                   "outcome": { "outcome": "failed", "error": "provider stopped" } })
        );
    }

    #[tokio::test]
    async fn a_wait_ends_for_a_question_or_pause_before_the_turn_completes() {
        let question = json!({ "id": "question", "turnId": "turn", "items": [], "blocking": true });
        assert_eq!(
            after_events(vec![
                json!({ "kind": "question.asked", "question": question })
            ])
            .await,
            json!({ "state": "waitingForInput", "approvals": [], "questions": [question] })
        );
        assert_eq!(
            after_events(vec![
                json!({ "kind": "thread.paused", "reason": "interrupted" })
            ])
            .await,
            json!({ "state": "paused", "reason": { "reason": "interrupted" } })
        );
        assert_eq!(
            after_events(vec![json!({ "kind": "thread.archived" })]).await,
            json!({ "state": "archived" })
        );
    }
}
