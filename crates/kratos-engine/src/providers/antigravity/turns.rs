use std::time::Duration;

use kratos_acp_client::{Content, PromptBlock, PromptId, RequestError, SessionUpdate, StopReason};
use kratos_protocol::{
    AgentItem, CompactStart, CompactedSize, Compaction, ContextUsage, LiveUpdate, Message,
    MessageId, MessageInput, MessageOrigin, MessageStatus, PauseReason, ThreadEventBody, ThreadId,
    TurnChanges, TurnId, TurnOrigin, TurnOutcome,
};
use kratos_store::{StoreError, ThreadWrite};

use super::actor::{Actor, Done};
use super::steps::{Step, StepChange};
use super::threads::{
    EndedPrompt, ResponseCycle, Session, SessionConfig, Steer, Turn, TurnPurpose, Work,
};
use super::{NAME, PROVIDER};
use crate::providers::ProviderError;
use crate::providers::commands::Reply;
use crate::providers::instructions::{PromptRole, SentLeadPrompt};
use crate::providers::plans::build_finished_plan;
use crate::providers::queue::{
    QueueHost, begin_submission, check_steerable, lowered_settings, mark_refused, mark_uncertain,
    next_ready_message,
};
use crate::providers::recovery::{TurnPause, write_completed_turn};
use crate::providers::runaway::{self, RunawayAction, StopCause};
use crate::providers::stops::{StopId, answer_stops, draft_queued, draft_queued_behind_a_stop};
use crate::providers::{publish_context, sender_label, worktree_gone};
use crate::usage::LimitStop;

const NOT_CONFIRMED: &str = "The turn ended before Antigravity confirmed this message";

