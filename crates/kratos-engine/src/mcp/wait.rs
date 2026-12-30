use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use kratos_api_client::{ClientError, ThreadFollower};
use kratos_protocol::{
    Approval, ClaimHelperDelivery, DeliveryOutcome, HelperDeliveryClaim, HelperRunState,
    PauseReason, Question, QuestionId, Seq, ThreadDetails, ThreadEvent, ThreadEventBody, ThreadId,
    TurnOutcome, routes,
};
use serde::Serialize;

use super::Call;
use super::tools::{events_until, parse};
use crate::helper_threads::LastHeard;

const CANCEL_CHECK: Duration = Duration::from_secs(1);
const RUN_END_CHECK: Duration = Duration::from_millis(50);

const ALREADY_WAITED: &str =
    "Another wait_for_turn call already returned this result. Use read_thread to see it again.";
const ALREADY_FOLLOWED: &str =
    "This helper's report already went to you as a message. Use read_thread to see it again.";
const STALE_RUN: &str = "This helper already started a newer run before this batch finished. Use read_thread or wait_for_turn again.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Waited {
    OwnHelper,
    OtherThread,
}

impl Waited {
    fn may_still_continue(self, outcome: &WaitOutcome) -> bool {
        self == Waited::OwnHelper
            && matches!(
                outcome,
                WaitOutcome::Paused { .. } | WaitOutcome::TurnEnded { .. }
            )
    }
}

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
        #[serde(skip_serializing_if = "Option::is_none")]
        reply: Option<String>,
    },
    TurnEnded {
        outcome: TurnOutcome,
        reply: Option<String>,
    },
    AlreadyDelivered {
        note: &'static str,
    },
    Stale {
        note: &'static str,
    },
    TimedOut {
        last_seq: Seq,
    },
}

