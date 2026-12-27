use std::collections::HashMap;
use std::time::SystemTime;

use kratos_protocol::{
    AdvisorLooks, AdvisorStatus, ChosenModel, HelperKind, MessageStatus, Seq, ThreadEventBody,
    ThreadId, Timestamp, TurnId, TurnOutcome,
};
use kratos_store::{Store, StoreError};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::super::helper_threads::helper_threads;
use super::super::{ApiError, ServerState};
use super::advice::{AlreadySaid, heaviest, read_advice};
use super::asking::{Moment, first_question, message_the_agent_got, news_in, question};
use super::sending::Saying;
use super::thread::{self, AdvisorThread, Reply};
use super::{leave, show, watching_status};

const STEPS_TO_ACT_ON_ADVICE: u64 = 3;

enum Happened {
    Step(TurnId),
    TurnEnded(TurnId),
    TurnStopped,
    Archived,
}

#[must_use = "watching stops when this is dropped"]
pub(in crate::server) fn watch(state: ServerState) -> JoinSet<()> {
    let mut events = state.hub.listen_to_every_thread();
    let mut watching = JoinSet::new();
    watching.spawn(async move {
        let mut watches = JoinSet::new();
        let mut watched: HashMap<ThreadId, mpsc::UnboundedSender<Happened>> = HashMap::new();
        while let Some(event) = events.recv().await {
            while watches.try_join_next().is_some() {}
            let Some(happened) = happened_in(event.event) else {
                continue;
            };
            let is_last = matches!(happened, Happened::Archived);
            let thread_id = event.thread_id;
            let sender = watched.entry(thread_id.clone()).or_insert_with(|| {
                let (sender, happenings) = mpsc::unbounded_channel();
                watches.spawn(Watch::new(state.clone(), thread_id.clone()).run(happenings));
                sender
            });
            let _ = sender.send(happened);
            if is_last {
                watched.remove(&thread_id);
            }
        }
    });
    watching
}

fn happened_in(event: ThreadEventBody) -> Option<Happened> {
    match event {
        ThreadEventBody::ItemCompleted { turn_id, .. } => Some(Happened::Step(turn_id)),
        ThreadEventBody::TurnCompleted {
            turn_id,
            outcome: TurnOutcome::Completed,
            ..
        } => Some(Happened::TurnEnded(turn_id)),
        ThreadEventBody::TurnCompleted { .. } => Some(Happened::TurnStopped),
        ThreadEventBody::ThreadArchived => Some(Happened::Archived),
        _ => None,
    }
}

enum Rest {
    None,
    SinceAdvice(Seq),
    AfterFailure {
        model: ChosenModel,
        ends: FailureEnds,
    },
}

enum FailureEnds {
    WithTurn(TurnId),
    At(SystemTime),
}

struct News {
    lines: Vec<String>,
    until: Seq,
}

fn news_after(store: &Store, watched: &ThreadId, after: Seq) -> Result<News, StoreError> {
    let mut news = News {
        lines: Vec::new(),
        until: after,
    };
    for event in store.events_after(watched, after, usize::MAX)? {
        news.until = event.seq;
        let line = match &event.event {
            ThreadEventBody::MessageStatusChanged {
                message_id,
                status: MessageStatus::Accepted { .. },
            } => store
                .message(watched, message_id)?
                .and_then(message_the_agent_got),
            other => news_in(other),
        };
        news.lines.extend(line);
    }
    Ok(news)
}

fn waits_for_helpers(store: &Store, watched: &ThreadId) -> Result<bool, StoreError> {
    for helper in store.unfinished_helper_threads_of(watched)? {
        let kind = store.helper_of(&helper)?.map(|helper| helper.kind);
        if matches!(kind, Some(HelperKind::Reader | HelperKind::Builder)) {
            return Ok(true);
        }
    }
    Ok(false)
}

struct Watch {
    state: ServerState,
    watched: ThreadId,
    advisor: Option<AdvisorThread>,
    said: AlreadySaid,
    rest: Rest,
}

