use std::time::Instant;

use kratos_codex_client::{Incoming, Notification, RequestId, types};
use kratos_protocol::{
    AgentItem, LiveUpdate, Provider, Question, QuestionId, ThreadEventBody, ThreadId, TurnId,
};
use uuid::Uuid;

use super::actor::Actor;
use super::helpers::talks_with_helper;
use super::servers::ServerKey;
use super::threads::{ThreadLink, ThreadState};
use super::wire;
use crate::providers::runaway::{self, RunawayAction};

impl Actor {
    pub(super) async fn on_incoming(&mut self, key: ServerKey, incoming: Incoming) {
        match incoming {
            Incoming::Notification(notification) => {
                self.on_notification(&key, notification).await;
            }
            Incoming::Request(request) => self.on_request(&key, request).await,
            Incoming::Exited(exit) => self.on_exit(key, exit).await,
        }
    }

    async fn on_notification(&mut self, key: &ServerKey, notification: Notification) {
        match notification {
            Notification::ServerRequestResolved(resolved) => {
                self.withdraw(key, &RequestId::from(&resolved.request_id))
                    .await;
            }
            Notification::AccountUpdated(_) => {
                self.usage.account_changed(Provider::Codex);
                self.read_account(key);
            }
            Notification::AccountRateLimitsUpdated(updated) => {
                self.usage
                    .merge_bucket(Provider::Codex, wire::usage_bucket(&updated.rate_limits));
            }
            Notification::Malformed { method, error } => {
                eprintln!("codex: cannot read the parameters of {method}: {error}");
            }
            other => self.on_thread_notification(key, other).await,
        }
    }

    async fn on_thread_notification(&mut self, key: &ServerKey, notification: Notification) {
        match notification {
            Notification::ItemStarted(started) => self.on_item_started(key, started),
            Notification::ItemCompleted(completed) => self.on_item_completed(key, completed).await,
            Notification::TurnStarted(started) => {
                if let Some(thread_id) = self.thread_of(key, &started.thread_id) {
                    self.on_turn_started(&thread_id, started.turn).await;
                } else {
                    self.on_helper_turn_began(key, &started.thread_id).await;
                }
            }
            Notification::TurnCompleted(completed) => self.on_turn_completed(key, completed).await,
            Notification::Error(error) => self.on_error(key, error).await,
            Notification::ThreadClosed(closed) => self.on_thread_closed_event(key, closed).await,
            Notification::ThreadTokenUsageUpdated(usage) => self.on_token_usage(key, usage).await,
            other => self.on_live_notification(key, other),
        }
    }

    fn on_live_notification(&mut self, key: &ServerKey, notification: Notification) {
        match notification {
            Notification::AgentMessageDelta(delta) => self.on_agent_delta(key, delta),
            Notification::ReasoningSummaryTextDelta(delta) => self.on_thinking_delta(key, delta),
            Notification::CommandOutputDelta(delta) => self.on_output_delta(key, delta),
            Notification::TurnPlanUpdated(updated) => self.on_todos(key, updated),
            Notification::HookStarted(started) => self.on_hook_started(key, started),
            Notification::HookCompleted(completed) => self.on_hook_completed(key, completed),
            _ => {}
        }
    }

    fn on_agent_delta(&mut self, key: &ServerKey, delta: types::AgentMessageDeltaNotification) {
        if let Some(thread_id) = self.thread_of(key, &delta.thread_id) {
            self.clear_hooks(&thread_id);
            self.hub.publish(
                &thread_id,
                LiveUpdate::ReplyDelta {
                    turn_id: TurnId::new(delta.turn_id),
                    item_id: delta.item_id,
                    delta: delta.delta,
                },
            );
        }
    }