impl WaitOutcome {
    fn is_success(&self) -> bool {
        matches!(
            self,
            WaitOutcome::TurnEnded {
                outcome: TurnOutcome::Completed,
                ..
            }
        )
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WaitResult {
    pub(super) thread_id: ThreadId,
    #[serde(flatten)]
    pub(super) outcome: WaitOutcome,
    #[serde(skip)]
    settled_seq: Seq,
    #[serde(skip)]
    kind: Waited,
}

impl WaitResult {
    pub(super) fn claims(&self) -> Vec<HelperDeliveryClaim> {
        if self.kind == Waited::OtherThread {
            return Vec::new();
        }
        let deliveries = match &self.outcome {
            WaitOutcome::TurnEnded { .. } | WaitOutcome::Paused { .. } => {
                vec![ClaimHelperDelivery::RunEnd {
                    settled_seq: self.settled_seq,
                }]
            }
            WaitOutcome::WaitingForInput { questions, .. } => questions
                .iter()
                .filter(|question| question.blocking)
                .map(|question| ClaimHelperDelivery::Question {
                    question_id: question.id.clone(),
                })
                .collect(),
            WaitOutcome::Idle
            | WaitOutcome::TimedOut { .. }
            | WaitOutcome::Archived
            | WaitOutcome::AlreadyDelivered { .. }
            | WaitOutcome::Stale { .. } => Vec::new(),
        };
        deliveries
            .into_iter()
            .map(|delivery| HelperDeliveryClaim {
                helper: self.thread_id.clone(),
                delivery,
            })
            .collect()
    }

    pub(super) fn apply_delivery(
        &mut self,
        delivery: &ClaimHelperDelivery,
        outcome: DeliveryOutcome,
    ) {
        if outcome == DeliveryOutcome::Claimed {
            return;
        }
        match delivery {
            ClaimHelperDelivery::RunEnd { .. } => {
                self.outcome = settled_elsewhere(outcome);
            }
            ClaimHelperDelivery::Question { question_id } => {
                self.drop_delivered_question(question_id, outcome);
            }
        }
    }

    fn drop_delivered_question(&mut self, id: &QuestionId, outcome: DeliveryOutcome) {
        let WaitOutcome::WaitingForInput {
            approvals,
            questions,
        } = &mut self.outcome
        else {
            return;
        };
        questions.retain(|question| &question.id != id);
        if approvals.is_empty() && questions.is_empty() {
            self.outcome = settled_elsewhere(outcome);
        }
    }
}

fn settled_elsewhere(outcome: DeliveryOutcome) -> WaitOutcome {
    match outcome {
        DeliveryOutcome::AlreadyClaimedByWait => WaitOutcome::AlreadyDelivered {
            note: ALREADY_WAITED,
        },
        DeliveryOutcome::AlreadyDeliveredByFollow => WaitOutcome::AlreadyDelivered {
            note: ALREADY_FOLLOWED,
        },
        DeliveryOutcome::NoSuchRun => WaitOutcome::Stale { note: STALE_RUN },
        DeliveryOutcome::Claimed => WaitOutcome::AlreadyDelivered {
            note: ALREADY_WAITED,
        },
    }
}

pub(super) fn all(
    call: &Call,
    mut threads: Vec<ThreadDetails>,
    deadline: Instant,
) -> Result<Vec<WaitResult>, String> {
    let wait_one = |details: ThreadDetails| {
        let thread_id = details.thread.id.clone();
        let kind = match &details.helper_of {
            Some(role) if role.parent == call.caller.thread_id => Waited::OwnHelper,
            _ => Waited::OtherThread,
        };
        let (outcome, settled_seq) = wait(call, details, kind, deadline)?;
        Ok(WaitResult {
            thread_id,
            outcome,
            settled_seq,
            kind,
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
    kind: Waited,
    deadline: Instant,
) -> Result<(WaitOutcome, Seq), String> {
    let is_working = details.helper_run.is_working();
    let mut watch = Watch {
        call,
        kind,
        thread_id: details.thread.id.clone(),
        initial_seq: details.last_seq,
        last_seq: details.last_seq,
        run: details.helper_run.clone(),
        heard: LastHeard::default(),
        undecided: None,
    };
    if let Some(outcome) = settled(details) {
        if !is_working || !kind.may_still_continue(&outcome) {
            let outcome = watch.with_paused_reply(outcome)?;
            return Ok((outcome, watch.last_seq));
        }
        watch.undecided = Some(outcome);
    }
    let client = &call.caller.client;
    let mut follower = client.follow(watch.thread_id.clone(), watch.last_seq);
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        if call.cancelled.load(Ordering::Relaxed) {
            return Err("Cancelled".to_owned());
        }
        if let Some(outcome) = watch.next_outcome(&mut follower, left)? {
            return Ok((outcome, watch.last_seq));
        }
    }
    let last_seq = watch.last_seq;
    Ok((WaitOutcome::TimedOut { last_seq }, last_seq))
}

struct Watch<'a> {
    call: &'a Call<'a>,
    kind: Waited,
    thread_id: ThreadId,
    initial_seq: Seq,
    last_seq: Seq,
    run: HelperRunState,
    heard: LastHeard,
    undecided: Option<WaitOutcome>,
}

impl Watch<'_> {
    fn next_outcome(
        &mut self,
        follower: &mut ThreadFollower,
        left: Duration,
    ) -> Result<Option<WaitOutcome>, String> {
        let check = if self.undecided.is_none() {
            CANCEL_CHECK
        } else if self.run_ended()? {
            return self
                .undecided
                .take()
                .map(|outcome| self.with_paused_reply(outcome))
                .transpose();
        } else {
            RUN_END_CHECK
        };
        match follower.next_event(left.min(check)) {
            Ok(event) => self.take_in(event),
            Err(ClientError::TimedOut(_)) => Ok(None),
            Err(error) => Err(format!("Kratos is unreachable: {error}")),
        }
    }

    fn run_ended(&mut self) -> Result<bool, String> {
        let details: ThreadDetails = parse(self.call.get(&routes::thread(&self.thread_id))?)?;
        if let Some(ours) = self.run.run_id()
            && details.helper_run.run_id().is_some_and(|now| now != ours)
        {
            return Ok(true);
        }
        if self.run == HelperRunState::None {
            self.run = details.helper_run.clone();
        }
        Ok(!details.helper_run.is_working() && details.last_seq <= self.last_seq)
    }

    fn take_in(&mut self, event: ThreadEvent) -> Result<Option<WaitOutcome>, String> {
        self.last_seq = event.seq;
        if matches!(event.event, ThreadEventBody::TurnStarted { .. }) {
            self.undecided = None;
        }
        let Some(outcome) = self.outcome_of(&event.event)? else {
            self.heard.hear(event.event);
            return Ok(None);
        };
        if self.kind.may_still_continue(&outcome) {
            if self.undecided.as_ref().is_none_or(WaitOutcome::is_success) {
                self.undecided = Some(outcome);
            }
            return Ok(None);
        }
        Ok(Some(outcome))
    }

    fn with_paused_reply(&self, outcome: WaitOutcome) -> Result<WaitOutcome, String> {
        match outcome {
            WaitOutcome::Paused {
                reason,
                reply: None,
            } if self.kind == Waited::OwnHelper => Ok(WaitOutcome::Paused {
                reason,
                reply: self.reply()?,
            }),
            other => Ok(other),
        }
    }

    fn reply(&self) -> Result<Option<String>, String> {
        if let Some(words) = self.heard.words() {
            return Ok(Some(words.to_owned()));
        }
        let Some(started_after) = self.run.started_after() else {
            return Ok(self.heard.latest().map(str::to_owned));
        };
        if self.initial_seq <= started_after {
            return Ok(self.heard.latest().map(str::to_owned));
        }
        let stored = events_until(self.call, &self.thread_id, started_after, self.last_seq)?;
        Ok(LastHeard::from_events(stored).latest().map(str::to_owned))
    }

    fn outcome_of(&self, event: &ThreadEventBody) -> Result<Option<WaitOutcome>, String> {
        Ok(match event {
            ThreadEventBody::TurnCompleted { outcome, .. } => Some(WaitOutcome::TurnEnded {
                outcome: outcome.clone(),
                reply: self.reply()?,
            }),
            ThreadEventBody::ApprovalRequested { approval } => Some(WaitOutcome::WaitingForInput {
                approvals: vec![approval.clone()],
                questions: Vec::new(),
            }),
            ThreadEventBody::QuestionAsked { question } => Some(WaitOutcome::WaitingForInput {
                approvals: Vec::new(),
                questions: vec![question.clone()],
            }),
            ThreadEventBody::ThreadPaused { reason } => Some(WaitOutcome::Paused {
                reason: reason.clone(),
                reply: (self.kind == Waited::OwnHelper)
                    .then(|| self.reply())
                    .transpose()?
                    .flatten(),
            }),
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
        })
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
        return Some(WaitOutcome::Paused {
            reason,
            reply: None,
        });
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

    #[test]
    fn apply_delivery_handles_paused_questions_and_stale_runs() {
        let question = |id: &str, blocking: bool| -> Question {
            serde_json::from_value(json!({
                "id": id, "turnId": "turn", "items": [], "blocking": blocking
            }))
            .unwrap()
        };
        let approval = Approval {
            id: kratos_protocol::ApprovalId::new("a1".to_owned()),
            turn_id: kratos_protocol::TurnId::new("turn".to_owned()),
            item_id: None,
            request: kratos_protocol::ApprovalRequest::Command {
                command: "cargo test".to_owned(),
                cwd: None,
                reason: None,
                access: kratos_protocol::ExtraAccess::default(),
            },
            why: kratos_protocol::AskReason::AskEveryAction,
        };
        let make = |outcome| WaitResult {
            thread_id: ThreadId::new("h".to_owned()),
            outcome,
            settled_seq: Seq::new(10),
            kind: Waited::OwnHelper,
        };

        let mut paused = make(WaitOutcome::Paused {
            reason: PauseReason::Interrupted,
            reply: Some("halfway".to_owned()),
        });
        paused.apply_delivery(
            &ClaimHelperDelivery::RunEnd {
                settled_seq: Seq::new(10),
            },
            DeliveryOutcome::AlreadyClaimedByWait,
        );
        assert_eq!(json!(paused.outcome)["state"], "alreadyDelivered");

        let mut stale = make(WaitOutcome::TurnEnded {
            outcome: TurnOutcome::Completed,
            reply: Some("old".to_owned()),
        });
        stale.apply_delivery(
            &ClaimHelperDelivery::RunEnd {
                settled_seq: Seq::new(10),
            },
            DeliveryOutcome::NoSuchRun,
        );
        assert_eq!(json!(stale.outcome)["state"], "stale");

        let mut single_q = make(WaitOutcome::WaitingForInput {
            approvals: Vec::new(),
            questions: vec![question("q1", true)],
        });
        single_q.apply_delivery(
            &ClaimHelperDelivery::Question {
                question_id: QuestionId::new("q1".to_owned()),
            },
            DeliveryOutcome::AlreadyClaimedByWait,
        );
        assert_eq!(json!(single_q.outcome)["state"], "alreadyDelivered");

        let mut mixed = make(WaitOutcome::WaitingForInput {
            approvals: vec![approval.clone()],
            questions: vec![question("q1", true), question("q2", true)],
        });
        mixed.apply_delivery(
            &ClaimHelperDelivery::Question {
                question_id: QuestionId::new("q1".to_owned()),
            },
            DeliveryOutcome::AlreadyClaimedByWait,
        );
        mixed.apply_delivery(
            &ClaimHelperDelivery::Question {
                question_id: QuestionId::new("q2".to_owned()),
            },
            DeliveryOutcome::Claimed,
        );
        assert_eq!(
            json!(mixed.outcome),
            json!({
                "state": "waitingForInput",
                "approvals": [approval],
                "questions": [question("q2", true)]
            })
        );
    }
}
