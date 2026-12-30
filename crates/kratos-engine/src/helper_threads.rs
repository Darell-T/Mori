use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;

use futures_util::StreamExt;
use kratos_protocol::{
    AgentItem, CappedText, CommandPurpose, HandOffThread, Helper, HelperEnd, HelperId, HelperKind,
    HelperMessageDirection, HelperOf, HelperRunId, ItemStatus, MessageId, MessageInput,
    MessageOrigin, MessageStatus, PauseReason, Place, Provider, Question, RequiredText, Seq,
    ThreadEvent, ThreadEventBody, ThreadId, TurnOutcome,
};
use kratos_store::{
    DeliveryClaim, EndHelperThread, HelperThreadEnded, HelperThreadStarted, ProviderThread, Store,
    StoreError, ThreadWrite,
};
use uuid::Uuid;

use crate::hub::{FollowError, Hub};
use crate::providers::helper_news::message;
use crate::providers::{Agent, ProviderError, Providers};
use crate::same_model::{
    canonical_model, fallback_providers, matching_offered_model, provider_has_quota_for,
};
use crate::store_thread::StoreThread;
use crate::worktrees::Worktrees;

#[derive(Clone)]
pub(crate) struct HelperThreads {
    pub(crate) hub: Hub,
    pub(crate) store: StoreThread,
    pub(crate) providers: Providers,
    pub(crate) usage: crate::usage::UsageTracker,
    pub(crate) worktrees: Arc<Worktrees>,
}

struct GivenWork {
    helper: ThreadId,
    run_id: HelperRunId,
    name: RequiredText,
    role: HelperOf,
    place: Place,
    provider: Provider,
    model: Option<RequiredText>,
    giver: WorkGiver,
    given_after: Seq,
}

pub(crate) enum WorkGiver {
    User,
    Agent { thread_id: ThreadId, asked: String },
    Continuation,
}

