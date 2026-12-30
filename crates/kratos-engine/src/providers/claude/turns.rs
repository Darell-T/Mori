use std::time::Duration;

use kratos_claude_client::{Control, TurnResult};
use kratos_protocol::{
    Message, MessageId, MessageOrigin, MessageStatus, Provider, ThreadId, ThreadSettings, TurnId,
    TurnOrigin,
};
use kratos_store::{StoreError, ThreadWrite};

use super::actor::{Actor, Reply, TurnDone};
use super::context::Compacting;
use super::ends::{Stop, TurnEnd, end_turn};
use super::threads::{
    InFlight, JoinedTurn, MessageScope, ProcessProgress, SessionConfig, StopAtTurnEnd, StopId,
    ThreadState,
};
use super::{ProviderError, wire};
use crate::providers::instructions::PromptRole;
use crate::providers::plans::build_finished_plan;
use crate::providers::queue::{
    QueueHost, begin_submission, check_steerable, lowered_settings, mark_refused,
    next_ready_message, report_format_pause_message,
};
use crate::providers::stops::{
    HOOK_STOP_GRACE, answer_stops, draft_queued_behind_a_stop, fail_stops,
};
use crate::providers::{publish_context, worktree_gone};
use crate::usage::LimitStop;

const STOP_FAILED: &str = "Claude did not stop the turn; its process was closed";

impl Actor {
    pub(super) async fn dispatch(&mut self, thread_id: &ThreadId) {
        if !self.lifecycle.may_start_messages() {
            return;
        }
        let Some(thread) = self.threads.get(thread_id) else {
            return;
        };
        if thread.is_busy() || thread.is_closing() {
            return;
        }
        let Some((next, place)) = next_ready_message(&self.store, thread_id).await else {
            self.threads
                .get_mut(thread_id)
                .expect("found above")
                .restarts
                .cancel_timer();
            return;
        };
        if let Some(error) = worktree_gone(&self.store, &place).await {
            self.pause_unavailable_if_waiting(thread_id, error).await;
            return;
        }
        self.dispatch_message(thread_id, next).await;
    }

    async fn dispatch_message(&mut self, thread_id: &ThreadId, next: Message) {
        let thread = &self.threads[thread_id];
        if let Err(error) = thread.settings.validate_report_format() {
            let reason = report_format_pause_message(&error);
            self.pause_unavailable_if_waiting(thread_id, reason).await;
            return;
        }
        let role = match PromptRole::resolve(&self.store, thread_id).await {
            Ok(role) => role,
            Err(error) => {
                self.pause_unavailable_if_waiting(thread_id, error.to_string())
                    .await;
                return;
            }
        };
        let wanted = SessionConfig::of(&thread.settings.limited_by(next.origin.limit()), role);
        if let Some(open) = thread.open() {
            if let Some(reason) = open.message_wait_reason(&wanted) {
                self.hub.publish(
                    thread_id,
                    kratos_protocol::LiveUpdate::Waiting {
                        reason: reason.to_owned(),
                    },
                );
                return;
            }
            if open.config == wanted {
                self.start_turn(thread_id, next).await;
                return;
            }
            self.retire_session(thread_id).await;
        }
        let _ = self.open_session(thread_id, wanted, Vec::new()).await;
    }

    async fn start_turn(&mut self, thread_id: &ThreadId, message: Message) {
        let settings = &self.threads[thread_id].settings;
        let lowered = lowered_settings(settings, &message.origin);
        if begin_submission(self, thread_id, message.id.clone(), lowered.clone())
            .await
            .is_err()
        {
            return;
        }
        let thread = self.threads.get_mut(thread_id).expect("dispatch loaded it");
        if let Some(lowered) = lowered {
            thread.settings = lowered;
        }
        let settings = thread.settings.clone();
        self.deliver(thread_id, &message, settings);
    }

    fn deliver(&mut self, thread_id: &ThreadId, message: &Message, settings: ThreadSettings) {
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        let epoch = thread.epoch;
        let Some(open) = thread.open_mut() else {
            return;
        };
        let claude = open.claude.clone();
        let native = wire::native_id(&message.id).to_string();
        if message.origin == MessageOrigin::Compact {
            open.work.compacting = Compacting::asked();
        }
        open.work.send(InFlight {
            message_id: message.id.clone(),
            native: native.clone(),
            scope: if message.origin == MessageOrigin::RunawayWarning {
                MessageScope::CurrentTurn
            } else {
                MessageScope::Session
            },
            settings,
            origin: message.origin.clone(),
        });
        let (thread_id, message_id) = (thread_id.clone(), message.id.clone());
        let content = wire::user_content(message);
        self.spawn(async move {
            let result = claude.send(&native, content).await;
            TurnDone::Sent {
                thread_id,
                epoch,
                message_id,
                result,
            }
            .into()
        });
    }

