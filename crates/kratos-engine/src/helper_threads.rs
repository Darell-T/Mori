use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;

use futures_util::StreamExt;
use kratos_protocol::{
    AgentItem, Helper, HelperEnd, HelperId, HelperKind, HelperMessageDirection, HelperOf,
    HelperRunId, MessageId, MessageInput, MessageOrigin, MessageStatus, PauseReason, Place,
    Question, RequiredText, Seq, ThreadEventBody, ThreadId, TurnOutcome,
};
use kratos_store::{
    DeliveryClaim, EndHelperThread, HelperThreadEnded, HelperThreadStarted, ProviderThread, Store,
    StoreError, ThreadWrite,
};
use uuid::Uuid;

use crate::hub::{FollowError, Hub};
use crate::providers::helper_news::message;
use crate::providers::{ProviderError, Providers};
use crate::store_thread::StoreThread;
use crate::worktrees::Worktrees;

#[derive(Clone)]
pub(crate) struct HelperThreads {
    pub(crate) hub: Hub,
    pub(crate) store: StoreThread,
    pub(crate) providers: Providers,
    pub(crate) worktrees: Arc<Worktrees>,
}

struct GivenWork {
    helper: ThreadId,
    run_id: HelperRunId,
    name: RequiredText,
    role: HelperOf,
    place: Place,
    model: Option<RequiredText>,
    giver: WorkGiver,
    given_after: Seq,
}

pub(crate) enum WorkGiver {
    User,
    Agent { thread_id: ThreadId, asked: String },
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
    Step(ThreadEventBody),
    Said(String),
    Asked(Question),
    EndsWhenIdle(HelperEnd),
    Ended(HelperEnd),
    Unchanged,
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
        self.end(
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
        Ok(())
    }

    async fn follow(&self, work: GivenWork) -> Result<(), WatchError> {
        let mut pages = self
            .hub
            .follow(work.helper.clone(), work.given_after)
            .await?;
        let mut last_words = None;
        while let Some(page) = pages.next().await {
            for event in page? {
                let progress = progress_of(&work.helper, event.event);
                if self
                    .take(&work, progress, &mut last_words)
                    .await?
                    .is_break()
                {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    async fn take(
        &self,
        work: &GivenWork,
        progress: HelperProgress,
        last_words: &mut Option<String>,
    ) -> Result<ControlFlow<()>, StoreError> {
        match progress {
            HelperProgress::Unchanged => Ok(ControlFlow::Continue(())),
            HelperProgress::Began => {
                *last_words = None;
                Ok(ControlFlow::Continue(()))
            }
            HelperProgress::Said(text) => {
                *last_words = Some(text);
                Ok(ControlFlow::Continue(()))
            }
            HelperProgress::Step(step) => {
                self.hub.append(work.role.parent.clone(), step).await?;
                Ok(ControlFlow::Continue(()))
            }
            HelperProgress::Asked(question) => {
                self.report(
                    work,
                    format!("question:{}", question.id),
                    asked(work, &question),
                )
                .await;
                Ok(ControlFlow::Continue(()))
            }
            HelperProgress::EndsWhenIdle(end) => {
                self.finish(work, EndHelperThread::WhenIdle, end, last_words)
                    .await
            }
            HelperProgress::Ended(end) => {
                self.finish(work, EndHelperThread::RightAway, end, last_words)
                    .await
            }
        }
    }

    async fn finish(
        &self,
        work: &GivenWork,
        when: EndHelperThread,
        end: HelperEnd,
        last_words: &Option<String>,
    ) -> Result<ControlFlow<()>, StoreError> {
        let place = self.where_it_built(work).await;
        let report = finished(work, &end, last_words.as_deref(), &place);
        let reply = last_words.as_deref().map(|text| {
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

    async fn where_it_built(&self, work: &GivenWork) -> String {
        let (HelperKind::Builder, Place::Worktree(worktree)) = (work.role.kind, &work.place) else {
            return String::new();
        };
        let branch = worktree.branch.as_deref().unwrap_or("no branch");
        let uncommitted = self
            .worktrees
            .uncommitted_files(Path::new(&worktree.path))
            .await;
        let not_committed = match uncommitted {
            Ok(0) | Err(_) => String::new(),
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
        if let Err(error) = self.send_report(work, key, text).await {
            eprintln!(
                "Kratos could not pass the helper {}'s news to thread {}: {error}",
                work.helper, work.role.parent
            );
        }
    }

    async fn send_report(
        &self,
        work: &GivenWork,
        key: String,
        text: String,
    ) -> Result<(), ProviderError> {
        let Some(text) = RequiredText::new(&text) else {
            return Ok(());
        };
        let parent = work.role.parent.clone();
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
        let helper = work.helper.clone();
        let claim_key = key.clone();
        let report_id = message_id.clone();
        let claim = self
            .hub
            .write(parent.clone(), move |write| {
                write.claim_helper_delivery_for_follow(&helper, &claim_key, &report_id)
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
                    helper: work.helper.clone(),
                },
            )
            .await;
        let helper = work.helper.clone();
        self.hub
            .write(parent, move |write| {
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
        WorkGiver::Agent { .. } | WorkGiver::User => None,
    }
}

fn helper_id(thread_id: &ThreadId) -> HelperId {
    HelperId::new(thread_id.as_str().to_owned())
}

fn progress_of(helper: &ThreadId, event: ThreadEventBody) -> HelperProgress {
    match event {
        ThreadEventBody::TurnStarted { .. } => HelperProgress::Began,
        ThreadEventBody::ItemCompleted { item, reason, .. } => item_done(helper, item, reason),
        ThreadEventBody::TurnCompleted { outcome, .. } => turn_ended(outcome),
        ThreadEventBody::MessageStatusChanged {
            status: MessageStatus::Cancelled | MessageStatus::Draft,
            ..
        } => HelperProgress::EndsWhenIdle(HelperEnd::Stopped),
        ThreadEventBody::ThreadPaused { reason } => HelperProgress::Ended(paused(reason)),
        ThreadEventBody::ThreadArchived => HelperProgress::Ended(HelperEnd::Stopped),
        ThreadEventBody::QuestionAsked { question } if question.blocking => {
            HelperProgress::Asked(question)
        }
        _ => HelperProgress::Unchanged,
    }
}

fn item_done(helper: &ThreadId, item: AgentItem, reason: Option<String>) -> HelperProgress {
    match item {
        AgentItem::Message { text, .. } | AgentItem::Plan { text, .. } => {
            HelperProgress::Said(text)
        }
        item => HelperProgress::Step(ThreadEventBody::HelperStep {
            helper_id: helper_id(helper),
            item,
            reason,
        }),
    }
}

fn turn_ended(outcome: TurnOutcome) -> HelperProgress {
    match outcome {
        TurnOutcome::Completed => HelperProgress::EndsWhenIdle(HelperEnd::Done),
        TurnOutcome::Interrupted => HelperProgress::Ended(HelperEnd::Stopped),
        TurnOutcome::Failed { error } => HelperProgress::Ended(HelperEnd::Failed { why: error }),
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
