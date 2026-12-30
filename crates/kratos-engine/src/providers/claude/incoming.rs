use std::time::Instant;

use kratos_claude_client::{
    ApiRetry, Assistant, Incoming, IterationTokens, StreamEvent, StreamMessage,
};
use kratos_protocol::{AgentItem, LiveUpdate, ThreadEventBody, ThreadId, TurnId};

use super::actor::{Actor, SessionEvent};
use super::helpers::FollowUp;
use super::stop_hooks::begins_output;
use super::threads::{ProcessProgress, ThreadState};
use super::{ends, wire};
use crate::providers::runaway::{self, RunawayAction};

fn retry_message(retry: &ApiRetry) -> String {
    let status = retry
        .error_status
        .map_or_else(String::new, |status| format!(", status {status}"));
    format!(
        "Claude's request failed ({}{status}). Claude tries again in {} ms, attempt {} of {}",
        retry.error, retry.retry_delay_ms, retry.attempt, retry.max_retries
    )
}

impl Actor {
    pub(super) async fn on_event(&mut self, event: SessionEvent) {
        let SessionEvent {
            thread_id,
            epoch,
            incoming,
        } = event;
        if self
            .threads
            .get(&thread_id)
            .is_some_and(|thread| thread.epoch == epoch && thread.open().is_some())
        {
            if let Some(open) = self
                .threads
                .get_mut(&thread_id)
                .and_then(ThreadState::open_mut)
            {
                open.last_active = Instant::now();
            }
            self.dispatch_incoming(&thread_id, incoming).await;
        }
    }

    async fn dispatch_incoming(&mut self, thread_id: &ThreadId, incoming: Incoming) {
        match incoming {
            Incoming::Message(message) => self.on_message(thread_id, message).await,
            Incoming::Control(control) => self.on_control(thread_id, control).await,
            Incoming::Cancelled { id } => {
                let _ = self
                    .close_requests(thread_id, Some(&id), "Claude no longer needs an answer")
                    .await;
            }
            Incoming::Oversized { bytes } => {
                let why = format!("Claude sent a line of {bytes} bytes, more than Kratos reads");
                self.close_unread(thread_id, why).await;
            }
            Incoming::Unreadable(error) => {
                let why = format!("Claude sent a line Kratos cannot read: {error}");
                self.close_unread(thread_id, why).await;
            }
            Incoming::Exited(exit) => self.on_exit(thread_id, exit).await,
        }
    }

    async fn on_message(&mut self, thread_id: &ThreadId, message: StreamMessage) {
        match message {
            StreamMessage::Init(_) => self.on_init(thread_id).await,
            StreamMessage::Replay { uuid } => {
                self.note_turn_began(thread_id);
                self.on_replay(thread_id, &uuid).await;
            }
            StreamMessage::Assistant(assistant) => self.on_assistant(thread_id, &assistant).await,
            StreamMessage::StreamEvent(stream) => self.on_stream(thread_id, &stream).await,
            StreamMessage::Result(result) => self.on_result(thread_id, result).await,
            other => self.on_system_message(thread_id, other).await,
        }
    }

    async fn on_system_message(&mut self, thread_id: &ThreadId, message: StreamMessage) {
        match message {
            StreamMessage::RateLimit(event) => self.on_rate_limit(thread_id, event).await,
            StreamMessage::ApiRetry(retry) => {
                self.provider_retrying(thread_id, retry_message(&retry))
                    .await;
            }
            StreamMessage::Background(background) => {
                self.on_background(thread_id, background).await;
            }
            StreamMessage::Compact(progress) => self.on_compact(thread_id, progress).await,
            StreamMessage::Hook(news) => self.on_hook_news(thread_id, news),
            StreamMessage::Init(_)
            | StreamMessage::Replay { .. }
            | StreamMessage::Assistant(_)
            | StreamMessage::StreamEvent(_)
            | StreamMessage::Result(_)
            | StreamMessage::Unrecognized { .. } => {}
        }
    }

    async fn on_init(&mut self, thread_id: &ThreadId) {
        self.note_turn_began(thread_id);
        let nothing_in_flight = self.threads[thread_id]
            .open()
            .is_some_and(|open| !open.work.has_in_flight());
        if nothing_in_flight {
            self.start_background_turn(thread_id).await;
        }
    }

    fn note_turn_began(&mut self, thread_id: &ThreadId) {
        if let Some(open) = self
            .threads
            .get_mut(thread_id)
            .and_then(|thread| thread.open_mut())
            && open.progress == ProcessProgress::Fresh
        {
            open.progress = ProcessProgress::BeganTurn;
        }
    }