    pub(super) async fn on_sent(
        &mut self,
        thread_id: ThreadId,
        epoch: u64,
        message_id: MessageId,
        result: Result<(), kratos_claude_client::RequestError>,
    ) {
        let Some(thread) = self.threads.get_mut(&thread_id) else {
            return;
        };
        if thread.epoch != epoch {
            return;
        }
        match result {
            Ok(()) => {
                let asked_before_send = thread
                    .open_mut()
                    .map(|open| open.work.take_stops_after_send())
                    .unwrap_or_default();
                if !asked_before_send.is_empty() {
                    self.interrupt(&thread_id, asked_before_send);
                }
            }
            Err(error) => {
                let nothing_to_stop = thread
                    .open_mut()
                    .map(|open| open.work.unsent(&message_id))
                    .unwrap_or_default();
                let error = format!("Claude was not sent the message: {error}");
                let _ = self
                    .write(&thread_id, move |write| {
                        if write.pending_messages()?.iter().any(|message| {
                            message.id == message_id
                                && message.origin != MessageOrigin::RunawayWarning
                        }) {
                            mark_refused(write, message_id, error)
                        } else {
                            crate::providers::runaway::cancel_pending_runaway_warnings(write)
                                .map(drop)
                        }
                    })
                    .await;
                answer_stops(nothing_to_stop);
            }
        }
    }

    pub(super) async fn steer(
        &mut self,
        thread_id: &ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.refuse_if_parked()?;
        self.load(thread_id).await?;
        let thread = &self.threads[thread_id];
        if !thread.is_steerable() {
            return Err(ProviderError::Conflict(
                "Only a running turn can be steered".into(),
            ));
        }
        let message = self.message(thread_id, &message_id).await?;
        check_steerable(&message)?;
        let submitting = self
            .set_message_status(thread_id, &message_id, MessageStatus::Submitting)
            .await?;
        let settings = self.threads[thread_id].turn_settings().clone();
        self.deliver(thread_id, &message, settings);
        Ok(submitting)
    }

    pub(super) async fn on_replay(&mut self, thread_id: &ThreadId, uuid: &str) {
        let taken = self
            .threads
            .get(thread_id)
            .and_then(ThreadState::open)
            .and_then(|open| open.work.taken(uuid));
        let Some(message_id) = taken else {
            return;
        };
        let _ = self.record_run(thread_id, vec![message_id], None).await;
    }

    async fn messages_for_result(
        &mut self,
        thread_id: &ThreadId,
        ids: &[String],
    ) -> Option<Vec<MessageId>> {
        let thread = self.threads.get(thread_id)?;
        if !ids.is_empty() {
            let delivered = thread.messages_named(ids);
            return (!delivered.is_empty()).then_some(delivered);
        }
        if let Some(asked) = thread.compact_message().filter(|_| !thread.runs_own_turn()) {
            return Some(vec![asked]);
        }
        if thread.awaits_background_turn() {
            self.start_background_turn(thread_id).await;
        }
        self.threads[thread_id].runs_own_turn().then(Vec::new)
    }

    pub(super) async fn on_result(&mut self, thread_id: &ThreadId, result: TurnResult) {
        if self.refuse_if_parked().is_err() {
            return;
        }
        let Some(ended) = self
            .messages_for_result(thread_id, &result.message_ids)
            .await
        else {
            return;
        };
        let thread = self
            .threads
            .get_mut(thread_id)
            .expect("matched a result for this thread");
        if let Some(open) = thread.open_mut() {
            open.progress = ProcessProgress::FinishedTurn;
        }
        thread.restarts.reset();
        if self
            .close_requests(thread_id, None, "Claude's turn ended")
            .await
            .is_err()
        {
            return;
        }
        self.clear_hooks(thread_id);
        let thread = self.threads.get_mut(thread_id).expect("found above");
        let end = thread.reported_end(&result);
        let stop = end.stop();
        let context = end.context.clone();
        let Ok(turn_id) = self.record_run(thread_id, ended, Some(end)).await else {
            return;
        };
        if let Some(usage) = context {
            self.record_turn_context(thread_id, &turn_id, usage);
        }
        self.stop_helpers_of_ended_turn(thread_id).await;
        let ended_turn = turn_id.clone();
        if matches!(stop, Stop::UsageLimit { .. }) {
            let _ = self.limit_stops.send(LimitStop {
                thread_id: thread_id.clone(),
                turn_id,
                provider: Provider::Claude,
            });
        }
        build_finished_plan(self, thread_id, &ended_turn).await;
        self.dispatch(thread_id).await;
    }