impl Watch {
    fn new(state: ServerState, watched: ThreadId) -> Watch {
        Watch {
            state,
            watched,
            advisor: None,
            said: AlreadySaid::default(),
            rest: Rest::None,
        }
    }

    async fn run(mut self, mut happenings: mpsc::UnboundedReceiver<Happened>) {
        while let Some(mut latest) = happenings.recv().await {
            while let Ok(newer) = happenings.try_recv() {
                latest = newer;
            }
            if let Err(error) = self.take(latest).await {
                eprintln!(
                    "The advisor could not look at thread {}: {}",
                    self.watched,
                    error.message()
                );
            }
        }
    }

    async fn take(&mut self, latest: Happened) -> Result<(), ApiError> {
        match latest {
            Happened::Archived => thread::retire(&self.state, &self.watched).await,
            Happened::TurnStopped => Ok(()),
            Happened::Step(turn_id) => self.look_if_wanted(&turn_id, &Moment::StillWorking).await,
            Happened::TurnEnded(turn_id) => {
                let moment = self.moment_after_turn().await?;
                self.look_if_wanted(&turn_id, &moment).await
            }
        }
    }

    async fn moment_after_turn(&self) -> Result<Moment, ApiError> {
        let watched = self.watched.clone();
        let waits_for_helpers = self
            .state
            .store
            .call(move |store| waits_for_helpers(store, &watched))
            .await?;
        Ok(if waits_for_helpers {
            Moment::WaitsForHelpers
        } else {
            Moment::EndedItsTurn
        })
    }

    async fn look_if_wanted(&mut self, turn_id: &TurnId, moment: &Moment) -> Result<(), ApiError> {
        let Some(looks) = self.looks_when_on().await? else {
            return self.stop_watching().await;
        };
        if !self.is_time_to_look(looks, moment, turn_id).await? {
            return Ok(());
        }
        self.look(turn_id, moment).await?;
        if looks == AdvisorLooks::WhenTaskEnds
            && matches!(self.rest, Rest::None | Rest::SinceAdvice(_))
        {
            show(&self.state, &self.watched, AdvisorStatus::Away).await?;
        }
        Ok(())
    }

    async fn stop_watching(&mut self) -> Result<(), ApiError> {
        self.rest = Rest::None;
        match self.advisor.take() {
            Some(_) => leave(&self.state, &self.watched).await,
            None => Ok(()),
        }
    }

    async fn looks_when_on(&self) -> Result<Option<AdvisorLooks>, ApiError> {
        let watched = self.watched.clone();
        Ok(self
            .state
            .store
            .call(move |store| {
                let is_on = store.has_advisor_on(&watched)?;
                let looks = store.advisor_settings()?.looks;
                Ok::<_, StoreError>(is_on.then_some(looks))
            })
            .await?)
    }

    async fn is_time_to_look(
        &mut self,
        looks: AdvisorLooks,
        moment: &Moment,
        turn_id: &TurnId,
    ) -> Result<bool, ApiError> {
        let is_turn_over = !matches!(moment, Moment::StillWorking);
        if !is_turn_over && looks == AdvisorLooks::WhenTaskEnds {
            return Ok(false);
        }
        let is_rested = is_turn_over && matches!(self.rest, Rest::SinceAdvice(_))
            || self.has_rested_during(turn_id).await?;
        if is_rested {
            self.rest = Rest::None;
        }
        Ok(is_rested)
    }

    async fn has_rested_during(&self, turn_id: &TurnId) -> Result<bool, ApiError> {
        Ok(match &self.rest {
            Rest::None => true,
            Rest::SinceAdvice(advised) => self.had_time_to_act_since(*advised).await?,
            Rest::AfterFailure { model, ends } => {
                let is_over = match ends {
                    FailureEnds::WithTurn(failed) => failed != turn_id,
                    FailureEnds::At(time) => *time <= SystemTime::now(),
                };
                is_over || thread::chosen_model(&self.state, &self.watched).await? != *model
            }
        })
    }

    async fn had_time_to_act_since(&self, advised: Seq) -> Result<bool, ApiError> {
        let watched = self.watched.clone();
        let steps = self
            .state
            .store
            .call(move |store| store.steps_since(&watched, advised))
            .await?;
        Ok(steps >= STEPS_TO_ACT_ON_ADVICE)
    }