    fn on_output_delta(
        &mut self,
        key: &ServerKey,
        delta: types::CommandExecutionOutputDeltaNotification,
    ) {
        let Some(thread_id) = self.thread_of(key, &delta.thread_id) else {
            return;
        };
        let grown = self.turn_work_mut(&thread_id).and_then(|work| {
            work.output
                .grew(&delta.item_id, &delta.delta, Instant::now())
        });
        if let Some(grown) = grown {
            self.hub.publish(
                &thread_id,
                LiveUpdate::OutputDelta {
                    turn_id: TurnId::new(delta.turn_id),
                    item_id: delta.item_id,
                    delta: grown,
                },
            );
        }
    }

    fn on_todos(&self, key: &ServerKey, updated: types::TurnPlanUpdatedNotification) {
        if let Some(thread_id) = self.thread_of(key, &updated.thread_id) {
            self.hub.publish(
                &thread_id,
                LiveUpdate::Todos {
                    turn_id: TurnId::new(updated.turn_id),
                    todos: updated.plan.into_iter().map(wire::todo).collect(),
                },
            );
        }
    }

    fn on_thinking_delta(
        &mut self,
        key: &ServerKey,
        delta: types::ReasoningSummaryTextDeltaNotification,
    ) {
        let Some(thread_id) = self.thread_of(key, &delta.thread_id) else {
            return;
        };
        self.clear_hooks(&thread_id);
        let part = (delta.item_id, delta.summary_index);
        let heading = self
            .turn_work_mut(&thread_id)
            .and_then(|work| work.thinking.new_heading(part, &delta.delta));
        if heading.is_some() {
            let turn_id = TurnId::new(delta.turn_id);
            self.hub
                .publish(&thread_id, LiveUpdate::Thinking { turn_id, heading });
        }
    }

    async fn on_turn_completed(
        &mut self,
        key: &ServerKey,
        completed: types::TurnCompletedNotification,
    ) {
        if let Some(running) = self.servers.running_mut(key) {
            running.last_used = Instant::now();
        }
        if let Some(thread_id) = self.thread_of(key, &completed.thread_id) {
            self.finish_turn(&thread_id, completed.turn).await;
            self.make_room_if_waited_for();
        } else {
            self.on_helper_turn_ended(key, &completed).await;
        }
    }

    async fn on_thread_closed_event(
        &mut self,
        key: &ServerKey,
        closed: types::ThreadClosedNotification,
    ) {
        if let Some(thread_id) = self.thread_of(key, &closed.thread_id) {
            self.on_thread_closed(&thread_id).await;
        } else {
            self.on_helper_thread_closed(key, &closed.thread_id).await;
        }
    }

    async fn on_thread_closed(&mut self, thread_id: &ThreadId) {
        self.stop_working_helpers(thread_id).await;
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        if !thread.is_busy() {
            thread.link = ThreadLink::Detached;
            return;
        }
        self.detach(thread_id, "Codex closed the thread while it worked")
            .await;
        self.dispatch(thread_id).await;
    }

    pub(super) fn thread_of(&self, key: &ServerKey, native_id: &str) -> Option<ThreadId> {
        let ServerKey::Thread(thread_id) = key else {
            return None;
        };
        let thread = self.threads.get(thread_id)?;
        (thread.native_id() == Some(native_id)).then(|| thread_id.clone())
    }

    fn on_item_started(&mut self, key: &ServerKey, started: types::ItemStartedNotification) {
        let Some(thread_id) = self.thread_of(key, &started.thread_id) else {
            return;
        };
        if let types::ThreadItem::FileChange { id, changes, .. } = &started.item
            && let Some(attached) = self
                .threads
                .get_mut(&thread_id)
                .and_then(ThreadState::attached_mut)
        {
            attached
                .file_items
                .insert(id.clone(), wire::file_changes(changes));
        }
        if let Some(work) = self.turn_work_mut(&thread_id) {
            work.commands.add(&started.item);
        }
        if asks_in_reply(&started.item, &started.turn_id).is_some() {
            return;
        }
        if talks_with_helper(&started.item) {
            return;
        }
        if matches!(started.item, types::ThreadItem::ContextCompaction { .. }) {
            self.compacting_began(&thread_id, started.turn_id);
            return;
        }
        if matches!(started.item, types::ThreadItem::Reasoning { .. }) {
            self.clear_hooks(&thread_id);
            let turn_id = TurnId::new(started.turn_id);
            let heading = None;
            self.hub
                .publish(&thread_id, LiveUpdate::Thinking { turn_id, heading });
            return;
        }
        if let Some(item) = wire::agent_item(&started.item) {
            self.clear_hooks(&thread_id);
            let reason = self
                .turn_work_mut(&thread_id)
                .and_then(|work| work.thinking.step_began(&item));
            self.hub.publish(
                &thread_id,
                LiveUpdate::ItemStarted {
                    turn_id: TurnId::new(started.turn_id),
                    item,
                    reason,
                },
            );
        }
    }