    fn record_turn_context(
        &mut self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
        usage: kratos_protocol::ContextUsage,
    ) {
        if let Some(window) = usage.context_window
            && let Some(thread) = self.threads.get_mut(thread_id)
        {
            thread.context_window = Some(window);
        }
        publish_context(&self.hub, thread_id, turn_id.clone(), usage);
    }

    pub(super) async fn start_background_turn(&mut self, thread_id: &ThreadId) {
        let Some(thread) = self.threads.get(thread_id) else {
            return;
        };
        let Some(open) = thread.open().filter(|open| open.work.turn_id().is_none()) else {
            return;
        };
        let finished = open
            .report
            .as_ref()
            .map(|report| report.finished_tasks.clone())
            .unwrap_or_default();
        let origin = TurnOrigin::BackgroundTask {
            summary: (!finished.is_empty()).then(|| finished.join("\n")),
        };
        let settings = thread.settings.clone();
        let turn_id = TurnId::new(uuid::Uuid::new_v4().to_string());
        let recorded = turn_id.clone();
        let started = self
            .write(thread_id, move |write| write.start_turn(recorded, origin))
            .await;
        if started.is_ok()
            && let Some(open) = self
                .threads
                .get_mut(thread_id)
                .and_then(ThreadState::open_mut)
        {
            open.report = None;
            open.work
                .start_background_turn(turn_id, settings, self.settings.runaway.untracked());
        }
    }

    pub(super) async fn record_run(
        &mut self,
        thread_id: &ThreadId,
        accept: Vec<MessageId>,
        end: Option<TurnEnd>,
    ) -> Result<TurnId, ProviderError> {
        let thread = &self.threads[thread_id];
        let Some(open) = thread.open() else {
            return Err(ProviderError::Unavailable("Claude is not running".into()));
        };
        let Some(joined) = open.work.turn_joined_by(&accept) else {
            return Err(ProviderError::Conflict(
                "No Claude turn runs for this result".into(),
            ));
        };
        let session = (!thread.session_record.is_recorded())
            .then(|| (thread.session_record.id().to_string(), open.plan.clone()));
        let reported = end.is_some().then(|| accept.clone());
        let end = end.map(|end| {
            let changes = thread
                .running_turn()
                .map(|turn| turn.changes.snapshot())
                .unwrap_or_default();
            (end, changes)
        });
        let recorded = joined.clone();
        self.write(thread_id, move |write| {
            write_run(write, session, &accept, &recorded, end)
        })
        .await?;
        self.apply_recorded_run(thread_id, reported, joined)
    }

    fn apply_recorded_run(
        &mut self,
        thread_id: &ThreadId,
        reported: Option<Vec<MessageId>>,
        joined: JoinedTurn,
    ) -> Result<TurnId, ProviderError> {
        let turn_id = joined.id().clone();
        let thread = self.threads.get_mut(thread_id).expect("found above");
        thread.session_record.mark_recorded();
        let Some(open) = thread.open_mut() else {
            return Ok(turn_id);
        };
        match (reported, joined) {
            (Some(reported), _) => match open.work.end_turn(&reported) {
                StopAtTurnEnd::Ended(waiters) => answer_stops(waiters),
                StopAtTurnEnd::InterruptAgain(waiters) => self.interrupt(thread_id, waiters),
            },
            (
                None,
                JoinedTurn::New {
                    id,
                    settings,
                    origin,
                },
            ) => {
                let runaway = self.settings.runaway.begin_turn(thread_id, &origin);
                open.work.note_turn_started(id, settings, runaway);
            }
            (None, JoinedTurn::Running(_)) => {}
        }
        Ok(turn_id)
    }