    async fn on_assistant(&mut self, thread_id: &ThreadId, assistant: &Assistant) {
        if assistant.is_from_helper() {
            self.on_helper_said(thread_id, assistant).await;
            return;
        }
        self.clear_hooks(thread_id);
        let ids = assistant.user_message_uuids.as_deref().unwrap_or_default();
        let turn = self.assistant_turn(thread_id, ids).await;
        let Some(turn_id) = turn else { return };
        if let Some(turn) = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::running_turn_mut)
        {
            if let Some(model) = assistant.message["model"].as_str() {
                turn.answering_model = Some(model.to_owned());
            }
            let action = turn.assistant_received(assistant.message["id"].as_str());
            self.on_runaway(thread_id, action).await;
        }
        self.record_assistant(thread_id, turn_id, assistant).await;
    }

    async fn record_assistant(
        &mut self,
        thread_id: &ThreadId,
        turn_id: TurnId,
        assistant: &Assistant,
    ) {
        let items = wire::assistant_items(assistant);
        if items.is_empty() {
            return;
        }
        let mut follow_ups = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::open_mut)
            .map(|open| open.helpers.follow_ups(assistant))
            .unwrap_or_default();
        let _ = self
            .write(thread_id, move |write| {
                for (item, reason) in items {
                    let follow_up = match &item {
                        AgentItem::Other { id, .. } => follow_ups.remove(id),
                        _ => None,
                    };
                    write.append(follow_up.map_or_else(
                        || ThreadEventBody::ItemCompleted {
                            turn_id: turn_id.clone(),
                            item,
                            reason,
                        },
                        FollowUp::into_event,
                    ))?;
                }
                Ok(())
            })
            .await;
    }

    async fn assistant_turn(
        &mut self,
        thread_id: &ThreadId,
        message_ids: &[String],
    ) -> Option<TurnId> {
        let thread = self.threads.get(thread_id)?;
        if let Some(run) = thread.running_id() {
            return Some(run.clone());
        }
        let delivered = thread.messages_named(message_ids);
        if !delivered.is_empty() {
            return self.record_run(thread_id, delivered, None).await.ok();
        }
        if message_ids.is_empty() && thread.awaits_background_turn() {
            self.start_background_turn(thread_id).await;
            return self.threads[thread_id].running_id().cloned();
        }
        None
    }

    async fn on_runaway(&mut self, thread_id: &ThreadId, action: RunawayAction) {
        match action {
            RunawayAction::Continue => {}
            RunawayAction::Warn => runaway::warn(self, thread_id).await,
            RunawayAction::Stop => self.interrupt(thread_id, Vec::new()),
        }
    }

    async fn on_stream(&mut self, thread_id: &ThreadId, stream: &StreamEvent) {
        let is_a_helpers = stream.parent_tool_use_id.is_some();
        if is_a_helpers {
            return;
        }
        if stream.event["type"] == "message_start"
            && let Some(turn) = self
                .threads
                .get_mut(thread_id)
                .and_then(ThreadState::running_turn_mut)
        {
            let action = turn.stream_started(stream.event["message"]["id"].as_str());
            self.on_runaway(thread_id, action).await;
        }
        if begins_output(stream) {
            self.clear_hooks(thread_id);
        }
        let Some((turn_id, window)) = self
            .threads
            .get(thread_id)
            .and_then(|thread| Some((thread.running_id().cloned()?, thread.context_window)))
        else {
            return;
        };
        if let Some((item_id, delta)) = wire::reply_delta(stream) {
            self.hub.publish(
                thread_id,
                LiveUpdate::ReplyDelta {
                    turn_id: turn_id.clone(),
                    item_id,
                    delta,
                },
            );
        }
        let context = IterationTokens::of_stream_event(&stream.event)
            .and_then(|tokens| ends::context_of(tokens, window));
        if let Some(usage) = context {
            self.hub
                .publish(thread_id, LiveUpdate::Context { turn_id, usage });
        }
    }

    async fn close_unread(&mut self, thread_id: &ThreadId, why: String) {
        self.provider_error(thread_id, why.clone()).await;
        self.close_session(thread_id, &why);
    }

    pub(super) async fn provider_error(&mut self, thread_id: &ThreadId, message: String) {
        self.append_provider_error(thread_id, message, false).await;
    }

    async fn provider_retrying(&mut self, thread_id: &ThreadId, message: String) {
        self.append_provider_error(thread_id, message, true).await;
    }

    async fn append_provider_error(
        &mut self,
        thread_id: &ThreadId,
        message: String,
        will_retry: bool,
    ) {
        let run = self
            .threads
            .get(thread_id)
            .and_then(|thread| thread.running_id().cloned());
        let Some(turn_id): Option<TurnId> = run else {
            eprintln!("claude: {message}");
            return;
        };
        crate::providers::requests::append_provider_error(
            self, thread_id, turn_id, message, will_retry,
        )
        .await;
    }
}