    async fn look(&mut self, turn_id: &TurnId, moment: &Moment) -> Result<(), ApiError> {
        self.let_go_of_unfit_advisor().await?;
        let news = self.news(turn_id).await?;
        if news.lines.is_empty() {
            return Ok(());
        }
        let watching = watching_status(&self.state, &self.watched).await?;
        show(&self.state, &self.watched, watching).await?;
        let (advisor, question) = match self.advisor_and_question(&news, moment).await {
            Ok(asking) => asking,
            Err(error) => {
                let why = error.message().to_owned();
                return self.rest_after_failure(turn_id, why, None).await;
            }
        };
        match thread::ask(&self.state, &self.watched, &advisor, question).await? {
            Reply::Stopped => Ok(()),
            Reply::Said(answer) => self.speak(turn_id, &advisor, &answer).await,
            Reply::CannotWatch { why, until } => self.rest_after_failure(turn_id, why, until).await,
        }
    }

    async fn let_go_of_unfit_advisor(&mut self) -> Result<(), ApiError> {
        if let Some(advisor) = &self.advisor
            && !thread::is_still_right(&self.state, &self.watched, advisor).await?
        {
            self.advisor = None;
        }
        Ok(())
    }

    async fn news(&self, turn_id: &TurnId) -> Result<News, ApiError> {
        let (watched, turn_id) = (self.watched.clone(), turn_id.clone());
        let has_read_until = self.advisor.as_ref().map(|advisor| advisor.has_read_until);
        Ok(self
            .state
            .store
            .call(move |store| {
                let after = match has_read_until {
                    Some(seq) => seq,
                    None => store.end_of_turn_before(&watched, &turn_id)?,
                };
                news_after(store, &watched, after)
            })
            .await?)
    }

    async fn advisor_and_question(
        &mut self,
        news: &News,
        moment: &Moment,
    ) -> Result<(ThreadId, String), ApiError> {
        let text = news.lines.join("\n");
        if let Some(advisor) = &mut self.advisor {
            advisor.has_read_until = news.until;
            return Ok((advisor.id.clone(), question(&text, moment)));
        }
        let started = thread::start(&self.state, &self.watched, news.until).await?;
        let id = started.id.clone();
        self.advisor = Some(started);
        Ok((id, first_question(&text, moment)))
    }

    async fn speak(
        &mut self,
        turn_id: &TurnId,
        advisor: &ThreadId,
        answer: &str,
    ) -> Result<(), ApiError> {
        let advice = self.said.only_new(read_advice(answer));
        let Some(weight) = heaviest(&advice) else {
            return Ok(());
        };
        if self.looks_when_on().await?.is_none() {
            return Ok(());
        }
        let saying = Saying {
            watched: &self.watched,
            advisor,
            advice: &advice,
            weight,
        };
        let lifecycle = self.state.provider_thread(&self.watched).await?.lifecycle;
        let is_passed_on = if lifecycle.running_turn() == Some(turn_id) {
            saying.to_working_agent(&self.state).await?
        } else {
            saying.after_turn(&self.state, turn_id).await?
        };
        if is_passed_on {
            self.said.remember(&advice);
            let advised = helper_threads(&self.state).last_seq(&self.watched).await?;
            self.rest = Rest::SinceAdvice(advised);
        }
        Ok(())
    }

    async fn rest_after_failure(
        &mut self,
        turn_id: &TurnId,
        why: String,
        until: Option<Timestamp>,
    ) -> Result<(), ApiError> {
        self.advisor = None;
        let model = thread::chosen_model(&self.state, &self.watched).await?;
        let provider = model.provider;
        let ends = match &until {
            Some(until) => FailureEnds::At(until.instant()),
            None => FailureEnds::WithTurn(turn_id.clone()),
        };
        self.rest = Rest::AfterFailure { model, ends };
        let status = AdvisorStatus::CannotWatch {
            provider,
            why,
            until,
        };
        show(&self.state, &self.watched, status).await
    }
}