    async fn on_item_completed(
        &mut self,
        key: &ServerKey,
        completed: types::ItemCompletedNotification,
    ) {
        let Some(thread_id) = self.thread_of(key, &completed.thread_id) else {
            self.on_helper_item(key, &completed).await;
            return;
        };
        if talks_with_helper(&completed.item) {
            self.on_talk_with_helper(&thread_id, &completed).await;
            return;
        }
        if let Some(question) = asks_in_reply(&completed.item, &completed.turn_id) {
            let _ = self
                .write(&thread_id, move |write| write.ask_question(question))
                .await;
            return;
        }
        if matches!(completed.item, types::ThreadItem::ContextCompaction { .. }) {
            self.compacting_finished(&thread_id).await;
            return;
        }
        let Some(item) = wire::agent_item(&completed.item) else {
            return;
        };
        let mut reason = None;
        if let Some(work) = self.turn_work_mut(&thread_id) {
            reason = work.thinking.step_ended(&item);
            work.changes.record(&item);
            if let AgentItem::Message { text, .. } = &item {
                work.last_reply = Some(text.clone());
            }
        }
        let turn_id = TurnId::new(completed.turn_id);
        let _ = self
            .write(&thread_id, move |write| {
                write.append(ThreadEventBody::ItemCompleted {
                    turn_id,
                    item,
                    reason,
                })?;
                Ok(())
            })
            .await;
    }

    async fn on_error(&mut self, key: &ServerKey, error: types::ErrorNotification) {
        let Some(thread_id) = self.thread_of(key, &error.thread_id) else {
            return;
        };
        crate::providers::requests::append_provider_error(
            self,
            &thread_id,
            TurnId::new(error.turn_id),
            error.error.message,
            error.will_retry,
        )
        .await;
    }

    async fn on_token_usage(
        &mut self,
        key: &ServerKey,
        usage: types::ThreadTokenUsageUpdatedNotification,
    ) {
        let Some(thread_id) = self.thread_of(key, &usage.thread_id) else {
            return;
        };
        let context = wire::context_usage(&usage.token_usage);
        self.learn_window(&thread_id, context.context_window);
        if let Some(attached) = self
            .threads
            .get_mut(&thread_id)
            .and_then(ThreadState::attached_mut)
        {
            attached.context.reported(context.total_tokens);
        }
        let turn_id = TurnId::new(usage.turn_id);
        crate::providers::publish_context(&self.hub, &thread_id, turn_id.clone(), context.clone());
        let Some(work) = self
            .threads
            .get_mut(&thread_id)
            .and_then(ThreadState::attached_mut)
            .and_then(|attached| attached.turn.work_for_mut(&turn_id))
        else {
            return;
        };
        work.context = Some(context);
        match work.runaway.record_request() {
            RunawayAction::Continue => {}
            RunawayAction::Warn => runaway::warn(self, &thread_id).await,
            RunawayAction::Stop => {
                if let Some(stop_id) = work.stop.request(None) {
                    self.begin_stop(&thread_id, stop_id);
                }
            }
        }
    }
}

fn asks_in_reply(item: &types::ThreadItem, turn_id: &str) -> Option<Question> {
    wire::questions_in_reply(
        QuestionId::new(Uuid::new_v4().to_string()),
        TurnId::new(turn_id.to_owned()),
        item,
    )
}