#[derive(Debug, thiserror::Error)]
enum WatchError {
    #[error(transparent)]
    Follow(#[from] FollowError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

enum HelperProgress {
    Began,
    Step {
        item: AgentItem,
        reason: Option<String>,
        summary: String,
    },
    Said(String),
    Asked(Question),
    End(EndHelperThread, HelperEnd),
    Unchanged,
}

#[derive(Default)]
pub(crate) enum LastHeard {
    #[default]
    Nothing,
    Step(String),
    Words {
        text: String,
        step: Option<String>,
    },
}

impl LastHeard {
    pub(crate) fn from_events(events: impl IntoIterator<Item = ThreadEvent>) -> LastHeard {
        let mut heard = LastHeard::default();
        for event in events {
            heard.hear(event.event);
        }
        heard
    }

    pub(crate) fn hear(&mut self, event: ThreadEventBody) {
        self.note(&progress_of(event));
    }

    pub(crate) fn words(&self) -> Option<&str> {
        match self {
            LastHeard::Words { text, .. } => Some(text),
            LastHeard::Nothing | LastHeard::Step(_) => None,
        }
    }

    pub(crate) fn latest(&self) -> Option<&str> {
        match self {
            LastHeard::Nothing => None,
            LastHeard::Step(text) | LastHeard::Words { text, .. } => Some(text),
        }
    }

    fn note(&mut self, progress: &HelperProgress) {
        match (progress, self) {
            (HelperProgress::Began, heard) => *heard = LastHeard::Nothing,
            (HelperProgress::Said(text), heard) => {
                *heard = LastHeard::Words {
                    text: text.clone(),
                    step: std::mem::take(heard).into_step(),
                };
            }
            (HelperProgress::Step { summary, .. }, LastHeard::Words { step, .. }) => {
                *step = Some(summary.clone());
            }
            (HelperProgress::Step { summary, .. }, heard) => {
                *heard = LastHeard::Step(summary.clone());
            }
            (HelperProgress::Asked(_) | HelperProgress::End(..) | HelperProgress::Unchanged, _) => {
            }
        }
    }

    fn into_step(self) -> Option<String> {
        match self {
            LastHeard::Nothing => None,
            LastHeard::Step(step) => Some(step),
            LastHeard::Words { step, .. } => step,
        }
    }
}

impl HelperThreads {
    pub(crate) async fn last_seq(&self, thread_id: &ThreadId) -> Result<Seq, StoreError> {
        let lookup = thread_id.clone();
        self.store.call(move |store| store.last_seq(&lookup)).await
    }

    pub(crate) async fn follow_if_helper_works(
        &self,
        thread_id: &ThreadId,
        before: Seq,
        giver: WorkGiver,
    ) -> Result<(), StoreError> {
        let helper = thread_id.clone();
        let work = self
            .store
            .call(move |store| work_since(store, helper, before, giver))
            .await?;
        match work {
            Some(work) => self.watch_work(work).await,
            None => Ok(()),
        }
    }

    async fn watch_work(&self, work: GivenWork) -> Result<(), StoreError> {
        let helper = Helper {
            id: helper_id(&work.helper),
            name: work.name.clone(),
            launched_by: None,
        };
        let (thread_id, model) = (work.helper.clone(), work.model.clone());
        let run_id = work.run_id.clone();
        let told = asked_by_parent(&work);
        let started = self
            .hub
            .write(work.role.parent.clone(), move |write| {
                let started = write.start_helper_thread(helper, &run_id, work.given_after)?;
                if started == HelperThreadStarted::Now
                    && let Some(model) = model
                {
                    write.append(ThreadEventBody::HelperModelKnown {
                        helper_id: helper_id(&thread_id),
                        model,
                    })?;
                }
                if let Some(told) = told {
                    write.append(told)?;
                }
                Ok(started)
            })
            .await?
            .value;
        if started == HelperThreadStarted::Now {
            let helpers = self.clone();
            tokio::spawn(async move {
                let helper = work.helper.clone();
                if let Err(error) = helpers.follow(work).await {
                    eprintln!("Kratos lost sight of the helper {helper}: {error}");
                }
            });
        }
        Ok(())
    }

    pub(crate) async fn stop_helpers_of(&self, parent: &ThreadId) -> Result<(), ProviderError> {
        let lookup = parent.clone();
        let unfinished = self
            .store
            .call(move |store| store.unfinished_helper_threads_of(&lookup))
            .await?;
        for helper in unfinished {
            self.stop_helper(parent, helper).await?;
        }
        Ok(())
    }

    pub(crate) async fn cancel_automatic_continue(
        &self,
        helper: &ThreadId,
    ) -> Result<ProviderThread, StoreError> {
        Ok(self
            .hub
            .write(helper.clone(), keep_from_continuing_by_itself)
            .await?
            .value)
    }

    pub(crate) async fn stop_helper(
        &self,
        parent: &ThreadId,
        helper: ThreadId,
    ) -> Result<(), ProviderError> {
        self.stop_run(parent, helper).await.map(drop)
    }

    async fn stop_run(
        &self,
        parent: &ThreadId,
        helper: ThreadId,
    ) -> Result<(HelperThreadEnded, ProviderThread), ProviderError> {
        let ended = self
            .end(
                parent,
                &helper,
                EndHelperThread::RightAway,
                HelperEnd::Stopped,
                None,
            )
            .await?;
        let stopped = self.cancel_automatic_continue(&helper).await?;
        if let Ok(agent) = self.providers.agent(stopped.thread.provider) {
            agent.stop(helper).await?;
        }
        Ok((ended, stopped))
    }

    pub(crate) async fn stop_helper_by_user(
        &self,
        parent: &ThreadId,
        helper: ThreadId,
    ) -> Result<(), ProviderError> {
        let lookup = helper.clone();
        let run = self
            .store
            .call(move |store| {
                let run = store.helper_run(&lookup)?;
                store.helper_of(&lookup).map(|role| run.zip(role))
            })
            .await?;
        let (ended, thread) = self.stop_run(parent, helper.clone()).await?;
        let Some(((run_id, after), role)) = run else {
            return Ok(());
        };
        if ended != HelperThreadEnded::Now
            || matches!(role.kind, HelperKind::Reviewer | HelperKind::Advisor)
        {
            return Ok(());
        }
        let lookup = helper.clone();
        let progress = self
            .store
            .call(move |store| stopped_progress(store, &lookup, after))
            .await?;
        let place = self.where_it_built(role.kind, &thread.place).await;
        let text = format!(
            "[Your helper \"{}\" (thread {helper}) was stopped by the user. Do not restart it or redo its work. \
             Check what it left, and ask the user if the rest of the task depends on it.{place}]\n\n{progress}",
            thread.thread.title
        );
        self.send_report(parent, &helper, format!("user-stop:{run_id}"), text)
            .await
    }

    async fn follow(&self, work: GivenWork) -> Result<(), WatchError> {
        let mut pages = self
            .hub
            .follow(work.helper.clone(), work.given_after)
            .await?;
        let mut heard = LastHeard::default();
        let mut tried_providers = vec![work.provider];
        while let Some(page) = pages.next().await {
            let ending = self.apply_page(&work, page?, &mut heard).await?;
            let Some((when, end)) = ending else { continue };
            let Some((when, end)) = self
                .resolve_end(&work, &mut tried_providers, when, end)
                .await?
            else {
                continue;
            };
            if self.finish(&work, when, end, &heard).await?.is_break() {
                break;
            }
        }
        Ok(())
    }

    async fn apply_page(
        &self,
        work: &GivenWork,
        page: Vec<ThreadEvent>,
        heard: &mut LastHeard,
    ) -> Result<Option<(EndHelperThread, HelperEnd)>, StoreError> {
        let mut ending = None;
        for event in page {
            let progress = progress_of(event.event);
            heard.note(&progress);
            match progress {
                HelperProgress::End(when, end) => ending = Some((when, end)),
                HelperProgress::Began => ending = None,
                other => self.take(work, other).await?,
            }
        }
        Ok(ending)
    }

    async fn resolve_end(
        &self,
        work: &GivenWork,
        tried: &mut Vec<Provider>,
        when: EndHelperThread,
        end: HelperEnd,
    ) -> Result<Option<(EndHelperThread, HelperEnd)>, StoreError> {
        let id = work.helper.clone();
        let stored = self
            .store
            .call(move |store| store.provider_thread(&id))
            .await?;
        let Some(reason @ PauseReason::UsageLimit { .. }) =
            stored.lifecycle.pause_reason().cloned()
        else {
            return Ok(Some((when, end)));
        };
        if HelperKind::STARTED_BY_AGENTS.contains(&work.role.kind)
            && self.try_fallback(work, stored, tried).await?
        {
            return Ok(None);
        }
        Ok(Some((EndHelperThread::RightAway, paused(reason))))
    }

    async fn try_fallback(
        &self,
        work: &GivenWork,
        stored: ProviderThread,
        tried: &mut Vec<Provider>,
    ) -> Result<bool, StoreError> {
        let Some(request) = self.fallback(&stored, tried).await else {
            return Ok(false);
        };
        tried.push(request.provider);
        let model = request
            .model
            .clone()
            .filter(|id| Some(id) != stored.settings.model.as_ref());
        match self.hand_off(stored, request, Some(work.role.kind)).await {
            Ok(()) => {
                if let Some(model) = model {
                    self.hub
                        .append(
                            work.role.parent.clone(),
                            ThreadEventBody::HelperModelKnown {
                                helper_id: helper_id(&work.helper),
                                model,
                            },
                        )
                        .await?;
                }
                Ok(true)
            }
            Err(error) => {
                eprintln!("Could not hand off helper {}: {error}", work.helper);
                Ok(false)
            }
        }
    }

    async fn fallback(&self, stored: &ProviderThread, tried: &[Provider]) -> Option<HandOffThread> {
        let from = stored.thread.provider;
        let model = canonical_model(from, stored.settings.model.as_ref()?.as_str())?;
        let &provider = fallback_providers(from)
            .iter()
            .find(|provider| !tried.contains(provider))?;
        let agent = self.providers.agent(provider).ok()?;
        refresh_fallback_usage(&agent, &stored.thread.id).await?;
        let offered = agent.models().await.ok()?;
        let target = matching_offered_model(provider, model, &offered)?;
        let account = self.usage.account(provider)?;
        provider_has_quota_for(provider, &target.id, &account)
            .then(|| fallback_request(provider, target, stored.settings.effort))
            .flatten()
    }

    async fn take(&self, work: &GivenWork, progress: HelperProgress) -> Result<(), StoreError> {
        match progress {
            HelperProgress::Unchanged
            | HelperProgress::End(..)
            | HelperProgress::Began
            | HelperProgress::Said(_) => {}
            HelperProgress::Step { item, reason, .. } => {
                let step = ThreadEventBody::HelperStep {
                    helper_id: helper_id(&work.helper),
                    item,
                    reason,
                };
                self.hub.append(work.role.parent.clone(), step).await?;
            }
            HelperProgress::Asked(question) => {
                self.report(
                    work,
                    format!("question:{}", question.id),
                    asked(work, &question),
                )
                .await;
            }
        }
        Ok(())
    }

    async fn finish(
        &self,
        work: &GivenWork,
        when: EndHelperThread,
        end: HelperEnd,
        heard: &LastHeard,
    ) -> Result<ControlFlow<()>, StoreError> {
        let place = self.where_it_built(work.role.kind, &work.place).await;
        let report = finished(work, &end, heard.latest(), &place);
        let reply = heard.words().map(|text| {
            message(
                helper_id(&work.helper),
                HelperMessageDirection::FromHelper,
                text,
            )
        });
        match self
            .end(&work.role.parent, &work.helper, when, end, reply)
            .await?
        {
            HelperThreadEnded::StillBusy => return Ok(ControlFlow::Continue(())),
            HelperThreadEnded::Before => {}
            HelperThreadEnded::Now => {
                if let Some(report) = report
                    && work.role.kind != HelperKind::Reviewer
                {
                    self.report(work, format!("run:{}", work.run_id), report)
                        .await;
                }
            }
        }
        Ok(ControlFlow::Break(()))
    }

    async fn where_it_built(&self, kind: HelperKind, place: &Place) -> String {
        let (HelperKind::Builder, Place::Worktree(worktree)) = (kind, place) else {
            return String::new();
        };
        let branch = worktree.branch.as_deref().unwrap_or("no branch");
        let uncommitted = self
            .worktrees
            .uncommitted_files(Path::new(&worktree.path))
            .await;
        let not_committed = match uncommitted {
            Ok(0) => " No uncommitted files.".to_owned(),
            Err(_) => " The uncommitted file count is unknown.".to_owned(),
            Ok(1) => " 1 file was not committed.".to_owned(),
            Ok(count) => format!(" {count} files were not committed."),
        };
        format!(
            " Its changes are in its own copy of the project, {}, on {branch}. They are not in \
             your folder until you bring them in.{not_committed}",
            worktree.path
        )
    }

    async fn end(
        &self,
        parent: &ThreadId,
        helper: &ThreadId,
        when: EndHelperThread,
        end: HelperEnd,
        reply: Option<ThreadEventBody>,
    ) -> Result<HelperThreadEnded, StoreError> {
        let helper = helper.clone();
        Ok(self
            .hub
            .write(parent.clone(), move |write| {
                write.end_helper_thread(&helper, when, end, reply)
            })
            .await?
            .value)
    }

    async fn report(&self, work: &GivenWork, key: String, text: String) {
        if let Err(error) = self
            .send_report(&work.role.parent, &work.helper, key, text)
            .await
        {
            eprintln!(
                "Kratos could not pass the helper {}'s news to thread {}: {error}",
                work.helper, work.role.parent
            );
        }
    }

    async fn send_report(
        &self,
        parent: &ThreadId,
        helper: &ThreadId,
        key: String,
        text: String,
    ) -> Result<(), ProviderError> {
        let Some(text) = RequiredText::new(&text) else {
            return Ok(());
        };
        let lookup = parent.clone();
        let provider = self
            .store
            .call(move |store| store.provider_thread(&lookup))
            .await?
            .thread
            .provider;
        let agent = self
            .providers
            .agent(provider)
            .map_err(ProviderError::Unavailable)?;
        let message_id = MessageId::new(Uuid::new_v4().to_string());
        let lookup = helper.clone();
        let claim_key = key.clone();
        let report_id = message_id.clone();
        let claim = self
            .hub
            .write(parent.clone(), move |write| {
                write.claim_helper_delivery_for_follow(&lookup, &claim_key, &report_id)
            })
            .await?
            .value;
        if claim == DeliveryClaim::Taken {
            return Ok(());
        }
        let sent = agent
            .send(
                parent.clone(),
                message_id.clone(),
                vec![MessageInput::Text { text }],
                MessageOrigin::HelperReport {
                    helper: helper.clone(),
                },
            )
            .await;
        let helper = helper.clone();
        self.hub
            .write(parent.clone(), move |write| {
                write.cancel_helper_report_if_wait_claimed(&helper, &key, &message_id)
            })
            .await?;
        sent.map(drop)
    }
}

fn keep_from_continuing_by_itself(
    write: &mut ThreadWrite<'_>,
) -> Result<ProviderThread, StoreError> {
    let thread = write.provider_thread()?;
    if let Some(PauseReason::UsageLimit { .. }) = thread.lifecycle.pause_reason() {
        write.pause(PauseReason::Interrupted)?;
    }
    Ok(thread)
}

fn work_since(
    store: &Store,
    helper: ThreadId,
    before: Seq,
    giver: WorkGiver,
) -> Result<Option<GivenWork>, StoreError> {
    let Some(role) = store.helper_of(&helper)? else {
        return Ok(None);
    };
    if role.kind == HelperKind::Advisor {
        return Ok(None);
    }
    if store.provider_thread(&role.parent)?.lifecycle.is_archived() {
        return Ok(None);
    }
    let thread = store.provider_thread(&helper)?;
    let given_after = work_begins_after(store, &thread, before)?;
    let name = RequiredText::new(&thread.thread.title);
    Ok(given_after.zip(name).map(|(given_after, name)| GivenWork {
        helper,
        run_id: HelperRunId::new(Uuid::new_v4().to_string()),
        name,
        role,
        place: thread.place,
        provider: thread.thread.provider,
        model: thread.settings.model,
        giver,
        given_after,
    }))
}

fn work_begins_after(
    store: &Store,
    helper: &ProviderThread,
    before: Seq,
) -> Result<Option<Seq>, StoreError> {
    let thread_id = &helper.thread.id;
    if let Some(sign) = first_sign_of_work(store, thread_id, before)? {
        return Ok(Some(Seq::new(sign.get() - 1)));
    }
    let is_paused = helper.lifecycle.pause_reason().is_some();
    if is_paused || store.pending_messages(thread_id)?.is_empty() {
        return Ok(None);
    }
    store.last_seq(thread_id).map(Some)
}

fn first_sign_of_work(
    store: &Store,
    helper: &ThreadId,
    before: Seq,
) -> Result<Option<Seq>, StoreError> {
    let since = store.events_after(helper, before, usize::MAX)?;
    Ok(since
        .into_iter()
        .find(|event| {
            matches!(
                event.event,
                ThreadEventBody::TurnStarted { .. } | ThreadEventBody::ThreadPaused { .. }
            )
        })
        .map(|event| event.seq))
}

fn asked_by_parent(work: &GivenWork) -> Option<ThreadEventBody> {
    match &work.giver {
        WorkGiver::Agent { thread_id, asked } if *thread_id == work.role.parent => Some(message(
            helper_id(&work.helper),
            HelperMessageDirection::ToHelper,
            asked,
        )),
        WorkGiver::Agent { .. } | WorkGiver::User | WorkGiver::Continuation => None,
    }
}

fn helper_id(thread_id: &ThreadId) -> HelperId {
    HelperId::new(thread_id.as_str().to_owned())
}

fn progress_of(event: ThreadEventBody) -> HelperProgress {
    match event {
        ThreadEventBody::TurnStarted { .. } => HelperProgress::Began,
        ThreadEventBody::ItemCompleted { item, reason, .. } => item_done(item, reason),
        ThreadEventBody::TurnCompleted { outcome, .. } => turn_ended(outcome),
        ThreadEventBody::MessageStatusChanged {
            status: MessageStatus::Cancelled | MessageStatus::Draft,
            ..
        } => HelperProgress::End(EndHelperThread::WhenIdle, HelperEnd::Stopped),
        ThreadEventBody::ThreadPaused { reason } => {
            HelperProgress::End(EndHelperThread::RightAway, paused(reason))
        }
        ThreadEventBody::ThreadArchived => {
            HelperProgress::End(EndHelperThread::RightAway, HelperEnd::Stopped)
        }
        ThreadEventBody::QuestionAsked { question } if question.blocking => {
            HelperProgress::Asked(question)
        }
        _ => HelperProgress::Unchanged,
    }
}

fn stopped_progress(store: &Store, helper: &ThreadId, after: Seq) -> Result<String, StoreError> {
    let mut heard = LastHeard::default();
    for event in store.events_after(helper, after, usize::MAX)? {
        let progress = progress_of(event.event);
        if !matches!(progress, HelperProgress::Began) {
            heard.note(&progress);
        }
    }
    Ok(match heard {
        LastHeard::Words {
            text,
            step: Some(step),
        } => format!("{text}\n\n{step}"),
        LastHeard::Words { text, step: None } | LastHeard::Step(text) => text,
        LastHeard::Nothing => "It had not completed any steps yet.".to_owned(),
    })
}

fn item_done(item: AgentItem, reason: Option<String>) -> HelperProgress {
    let step = match item {
        AgentItem::Message { text, .. } | AgentItem::Plan { text, .. } => {
            return if text.trim().is_empty() {
                HelperProgress::Unchanged
            } else {
                HelperProgress::Said(text)
            };
        }
        AgentItem::Command {
            ref command,
            ref purpose,
            status,
            ..
        } => command_summary(command, purpose, status),
        AgentItem::FileChanges {
            ref changes,
            status,
            ..
        } => {
            let paths: Vec<_> = changes.iter().map(|change| change.path.as_str()).collect();
            let action = if status == ItemStatus::Completed {
                "Edited"
            } else {
                "Tried to edit"
            };
            format!("{action} {}", paths.join(", "))
        }
        AgentItem::Other {
            ref provider_type,
            ref target,
            ..
        } => tool_summary(provider_type, target.as_deref()),
        AgentItem::Report { .. } => "Prepared a report".to_owned(),
    };
    HelperProgress::Step {
        item,
        reason,
        summary: format!(
            "Latest step: {}.",
            CappedText::keeping_both_ends(&step, 512).text
        ),
    }
}

fn command_summary(command: &str, purpose: &CommandPurpose, status: ItemStatus) -> String {
    match (purpose, status) {
        (CommandPurpose::Read { path }, ItemStatus::Completed) => format!("Read {path}"),
        (CommandPurpose::Search { query }, ItemStatus::Completed) => {
            format!("Searched for {query}")
        }
        (_, ItemStatus::Completed) => format!("Ran {command}"),
        _ => format!("Tried to run {command}"),
    }
}

fn tool_summary(provider_type: &str, target: Option<&str>) -> String {
    let tool = provider_type
        .strip_prefix("tool_use:")
        .unwrap_or(provider_type);
    match (tool, target) {
        ("Read" | "NotebookRead", Some(path)) => format!("Read {path}"),
        ("Grep" | "Glob" | "WebSearch" | "webSearch", Some(query)) => {
            format!("Searched for {query}")
        }
        (_, Some(target)) => format!("Used {tool} on {target}"),
        (_, None) => format!("Used {tool}"),
    }
}

fn turn_ended(outcome: TurnOutcome) -> HelperProgress {
    match outcome {
        TurnOutcome::Completed => HelperProgress::End(EndHelperThread::WhenIdle, HelperEnd::Done),
        TurnOutcome::Interrupted => {
            HelperProgress::End(EndHelperThread::RightAway, HelperEnd::Stopped)
        }
        TurnOutcome::Failed { error } => {
            HelperProgress::End(EndHelperThread::RightAway, HelperEnd::Failed { why: error })
        }
    }
}

fn paused(reason: PauseReason) -> HelperEnd {
    match reason {
        PauseReason::Interrupted => HelperEnd::Stopped,
        PauseReason::TimedOut { .. } => HelperEnd::Failed {
            why: "Its turn took too long".to_owned(),
        },
        PauseReason::UsageLimit { .. } => HelperEnd::Failed {
            why: "Its provider's usage limit is reached".to_owned(),
        },
        PauseReason::TurnFailed { error, .. }
        | PauseReason::Refused { error, .. }
        | PauseReason::DeliveryUncertain { error, .. }
        | PauseReason::Unavailable { error } => HelperEnd::Failed { why: error },
    }
}

fn finished(
    work: &GivenWork,
    end: &HelperEnd,
    last_words: Option<&str>,
    place: &str,
) -> Option<String> {
    let result = match end {
        HelperEnd::Stopped => return None,
        HelperEnd::Done => "finished. Check its work before you rely on it".to_owned(),
        HelperEnd::Failed { why } => format!(
            "failed: {why}. If get_thread shows it as paused, a message to it waits until the user \
             resumes it"
        ),
    };
    let words = last_words.unwrap_or("It left no message.");
    Some(format!(
        "[Your helper {} {result}.{place}]\n\n{words}",
        named(work)
    ))
}

fn asked(work: &GivenWork, question: &Question) -> String {
    let asked: Vec<&str> = question
        .items
        .iter()
        .map(|item| item.question.as_str())
        .collect();
    format!(
        "[Your helper {} waits for an answer. Answer it with answer_question, question id {}. \
         get_thread shows its choices. If only the user can know, ask the user.]\n\n{}",
        named(work),
        question.id,
        asked.join("\n")
    )
}

fn named(work: &GivenWork) -> String {
    format!("\"{}\" (thread {})", work.name.as_str(), work.helper)
}

async fn refresh_fallback_usage(agent: &Agent<'_>, thread_id: &ThreadId) -> Option<()> {
    match agent {
        Agent::Claude(claude) => claude.refresh_account_usage().await.ok(),
        _ => agent.refresh_usage(thread_id).await.ok(),
    }
}

fn fallback_request(
    provider: Provider,
    target: &kratos_protocol::OfferedModel,
    effort: Option<kratos_protocol::Effort>,
) -> Option<HandOffThread> {
    Some(HandOffThread {
        provider,
        model: Some(RequiredText::new(&target.id)?),
        effort: effort.filter(|effort| target.efforts.contains(effort)),
        input: Vec::new(),
    })
}