    pub(super) async fn stop(&mut self, thread_id: &ThreadId, reply: Reply<()>) {
        if let Err(error) = self.load(thread_id).await {
            let _ = reply.send(Err(error));
            return;
        }
        if !self.threads[thread_id].is_busy() {
            let _ = reply.send(Ok(()));
            return;
        }
        let thread = self.threads.get_mut(thread_id).expect("loaded above");
        if let Some(reply) = thread.join_stop(reply) {
            self.interrupt(thread_id, vec![reply]);
        }
        draft_queued_behind_a_stop(self, thread_id).await;
    }

    pub(super) fn interrupt(&mut self, thread_id: &ThreadId, waiters: Vec<Reply<()>>) {
        let Some(open) = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::open_mut)
        else {
            fail_stops(waiters, "Claude is not running");
            return;
        };
        let stop_id = StopId(uuid::Uuid::new_v4());
        if let Err(nothing_to_stop) = open.work.begin_interrupt(stop_id, waiters) {
            answer_stops(nothing_to_stop);
            return;
        }
        let claude = open.claude.clone();
        let (mut timeout, control_timeout) =
            (self.settings.stop_timeout, self.settings.control_timeout);
        if open.work.is_held_by_a_hook() {
            timeout = timeout.min(HOOK_STOP_GRACE);
        }
        self.expire_stop(thread_id, stop_id, timeout);
        let thread_id = thread_id.clone();
        self.spawn(async move {
            let result = claude
                .control_within(Control::Interrupt, control_timeout)
                .await
                .map(|_| ());
            TurnDone::Interrupted {
                thread_id,
                stop_id,
                result,
            }
            .into()
        });
    }

    pub(super) fn expire_stop(&self, thread_id: &ThreadId, stop_id: StopId, after: Duration) {
        let thread_id = thread_id.clone();
        self.spawn(async move {
            tokio::time::sleep(after).await;
            TurnDone::StopExpired { thread_id, stop_id }.into()
        });
    }

    pub(super) fn on_interrupted(
        &mut self,
        thread_id: &ThreadId,
        stop_id: StopId,
        result: Result<(), kratos_claude_client::RequestError>,
    ) {
        let Some(open) = self
            .threads
            .get_mut(thread_id)
            .and_then(ThreadState::open_mut)
            .filter(|open| open.work.is_interrupting(stop_id))
        else {
            return;
        };
        match result {
            Err(
                kratos_claude_client::RequestError::Exited(_)
                | kratos_claude_client::RequestError::Closing,
            ) => {}
            other => {
                if let Err(error) = other {
                    eprintln!("Claude did not answer the stop of thread {thread_id}: {error}");
                }
                answer_stops(open.work.interrupt_answered(stop_id));
            }
        }
    }

    pub(super) fn on_stop_expired(&mut self, thread_id: &ThreadId, stop_id: StopId) {
        let expired = self
            .threads
            .get(thread_id)
            .and_then(ThreadState::open)
            .is_some_and(|open| open.work.is_interrupting(stop_id));
        if expired {
            self.terminate_session(thread_id, STOP_FAILED);
        }
    }
}

fn write_run(
    write: &mut ThreadWrite<'_>,
    session: Option<(String, Option<String>)>,
    accept: &[MessageId],
    joined: &JoinedTurn,
    end: Option<(TurnEnd, kratos_protocol::TurnChanges)>,
) -> Result<(), StoreError> {
    if let Some((native_id, plan)) = session {
        write.begin_provider_session(Provider::Claude, &native_id, plan)?;
    }
    let turn_id = joined.id();
    accept_submitted(write, accept, turn_id)?;
    if let JoinedTurn::New { .. } = joined {
        write.start_turn(turn_id.clone(), TurnOrigin::Messages)?;
    }
    end.map_or(Ok(()), |(end, changes)| {
        end_turn(write, turn_id.clone(), end, changes)
    })
}

fn accept_submitted(
    write: &mut ThreadWrite<'_>,
    messages: &[MessageId],
    turn_id: &TurnId,
) -> Result<(), StoreError> {
    let submitting: Vec<MessageId> = write
        .pending_messages()?
        .into_iter()
        .filter(|message| {
            message.status == MessageStatus::Submitting && messages.contains(&message.id)
        })
        .map(|message| message.id)
        .collect();
    for message_id in submitting {
        let accepted = MessageStatus::Accepted {
            turn_id: turn_id.clone(),
        };
        write.set_message_status(&message_id, accepted)?;
    }
    Ok(())
}