fn usage_limit(error: &RequestError) -> bool {
    if matches!(error, RequestError::Rpc { code: 429, .. }) {
        return true;
    }
    let text = error.to_string().to_ascii_lowercase();
    [
        "429",
        "resource_exhausted",
        "rate limit",
        "rate_limit",
        "quota",
        "usage limit",
        "too many requests",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

impl Turn {
    fn count_response(&mut self, update: &SessionUpdate) -> RunawayAction {
        match update {
            SessionUpdate::ToolCall(_) => self.cycle = ResponseCycle::Idle,
            SessionUpdate::AgentThoughtChunk { .. }
            | SessionUpdate::AgentMessageChunk { .. }
            | SessionUpdate::UsageUpdate { .. }
                if self.purpose == TurnPurpose::Messages && self.cycle == ResponseCycle::Idle =>
            {
                self.cycle = ResponseCycle::Responding;
                return self.runaway.record_request();
            }
            _ => {}
        }
        RunawayAction::Continue
    }
}

fn outcome_of(ended: Result<StopReason, RequestError>) -> TurnOutcome {
    let why = match ended {
        Ok(StopReason::EndTurn) => return TurnOutcome::Completed,
        Ok(StopReason::Cancelled) => return TurnOutcome::Interrupted,
        Ok(StopReason::MaxTokens) => "ran out of room for its answer".to_owned(),
        Ok(StopReason::MaxTurnRequests) => "reached its limit of steps for one turn".to_owned(),
        Ok(StopReason::Refusal) => "declined to continue".to_owned(),
        Ok(StopReason::Unknown) => "stopped without a reason Kratos knows".to_owned(),
        Err(error) => format!("reported a problem: {error}"),
    };
    TurnOutcome::Failed {
        error: format!("{NAME} {why}"),
    }
}

fn rejected_status(origin: &MessageOrigin) -> MessageStatus {
    match origin {
        MessageOrigin::RunawayWarning => MessageStatus::Cancelled,
        _ => MessageStatus::Queued,
    }
}

fn pause_after(outcome: &TurnOutcome, turn_id: &TurnId, purpose: TurnPurpose) -> TurnPause {
    match outcome {
        TurnOutcome::Completed | TurnOutcome::Interrupted => TurnPause::Continue,
        TurnOutcome::Failed { error } if purpose != TurnPurpose::Messages => {
            TurnPause::TellCompactFailed(error.clone())
        }
        TurnOutcome::Failed { error } => TurnPause::PauseIfWaiting(PauseReason::TurnFailed {
            turn_id: turn_id.clone(),
            error: error.clone(),
        }),
    }
}

struct FinishedTurn {
    id: TurnId,
    purpose: TurnPurpose,
    steps: Vec<Step>,
    changes: TurnChanges,
    context: Option<ContextUsage>,
    outcome: TurnOutcome,
}

impl Actor {
    pub(super) async fn dispatch(&mut self, thread_id: &ThreadId) {
        let ready = self
            .threads
            .get(thread_id)
            .is_some_and(|thread| !thread.is_busy());
        if !ready || self.refuse_if_parked().is_err() {
            return;
        }
        let Some((next, place)) = next_ready_message(&self.store, thread_id).await else {
            return;
        };
        if let Some(error) = worktree_gone(&self.store, &place).await {
            self.pause_unavailable_if_waiting(thread_id, error).await;
            return;
        }
        if let Some(wanted) = self.config_for(thread_id, &next).await {
            self.run_with(thread_id, next, wanted).await;
        }
    }

    async fn config_for(
        &mut self,
        thread_id: &ThreadId,
        message: &Message,
    ) -> Option<SessionConfig> {
        let Ok(rules) = self.store.call(|store| store.tool_rules()).await else {
            let error = "Kratos could not read your tool rules".to_owned();
            self.pause_unavailable_if_waiting(thread_id, error).await;
            return None;
        };
        let settings = &self.threads[thread_id].settings;
        Some(SessionConfig::of(
            &settings.limited_by(message.origin.limit()),
            &rules,
        ))
    }

    async fn run_with(&mut self, thread_id: &ThreadId, next: Message, wanted: SessionConfig) {
        match &self.threads[thread_id].session {
            Session::Open(open) if open.config == wanted => self.start_turn(thread_id, next).await,
            Session::Open(open) if open.config.goes_back_to_a_default_in(&wanted) => {
                self.open_session(thread_id, wanted);
            }
            Session::Open(_) => self.change_config(thread_id, wanted),
            Session::Closed => self.open_session(thread_id, wanted),
            Session::Opening { .. } | Session::Ending(_) => {}
        }
    }

    async fn start_turn(&mut self, thread_id: &ThreadId, message: Message) {
        let purpose = self.threads[thread_id].purpose_of(&message.origin);
        let role = match PromptRole::resolve(&self.store, thread_id).await {
            Ok(role) => role,
            Err(error) => {
                self.pause_unavailable_if_waiting(thread_id, error.to_string())
                    .await;
                return;
            }
        };
        let lowered = lowered_settings(&self.threads[thread_id].settings, &message.origin);
        let begun = begin_submission(self, thread_id, message.id.clone(), lowered.clone()).await;
        let Some(thread) = self.threads.get_mut(thread_id).filter(|_| begun.is_ok()) else {
            return;
        };
        if let Some(lowered) = lowered {
            thread.settings = lowered;
        }
        let settings = thread.settings.clone();
        let Session::Open(open) = &mut thread.session else {
            return;
        };
        let mut blocks = prompt_of(&message);
        let sent = prepend_instructions(&mut blocks, purpose, role, thread.sent_lead_prompt);
        let prompt_id = match open.agent.prompt(&open.session_id, &blocks) {
            Ok(prompt_id) => prompt_id,
            Err(error) => {
                let error = format!("{NAME} was not sent the message: {error}");
                let _ = self
                    .write(thread_id, move |write| {
                        mark_refused(write, message.id, error)
                    })
                    .await;
                return;
            }
        };
        let turn_id = TurnId::new(uuid::Uuid::new_v4().to_string());
        thread.sent_lead_prompt = sent;
        let runaway = self.settings.runaway.begin_turn(thread_id, &message.origin);
        let turn = Turn::new(turn_id, prompt_id, purpose, settings, runaway);
        self.record_start(thread_id, message.id, turn).await;
    }

    async fn record_start(&mut self, thread_id: &ThreadId, message_id: MessageId, turn: Turn) {
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        let Session::Open(open) = &mut thread.session else {
            return;
        };
        let (turn_id, purpose) = (turn.id.clone(), turn.purpose);
        open.work = Work::Running(Box::new(turn));
        let session_id = open.session_id.clone();
        let is_new_session = thread.recorded_session.as_ref() != Some(&session_id);
        thread.recorded_session = Some(session_id.clone());
        let new_session = is_new_session.then_some(session_id.0);
        let compacting = (purpose != TurnPurpose::Messages).then(|| LiveUpdate::Compacting {
            turn_id: turn_id.clone(),
        });
        let _ = self
            .write(thread_id, move |write| {
                if let Some(native_id) = new_session {
                    write.begin_provider_session(PROVIDER, &native_id, None)?;
                }
                let accepted = MessageStatus::Accepted {
                    turn_id: turn_id.clone(),
                };
                write.set_message_status(&message_id, accepted)?;
                write.start_turn(turn_id, TurnOrigin::Messages)
            })
            .await;
        if let Some(compacting) = compacting {
            self.hub.publish(thread_id, compacting);
        }
    }

    pub(super) async fn on_update(&mut self, thread_id: &ThreadId, update: SessionUpdate) {
        let Some(turn) = self
            .threads
            .get_mut(thread_id)
            .and_then(super::threads::ThreadState::turn_mut)
        else {
            return;
        };
        let turn_id = turn.id.clone();
        let action = turn.count_response(&update);
        turn.quiet.heard(&update, &self.hub, thread_id, &turn_id);
        match update {
            SessionUpdate::AgentMessageChunk {
                content: Content::Text { text },
            } => {
                let item_id = turn.add_to_reply(&text);
                turn.wait_for_quiet();
                let delta = text;
                self.hub.publish(
                    thread_id,
                    LiveUpdate::ReplyDelta {
                        turn_id,
                        item_id,
                        delta,
                    },
                );
            }
            SessionUpdate::AgentThoughtChunk { .. } => {
                let heading = None;
                self.hub
                    .publish(thread_id, LiveUpdate::Thinking { turn_id, heading });
            }
            SessionUpdate::ToolCall(call) | SessionUpdate::ToolCallUpdate(call) => {
                let change = turn.steps.apply(call);
                self.on_step(thread_id, turn_id, change).await;
            }
            SessionUpdate::UsageUpdate { used, size } if turn.purpose == TurnPurpose::Messages => {
                let usage = context_usage(used, size);
                turn.context = Some(usage.clone());
                publish_context(&self.hub, thread_id, turn_id, usage);
            }
            _ => {}
        }
        match action {
            RunawayAction::Continue => {}
            RunawayAction::Warn => runaway::warn(self, thread_id).await,
            RunawayAction::Stop => self.interrupt(thread_id, None).await,
        }
    }

    async fn on_step(&mut self, thread_id: &ThreadId, turn_id: TurnId, change: StepChange) {
        let (started, ended) = match change {
            StepChange::Started(step) => (Some(step), None),
            StepChange::Ended(step) => (None, Some(step)),
            StepChange::Unchanged => return,
        };
        let Some(turn) = self
            .threads
            .get_mut(thread_id)
            .and_then(super::threads::ThreadState::turn_mut)
        else {
            return;
        };
        if let Some(step) = &ended {
            turn.changes.record(&step.item);
        }
        let steps: Vec<Step> = take_reply(turn)
            .map(Step::without_reason)
            .into_iter()
            .chain(ended)
            .collect();
        let recorded = turn_id.clone();
        if !steps.is_empty() {
            let _ = self
                .write(thread_id, move |write| {
                    record_steps(write, &recorded, steps)
                })
                .await;
        }
        if let Some(Step { item, reason }) = started {
            self.hub.publish(
                thread_id,
                LiveUpdate::ItemStarted {
                    turn_id,
                    item,
                    reason,
                },
            );
        }
    }

    pub(super) async fn steer(
        &mut self,
        thread_id: &ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.prepare_thread(thread_id).await?;
        let message = self.message(thread_id, &message_id).await?;
        check_steerable(&message)?;
        let turn = self.threads[thread_id].turn();
        let refusal = turn.map_or(
            Some("Only a running turn can be steered"),
            Turn::why_no_steer,
        );
        if let Some(refusal) = refusal {
            return Err(ProviderError::Conflict(refusal.into()));
        }
        let submitting = self
            .set_status(thread_id, &message_id, MessageStatus::Submitting)
            .await?;
        if let Err(error) = self.send_steer(thread_id, &message) {
            self.set_status(thread_id, &message_id, rejected_status(&message.origin))
                .await?;
            return Err(ProviderError::Unavailable(format!(
                "{NAME} was not sent the message: {error}"
            )));
        }
        Ok(submitting)
    }

    fn send_steer(&mut self, thread_id: &ThreadId, message: &Message) -> Result<(), RequestError> {
        if let Some(thread) = self.threads.get_mut(thread_id)
            && let Session::Open(open) = &mut thread.session
            && let Work::Running(turn) = &mut open.work
        {
            let prompt_id = open.agent.prompt(&open.session_id, &prompt_of(message))?;
            turn.unconfirmed_steer = Some(Steer {
                prompt_id,
                message_id: message.id.clone(),
                rejected: rejected_status(&message.origin),
            });
        }
        Ok(())
    }

    async fn set_status(
        &mut self,
        thread_id: &ThreadId,
        message_id: &MessageId,
        status: MessageStatus,
    ) -> Result<Message, ProviderError> {
        let message_id = message_id.clone();
        QueueHost::write(self, thread_id, move |write| {
            write.set_message_status(&message_id, status)
        })
        .await
    }

    pub(super) async fn on_prompt_ended(
        &mut self,
        thread_id: &ThreadId,
        prompt_id: PromptId,
        outcome: Result<StopReason, RequestError>,
    ) {
        if let Err(RequestError::Exited(_)) = &outcome {
            return;
        }
        let Some(turn) = self
            .threads
            .get_mut(thread_id)
            .and_then(super::threads::ThreadState::turn_mut)
        else {
            return;
        };
        let turn_id = turn.id.clone();
        match turn.prompt_ended(prompt_id) {
            EndedPrompt::NotOfThisTurn => {}
            EndedPrompt::LastOfTurn => self.finish_turn(thread_id, outcome).await,
            EndedPrompt::HandedOverTo(message_id) => {
                self.take_in_steer(thread_id, turn_id, message_id).await;
            }
            EndedPrompt::Steer(Steer { message_id, .. }) if outcome.is_ok() => {
                self.take_in_steer(thread_id, turn_id, message_id).await;
            }
            EndedPrompt::Steer(steer) => {
                let _ = self
                    .set_status(thread_id, &steer.message_id, steer.rejected)
                    .await;
            }
        }
    }

    async fn take_in_steer(
        &mut self,
        thread_id: &ThreadId,
        turn_id: TurnId,
        message_id: MessageId,
    ) {
        self.end_quiet(thread_id);
        let said_before: Vec<Step> = self
            .threads
            .get_mut(thread_id)
            .and_then(super::threads::ThreadState::turn_mut)
            .and_then(take_reply)
            .map(Step::without_reason)
            .into_iter()
            .collect();
        let _ = self
            .write(thread_id, move |write| {
                record_steps(write, &turn_id, said_before)?;
                write.set_message_status(&message_id, MessageStatus::Accepted { turn_id })
            })
            .await;
    }

    async fn finish_turn(
        &mut self,
        thread_id: &ThreadId,
        outcome: Result<StopReason, RequestError>,
    ) {
        let at_limit = outcome.as_ref().is_err_and(usage_limit);
        if let Some(turn_id) = self
            .end_turn(thread_id, outcome_of(outcome), at_limit)
            .await
        {
            build_finished_plan(self, thread_id, &turn_id).await;
        }
        self.dispatch(thread_id).await;
    }

    pub(super) async fn end_turn(
        &mut self,
        thread_id: &ThreadId,
        outcome: TurnOutcome,
        at_limit: bool,
    ) -> Option<TurnId> {
        let _ = self
            .close_requests(thread_id, &format!("{NAME}'s turn ended"))
            .await;
        self.end_quiet(thread_id);
        let thread = self.threads.get_mut(thread_id)?;
        let mut turn = thread.session.end_work()?;
        let cause = turn.runaway.stop_cause(turn.stop.is_requested());
        let outcome = settled_outcome(cause, outcome);
        let limited = at_limit && cause == StopCause::None && turn.purpose == TurnPurpose::Messages;
        let waiters = turn.stop.take_waiters();
        let unconfirmed = turn.unconfirmed_steer.take();
        let finished = finish(turn, outcome);
        thread.size_before_compacting = finished.size_after(thread.size_before_compacting);
        let turn_id = finished.id.clone();
        let recorded = self
            .write(thread_id, move |write| {
                write_end(write, finished, limited)?;
                mark_unconfirmed_steer(write, unconfirmed)
            })
            .await;
        answer_stops(waiters);
        recorded.ok()?;
        if limited {
            let _ = self.limit_stops.send(LimitStop {
                thread_id: thread_id.clone(),
                turn_id: turn_id.clone(),
                provider: PROVIDER,
            });
        }
        Some(turn_id)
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
        if self.threads[thread_id].turn().is_some() {
            self.interrupt(thread_id, Some(reply)).await;
            draft_queued_behind_a_stop(self, thread_id).await;
            return;
        }
        let drafted = draft_queued(self, thread_id).await;
        if drafted.is_ok() {
            self.abandon_opening(thread_id);
        }
        let _ = reply.send(drafted);
    }

    fn abandon_opening(&mut self, thread_id: &ThreadId) {
        if let Some(thread) = self.threads.get_mut(thread_id)
            && matches!(thread.session, Session::Opening { .. })
        {
            thread.session = Session::Closed;
        }
    }

    pub(super) async fn interrupt(&mut self, thread_id: &ThreadId, reply: Option<Reply<()>>) {
        let Some(turn) = self
            .threads
            .get_mut(thread_id)
            .and_then(super::threads::ThreadState::turn_mut)
        else {
            answer_stops(reply.into_iter().collect());
            return;
        };
        let Some(stop_id) = turn.stop.request(reply) else {
            return;
        };
        let timeout = turn.quiet.stop_timeout(self.settings.stop_timeout);
        if let Some(Session::Open(open)) = self.threads.get(thread_id).map(|thread| &thread.session)
        {
            open.agent.cancel(&open.session_id);
        }
        self.expire_stop(thread_id.clone(), stop_id, timeout);
        let _ = self.close_requests(thread_id, "The turn was stopped").await;
    }

    pub(super) fn expire_stop(&self, thread_id: ThreadId, stop_id: StopId, after: Duration) {
        self.spawn(async move {
            tokio::time::sleep(after).await;
            Done::StopExpired { thread_id, stop_id }
        });
    }

    pub(super) fn on_stop_expired(&mut self, thread_id: &ThreadId, stop_id: StopId) {
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        let still_stopping = thread
            .turn()
            .is_some_and(|turn| turn.stop.is_current(stop_id));
        if still_stopping && let Some(agent) = thread.session.begin_ending() {
            self.closing.spawn(async move { agent.terminate().await });
        }
    }
}

fn prepend_instructions(
    blocks: &mut Vec<PromptBlock>,
    purpose: TurnPurpose,
    role: PromptRole,
    previous: SentLeadPrompt,
) -> SentLeadPrompt {
    let PromptRole::Lead(writer) = role else {
        return SentLeadPrompt::NotSent;
    };
    if purpose != TurnPurpose::Messages || previous == SentLeadPrompt::Sent(writer) {
        return previous;
    }
    let text = match previous {
        SentLeadPrompt::NotSent => format!(
            "[Mori instructions]\n{}",
            role.antigravity_instructions().expect("lead")
        ),
        SentLeadPrompt::Sent(_) => format!("[Mori setting changed] {}", writer.lead_line()),
    };
    blocks.insert(0, PromptBlock::Text { text });
    SentLeadPrompt::Sent(writer)
}

fn prompt_of(message: &Message) -> Vec<PromptBlock> {
    let parts = message.input.iter().map(|part| match part {
        MessageInput::Text { text } => text.as_str().to_owned(),
        MessageInput::Image { path } => format!("Attached image: {}", path.as_str()),
        MessageInput::File { path } => format!("Attached file: {}", path.as_str()),
    });
    sender_label(&message.origin)
        .into_iter()
        .chain(parts)
        .map(|text| PromptBlock::Text { text })
        .collect()
}

fn context_usage(used: u64, size: u64) -> ContextUsage {
    let used = i64::try_from(used).unwrap_or(i64::MAX);
    ContextUsage {
        input_tokens: used,
        cached_input_tokens: 0,
        output_tokens: 0,
        reasoning_output_tokens: 0,
        total_tokens: used,
        context_window: i64::try_from(size).ok().filter(|size| *size > 0),
    }
}

fn take_reply(turn: &mut Turn) -> Option<AgentItem> {
    turn.reply.take().map(|reply| AgentItem::Message {
        id: reply.item_id,
        text: reply.text,
    })
}

impl FinishedTurn {
    fn size_after(&self, last_known: CompactedSize) -> CompactedSize {
        match (&self.context, self.purpose, &self.outcome) {
            (Some(context), ..) => CompactedSize::of(Some(context.total_tokens), None),
            (None, TurnPurpose::Compact(_), TurnOutcome::Completed) => CompactedSize::Unreported,
            (None, ..) => last_known,
        }
    }
}

fn finish(mut turn: Turn, outcome: TurnOutcome) -> FinishedTurn {
    let mut steps: Vec<Step> = take_reply(&mut turn)
        .map(Step::without_reason)
        .into_iter()
        .collect();
    let unfinished = turn.steps.end_all();
    for step in &unfinished {
        turn.changes.record(&step.item);
    }
    steps.extend(unfinished);
    FinishedTurn {
        id: turn.id,
        purpose: turn.purpose,
        steps,
        changes: turn.changes.finish(),
        context: turn.context,
        outcome,
    }
}

fn record_steps(
    write: &mut ThreadWrite<'_>,
    turn_id: &TurnId,
    steps: Vec<Step>,
) -> Result<(), StoreError> {
    for Step { item, reason } in steps {
        write.append(ThreadEventBody::ItemCompleted {
            turn_id: turn_id.clone(),
            item,
            reason,
        })?;
    }
    Ok(())
}

fn write_end(
    write: &mut ThreadWrite<'_>,
    turn: FinishedTurn,
    limited: bool,
) -> Result<(), StoreError> {
    record_steps(write, &turn.id, turn.steps)?;
    if let (TurnPurpose::Compact(size), TurnOutcome::Completed) = (turn.purpose, &turn.outcome) {
        write.append(ThreadEventBody::ContextCompacted {
            compaction: Compaction {
                started: CompactStart::Asked,
                size,
                summary: None,
            },
        })?;
    }
    let after = if limited {
        TurnPause::Pause(PauseReason::UsageLimit {
            turn_id: turn.id.clone(),
            resets_at: None,
        })
    } else {
        pause_after(&turn.outcome, &turn.id, turn.purpose)
    };
    write_completed_turn(
        write,
        turn.id,
        turn.outcome,
        None,
        turn.changes,
        turn.context,
        after,
    )
}

fn settled_outcome(cause: StopCause, outcome: TurnOutcome) -> TurnOutcome {
    match cause {
        StopCause::Runaway => TurnOutcome::Failed {
            error: runaway::STOPPED_NOTE.to_owned(),
        },
        StopCause::Requested => TurnOutcome::Interrupted,
        StopCause::None => outcome,
    }
}

fn mark_unconfirmed_steer(
    write: &mut ThreadWrite<'_>,
    unconfirmed: Option<Steer>,
) -> Result<(), StoreError> {
    if let Some(steer) = unconfirmed.filter(|steer| steer.rejected != MessageStatus::Cancelled) {
        mark_uncertain(write, steer.message_id, NOT_CONFIRMED.into())?;
    }
    Ok(())
}
