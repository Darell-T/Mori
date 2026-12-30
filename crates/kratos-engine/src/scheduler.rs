use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use kratos_protocol::{
    AccountUsage, Allowance, Continuation, ContinuationId, ContinuationState, PauseReason,
    Provider, ThreadId, Timestamp, TurnId, UsageBucket, UsageWait, UsageWindow,
};
use kratos_store::{ContinueCheckbox, StoreError, ThreadWrite};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::clock::Clock;
use crate::helper_threads::{HelperThreads, WorkGiver};
use crate::hub::Hub;
use crate::providers::{Agent, Continued, ProviderError, Providers};
use crate::same_model::antigravity_bucket_for;
use crate::store_thread::StoreThread;
use crate::usage::{LimitStop, UsageTracker};
use crate::worktrees::Worktrees;

const AUTOMATIC_WINDOW_MINUTES: i64 = 300;
const RECHECK_AFTER: Duration = Duration::from_secs(5 * 60);
const STORE_RETRY_BASE: Duration = Duration::from_secs(1);

#[derive(Debug, thiserror::Error)]
pub enum SchedulerError {
    #[error("Unknown continuation {0}")]
    UnknownContinuation(ContinuationId),
    #[error("{0}")]
    Conflict(String),
    #[error("The Codex provider has stopped")]
    Stopped,
    #[error(transparent)]
    Store(#[from] StoreError),
}

fn provider_display_name(provider: Provider) -> &'static str {
    match provider {
        Provider::Codex => "Codex",
        Provider::Claude => "Claude",
        Provider::Antigravity => "Antigravity",
    }
}

struct UsageAssessment {
    waits_on: UsageWait,
    spent: Vec<(String, UsageWindow)>,
    resets_at: Option<Timestamp>,
}

fn assess_usage(
    provider: Provider,
    account: Option<&AccountUsage>,
    applies: impl Fn(&str) -> bool,
) -> UsageAssessment {
    let mut spent = account.map(spent_windows).unwrap_or_default();
    spent.retain(|(bucket, _)| applies(bucket));
    let waits_on = UsageWait {
        provider,
        account: account.and_then(|account| account.account.clone()),
        limit_ids: spent.iter().map(|(bucket, _)| bucket.clone()).collect(),
    };
    let resets_at = spent
        .iter()
        .map(|(_, window)| window.resets_at.clone())
        .collect::<Option<Vec<Timestamp>>>()
        .and_then(|resets| resets.into_iter().max_by_key(Timestamp::instant));
    UsageAssessment {
        waits_on,
        spent,
        resets_at,
    }
}

fn auto_schedule_refusal(
    provider: Provider,
    spent: &[(String, UsageWindow)],
    resets_at: Option<&Timestamp>,
    now: SystemTime,
) -> Option<String> {
    let name = provider_display_name(provider);
    if spent.is_empty() {
        return Some(format!("{name} did not say which limit stopped the turn"));
    }
    let Some(resets_at) = resets_at else {
        return Some(format!("{name} did not say when the limit resets"));
    };
    if let Some((limit, _)) = spent
        .iter()
        .find(|(_, window)| window.window_minutes.is_none())
    {
        return Some(format!(
            "{name} reported the limit {limit}, whose window Kratos does not know"
        ));
    }
    if spent
        .iter()
        .any(|(_, window)| window.window_minutes != Some(AUTOMATIC_WINDOW_MINUTES))
    {
        return Some("The wait is longer than the five-hour window".to_owned());
    }
    (resets_at.instant() <= now)
        .then(|| format!("{name} refused the turn for a limit it says already reset"))
}

fn continuation_reset(
    planned: Option<Timestamp>,
    found_spent_window: bool,
    paused: Option<Timestamp>,
) -> Option<Timestamp> {
    if found_spent_window {
        planned
    } else {
        planned.or(paused)
    }
}

fn source_pause_reset(paused: Option<PauseReason>, turn_id: &TurnId) -> Option<Option<Timestamp>> {
    match paused {
        Some(PauseReason::UsageLimit {
            turn_id: paused_turn,
            resets_at,
        }) if paused_turn == *turn_id => Some(resets_at),
        _ => None,
    }
}

fn spent_windows(account: &AccountUsage) -> Vec<(String, UsageWindow)> {
    account
        .buckets
        .iter()
        .filter_map(|bucket| spent_window(bucket).map(|window| (bucket.limit_id.clone(), window)))
        .collect()
}

pub(crate) fn spent_window(bucket: &UsageBucket) -> Option<UsageWindow> {
    let full = |window: &&UsageWindow| window.used_percent >= 100;
    let windows = [bucket.secondary.as_ref(), bucket.primary.as_ref()];
    let full_window = windows.into_iter().flatten().find(full);
    match (full_window, &bucket.reached) {
        (Some(window), _) => Some(window.clone()),
        (None, Some(_)) => bucket
            .secondary
            .clone()
            .or_else(|| bucket.primary.clone())
            .or(Some(UsageWindow {
                used_percent: 100,
                window_minutes: None,
                resets_at: None,
            })),
        (None, None) => None,
    }
}

fn may_continue(waits_on: &UsageWait, account: Option<&AccountUsage>) -> Readiness {
    let Some(account) = account else {
        return Readiness::Unanswered;
    };
    if waits_on.account.is_some() && account.account != waits_on.account {
        return Readiness::AccountChanged;
    }
    match &account.allowance {
        Allowance::Unavailable { .. } => return Readiness::Unanswered,
        Allowance::Blocked => return Readiness::StillSpent,
        Allowance::Allowed => {}
    }
    let still_spent = spent_windows(account)
        .iter()
        .any(|(limit_id, _)| waits_on.limit_ids.contains(limit_id));
    if still_spent {
        Readiness::StillSpent
    } else {
        Readiness::Ready
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Readiness {
    Ready,
    StillSpent,
    Unanswered,
    AccountChanged,
}

enum Request {
    SetContinueCheckbox {
        continuation_id: ContinuationId,
        checkbox: ContinueCheckbox,
        reply: oneshot::Sender<Result<Continuation, SchedulerError>>,
    },
}

#[derive(Clone)]
pub struct SchedulerHandle {
    requests: mpsc::Sender<Request>,
}

impl SchedulerHandle {
    pub async fn schedule(
        &self,
        continuation_id: ContinuationId,
    ) -> Result<Continuation, SchedulerError> {
        self.set_continue_checkbox(continuation_id, ContinueCheckbox::Checked)
            .await
    }

    pub async fn unschedule(
        &self,
        continuation_id: ContinuationId,
    ) -> Result<Continuation, SchedulerError> {
        self.set_continue_checkbox(continuation_id, ContinueCheckbox::Unchecked)
            .await
    }

    async fn set_continue_checkbox(
        &self,
        continuation_id: ContinuationId,
        checkbox: ContinueCheckbox,
    ) -> Result<Continuation, SchedulerError> {
        let (reply, answer) = oneshot::channel();
        self.requests
            .send(Request::SetContinueCheckbox {
                continuation_id,
                checkbox,
                reply,
            })
            .await
            .map_err(|_| SchedulerError::Stopped)?;
        answer.await.map_err(|_| SchedulerError::Stopped)?
    }
}

type WakeTimer = (SystemTime, Pin<Box<dyn Future<Output = ()> + Send>>);

struct Scheduler {
    hub: Hub,
    store: StoreThread,
    usage: UsageTracker,
    providers: Providers,
    worktrees: Arc<Worktrees>,
    clock: Arc<dyn Clock>,
    pending: HashMap<ContinuationId, PendingWake>,
}

struct PendingWake {
    at: SystemTime,
    store_failures: u32,
}

pub async fn start(
    hub: Hub,
    store: StoreThread,
    usage: UsageTracker,
    providers: Providers,
    worktrees: Arc<Worktrees>,
    mut stops: mpsc::UnboundedReceiver<LimitStop>,
) -> Result<SchedulerHandle, StoreError> {
    let mut scheduler = Scheduler {
        hub,
        store: store.clone(),
        clock: usage.clock(),
        usage,
        providers,
        worktrees,
        pending: HashMap::new(),
    };
    for (_, continuation) in store.call(|store| store.open_continuations()).await? {
        scheduler.arm_if_scheduled(&continuation);
    }
    let unplanned_stops = collect_unplanned_stops(&store).await?;
    let (requests, mut incoming) = mpsc::channel(16);
    tokio::spawn(async move {
        let mut next_wake: Option<WakeTimer> = None;
        for stop in unplanned_stops {
            if let Err(error) = scheduler.on_stop(stop).await {
                eprintln!("cannot recover a usage continuation: {error}");
            }
        }
        loop {
            scheduler.sync_wake(&mut next_wake);
            tokio::select! {
                Some(stop) = stops.recv() => {
                    if let Err(error) = scheduler.on_stop(stop).await {
                        eprintln!("cannot plan a usage continuation: {error}");
                    }
                },
                Some(wake_at) = wait_next(&mut next_wake) => scheduler.on_wake(wake_at).await,
                request = incoming.recv() => match request {
                    Some(request) => scheduler.on_request(request).await,
                    None => return,
                },
            }
        }
    });
    Ok(SchedulerHandle { requests })
}

async fn collect_unplanned_stops(store: &StoreThread) -> Result<Vec<LimitStop>, StoreError> {
    let mut unplanned = Vec::new();
    for provider in Provider::ALL {
        let stops = store
            .call(move |store| store.unplanned_usage_stops(provider))
            .await?;
        unplanned.extend(stops.into_iter().map(|(thread_id, turn_id)| LimitStop {
            thread_id,
            turn_id,
            provider,
        }));
    }
    Ok(unplanned)
}

async fn wait_next(next: &mut Option<WakeTimer>) -> Option<SystemTime> {
    match next {
        Some((wake_at, sleep)) => {
            let wake_at = *wake_at;
            sleep.as_mut().await;
            *next = None;
            Some(wake_at)
        }
        None => std::future::pending().await,
    }
}

fn record_stop_plan(
    write: &mut ThreadWrite<'_>,
    stop: &LimitStop,
    assessment: UsageAssessment,
    now: SystemTime,
) -> Result<Option<Continuation>, StoreError> {
    let thread = write.provider_thread()?;
    let source_reset = source_pause_reset(thread.lifecycle.pause_reason().cloned(), &stop.turn_id);
    let Some(source_reset) = source_reset else {
        return Ok(None);
    };
    if thread.thread.provider != stop.provider || thread.lifecycle.running_turn().is_some() {
        return Ok(None);
    }
    let resets_at = continuation_reset(
        assessment.resets_at,
        !assessment.spent.is_empty(),
        source_reset,
    );
    let state =
        match auto_schedule_refusal(stop.provider, &assessment.spent, resets_at.as_ref(), now) {
            Some(why) => ContinuationState::AwaitingUser { why },
            None => ContinuationState::Scheduled,
        };
    let continuation = Continuation {
        id: ContinuationId::new(Uuid::new_v4().to_string()),
        turn_id: stop.turn_id.clone(),
        waits_on: assessment.waits_on,
        resets_at,
        state,
    };
    let added = write.add_continuation(continuation.clone())?;
    Ok(added.then_some(continuation))
}

impl Scheduler {
    fn sync_wake(&self, next_wake: &mut Option<WakeTimer>) {
        let earliest = self.pending.values().map(|wake| wake.at).min();
        match (earliest, next_wake.as_ref().map(|(at, _)| *at)) {
            (None, _) => *next_wake = None,
            (Some(at), Some(current)) if at == current => {}
            (Some(at), _) => *next_wake = Some((at, self.clock.sleep_until(at))),
        }
    }

    fn arm(&mut self, id: &ContinuationId, at: Option<&Timestamp>) {
        let at = at
            .map(Timestamp::instant)
            .unwrap_or_else(|| self.clock.now() + RECHECK_AFTER);
        self.arm_at(id, at, 0);
    }

    fn arm_at(&mut self, id: &ContinuationId, at: SystemTime, store_failures: u32) {
        self.pending
            .insert(id.clone(), PendingWake { at, store_failures });
    }

    fn arm_if_scheduled(&mut self, continuation: &Continuation) {
        if continuation.state == ContinuationState::Scheduled {
            self.arm(&continuation.id, continuation.resets_at.as_ref());
        }
    }

    fn disarm(&mut self, id: &ContinuationId) {
        self.pending.remove(id);
    }

    async fn on_stop(&mut self, stop: LimitStop) -> Result<(), StoreError> {
        let _ = self.refresh_usage(stop.provider, &stop.thread_id).await;
        let own_bucket = self.own_bucket(&stop).await?;
        let assessment = assess_usage(
            stop.provider,
            self.usage.account(stop.provider).as_ref(),
            |bucket| own_bucket.is_none_or(|own| own == bucket),
        );
        let now = self.clock.now();
        let thread_id = stop.thread_id.clone();
        let added = self
            .hub
            .write(thread_id, move |write| {
                record_stop_plan(write, &stop, assessment, now)
            })
            .await?;
        if let Some(added) = added.value {
            self.arm_if_scheduled(&added);
        }
        Ok(())
    }

    async fn own_bucket(&self, stop: &LimitStop) -> Result<Option<&'static str>, StoreError> {
        if stop.provider != Provider::Antigravity {
            return Ok(None);
        }
        let lookup = stop.thread_id.clone();
        let thread = self
            .store
            .call(move |store| store.provider_thread(&lookup))
            .await?;
        Ok(thread
            .settings
            .model
            .and_then(|model| antigravity_bucket_for(model.as_str())))
    }

    async fn on_wake(&mut self, wake_at: SystemTime) {
        let cutoff = wake_at.max(self.clock.now());
        let due: Vec<(ContinuationId, u32)> = self
            .pending
            .iter()
            .filter(|(_, wake)| wake.at <= cutoff)
            .map(|(id, wake)| (id.clone(), wake.store_failures))
            .collect();
        for (id, _) in &due {
            self.pending.remove(id);
        }
        for (id, store_failures) in due {
            self.on_due(id, store_failures).await;
        }
    }

    async fn on_due(&mut self, id: ContinuationId, store_failures: u32) {
        let lookup = id.clone();
        let found = match self
            .store
            .call(move |store| store.continuation(&lookup))
            .await
        {
            Ok(found) => found,
            Err(error) => {
                return self.retry_after_store_failure(&id, None, store_failures, &error);
            }
        };
        let Some((thread_id, continuation)) = found else {
            return;
        };
        if continuation.state != ContinuationState::Scheduled {
            return;
        }
        if let Err(error) = self.resume_or_wait(&thread_id, &continuation).await {
            self.retry_after_store_failure(&id, Some(&thread_id), store_failures, &error);
        }
    }

    fn retry_after_store_failure(
        &mut self,
        id: &ContinuationId,
        thread_id: Option<&ThreadId>,
        store_failures: u32,
        error: &StoreError,
    ) {
        let wait = STORE_RETRY_BASE
            .saturating_mul(2u32.saturating_pow(store_failures))
            .min(RECHECK_AFTER);
        eprintln!(
            "cannot update continuation {id} of thread {}, trying again in {wait:?}: {error}",
            thread_id.map_or_else(|| "(not read yet)".to_owned(), ToString::to_string),
        );
        self.arm_at(
            id,
            self.clock.now() + wait,
            store_failures.saturating_add(1),
        );
    }

    async fn refresh_usage(
        &self,
        provider: Provider,
        thread_id: &ThreadId,
    ) -> Result<(), ProviderError> {
        self.agent(provider)?.refresh_usage(thread_id).await
    }

    fn agent(&self, provider: Provider) -> Result<Agent<'_>, ProviderError> {
        self.providers
            .agent(provider)
            .map_err(ProviderError::Unavailable)
    }

    async fn resume_or_wait(
        &mut self,
        thread_id: &ThreadId,
        continuation: &Continuation,
    ) -> Result<(), StoreError> {
        let provider = continuation.waits_on.provider;
        let refreshed = self.refresh_usage(provider, thread_id).await;
        let account = self.usage.account(provider);
        let readiness = match refreshed {
            Ok(()) => may_continue(&continuation.waits_on, account.as_ref()),
            Err(_) => Readiness::Unanswered,
        };
        match readiness {
            Readiness::Ready => self.send(thread_id, continuation).await,
            Readiness::StillSpent => {
                self.wait_again(thread_id, continuation, account.as_ref())
                    .await
            }
            Readiness::Unanswered => {
                let why = match self.providers.agent(provider) {
                    Err(missing) => missing,
                    Ok(_) => format!(
                        "{} did not say whether the account may run",
                        provider_display_name(provider)
                    ),
                };
                self.check_again_later(thread_id, continuation, &why);
                Ok(())
            }
            Readiness::AccountChanged => {
                self.hand_to_user(thread_id, continuation, "The signed-in account changed")
                    .await
            }
        }
    }

    async fn send(
        &mut self,
        thread_id: &ThreadId,
        continuation: &Continuation,
    ) -> Result<(), StoreError> {
        let helpers = HelperThreads {
            hub: self.hub.clone(),
            store: self.store.clone(),
            providers: self.providers.clone(),
            usage: self.usage.clone(),
            worktrees: self.worktrees.clone(),
        };
        let before = helpers.last_seq(thread_id).await?;
        let sent = match self.agent(continuation.waits_on.provider) {
            Ok(agent) => {
                agent
                    .continue_thread(thread_id.clone(), continuation.id.clone())
                    .await
            }
            Err(error) => Err(error),
        };
        match sent {
            Ok(Continued::Queued) => {
                helpers
                    .follow_if_helper_works(thread_id, before, WorkGiver::User)
                    .await
            }
            Ok(Continued::NotOpen) => Ok(()),
            Ok(Continued::NeedsUser(why)) => self.hand_to_user(thread_id, continuation, &why).await,
            Ok(Continued::NotYet(why)) => {
                self.check_again_later(thread_id, continuation, &why);
                Ok(())
            }
            Err(error) => {
                self.check_again_later(thread_id, continuation, &error.to_string());
                Ok(())
            }
        }
    }

    async fn wait_again(
        &mut self,
        thread_id: &ThreadId,
        continuation: &Continuation,
        account: Option<&AccountUsage>,
    ) -> Result<(), StoreError> {
        let waits_on = &continuation.waits_on;
        let keeps_its_buckets =
            waits_on.provider == Provider::Antigravity && !waits_on.limit_ids.is_empty();
        let assessed = assess_usage(waits_on.provider, account, |bucket| {
            !keeps_its_buckets || waits_on.limit_ids.iter().any(|id| id == bucket)
        });
        let has_reset_passed = assessed
            .resets_at
            .as_ref()
            .map(Timestamp::instant)
            .is_some_and(|reset| reset <= self.clock.now());
        if has_reset_passed {
            let why = format!(
                "{} still reports the limit spent after its reset time",
                provider_display_name(continuation.waits_on.provider)
            );
            self.check_again_later(thread_id, continuation, &why);
            return Ok(());
        }
        let id = continuation.id.clone();
        let replanned = self
            .hub
            .write(thread_id.clone(), move |write| {
                write.replan_continuation(&id, &assessed.waits_on, assessed.resets_at)
            })
            .await?
            .value;
        if let Some(replanned) = replanned {
            self.arm_if_scheduled(&replanned);
        }
        Ok(())
    }

    fn check_again_later(&mut self, thread_id: &ThreadId, continuation: &Continuation, why: &str) {
        eprintln!(
            "continuation {} of thread {thread_id} checks again in {RECHECK_AFTER:?}: {why}",
            continuation.id
        );
        self.arm(&continuation.id, None);
    }

    async fn hand_to_user(
        &self,
        thread_id: &ThreadId,
        continuation: &Continuation,
        why: &str,
    ) -> Result<(), StoreError> {
        let state = ContinuationState::AwaitingUser {
            why: why.to_owned(),
        };
        let (id, resets_at) = (continuation.id.clone(), continuation.resets_at.clone());
        self.hub
            .write(thread_id.clone(), move |write| {
                write.update_continuation(&id, resets_at, state)
            })
            .await?;
        Ok(())
    }

    async fn on_request(&mut self, request: Request) {
        match request {
            Request::SetContinueCheckbox {
                continuation_id,
                checkbox,
                reply,
            } => {
                let _ = reply.send(self.set_continue_checkbox(continuation_id, checkbox).await);
            }
        }
    }

    async fn set_continue_checkbox(
        &mut self,
        id: ContinuationId,
        checkbox: ContinueCheckbox,
    ) -> Result<Continuation, SchedulerError> {
        let write_id = id.clone();
        let updated = self
            .hub
            .write_for_continuation(id.clone(), move |write| {
                write.set_continue_checkbox(&write_id, checkbox)
            })
            .await?
            .ok_or_else(|| SchedulerError::UnknownContinuation(id.clone()))?
            .value
            .ok_or_else(|| {
                SchedulerError::Conflict("The continuation was already sent or cancelled".into())
            })?;
        match checkbox {
            ContinueCheckbox::Checked if !self.pending.contains_key(&id) => {
                self.arm_if_scheduled(&updated);
            }
            ContinueCheckbox::Checked => {}
            ContinueCheckbox::Unchecked => self.disarm(&id),
        }
        Ok(updated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(minutes: i64, used_percent: i32, resets_at: &str) -> UsageWindow {
        UsageWindow {
            used_percent,
            window_minutes: Some(minutes),
            resets_at: Some(Timestamp::try_from(resets_at.to_owned()).unwrap()),
        }
    }

    fn account(allowance: Allowance, buckets: Vec<UsageBucket>) -> AccountUsage {
        AccountUsage {
            provider: Provider::Codex,
            account: Some("acct".into()),
            plan: Some("plus".into()),
            allowance,
            buckets,
            read_at: Timestamp::now().unwrap(),
        }
    }

    fn bucket(
        limit_id: &str,
        primary: Option<UsageWindow>,
        secondary: Option<UsageWindow>,
    ) -> UsageBucket {
        UsageBucket {
            limit_id: limit_id.into(),
            name: None,
            primary,
            secondary,
            reached: None,
        }
    }

    const SOON: &str = "2030-01-01T05:00:00.000Z";
    const LATER: &str = "2030-01-07T00:00:00.000Z";

    fn assess_and_plan(
        provider: Provider,
        account: Option<&AccountUsage>,
        now: SystemTime,
    ) -> (UsageAssessment, ContinuationState) {
        let assessed = assess_usage(provider, account, |_| true);
        let state = match auto_schedule_refusal(
            provider,
            &assessed.spent,
            assessed.resets_at.as_ref(),
            now,
        ) {
            Some(why) => ContinuationState::AwaitingUser { why },
            None => ContinuationState::Scheduled,
        };
        (assessed, state)
    }

    #[test]
    fn the_pauses_reset_stands_in_only_when_the_plan_found_no_spent_window() {
        let planned = Some(Timestamp::try_from(SOON.to_owned()).unwrap());
        let pause = Some(Timestamp::try_from(LATER.to_owned()).unwrap());

        assert_eq!(continuation_reset(None, false, pause.clone()), pause);
        assert_eq!(continuation_reset(None, true, pause.clone()), None);
        assert_eq!(continuation_reset(planned.clone(), true, pause), planned);
        assert_eq!(continuation_reset(None, false, None), None);
    }

    #[test]
    fn only_a_spent_five_hour_window_with_a_reset_resumes_on_its_own() {
        let five_hours = account(
            Allowance::Blocked,
            vec![bucket(
                "codex",
                Some(window(300, 100, SOON)),
                Some(window(10080, 40, LATER)),
            )],
        );
        let weekly = account(
            Allowance::Blocked,
            vec![bucket(
                "codex",
                Some(window(300, 20, SOON)),
                Some(window(10080, 100, LATER)),
            )],
        );
        let unknown_reset = account(
            Allowance::Blocked,
            vec![bucket(
                "codex",
                Some(UsageWindow {
                    resets_at: None,
                    ..window(300, 100, SOON)
                }),
                None,
            )],
        );

        let (automatic, state) =
            assess_and_plan(Provider::Codex, Some(&five_hours), SystemTime::UNIX_EPOCH);
        assert_eq!(state, ContinuationState::Scheduled);
        assert_eq!(
            automatic.resets_at.as_ref().map(Timestamp::as_str),
            Some(SOON)
        );
        assert_eq!(automatic.waits_on.limit_ids, ["codex"]);
        for (asks, usage) in [
            ("weekly", Some(&weekly)),
            ("unknown reset", Some(&unknown_reset)),
            ("no read", None),
        ] {
            let (_, state) = assess_and_plan(Provider::Codex, usage, SystemTime::UNIX_EPOCH);
            assert!(
                matches!(state, ContinuationState::AwaitingUser { .. }),
                "{asks}: {state:?}"
            );
        }
        assert_eq!(
            assess_usage(Provider::Codex, Some(&weekly), |_| true)
                .resets_at
                .as_ref()
                .map(Timestamp::as_str),
            Some(LATER)
        );
    }

    #[test]
    fn a_five_hour_stop_whose_reset_already_passed_waits_for_the_user() {
        let five_hours = account(
            Allowance::Blocked,
            vec![bucket("codex", Some(window(300, 100, SOON)), None)],
        );
        let reset = assess_usage(Provider::Codex, Some(&five_hours), |_| true)
            .resets_at
            .expect("the window says when it resets")
            .instant();

        let (_, before_state) = assess_and_plan(
            Provider::Codex,
            Some(&five_hours),
            reset - Duration::from_secs(1),
        );
        let (_, at_reset_state) = assess_and_plan(Provider::Codex, Some(&five_hours), reset);

        assert_eq!(before_state, ContinuationState::Scheduled);
        assert!(
            matches!(&at_reset_state, ContinuationState::AwaitingUser { why } if why.contains("already reset")),
            "{at_reset_state:?}"
        );
    }

    #[test]
    fn the_latest_reset_of_the_spent_windows_wins_by_time_not_by_text() {
        let earlier = "2030-01-01T05:00:00Z";
        let later = "2030-01-01T05:00:00.500Z";
        let two_spent = account(
            Allowance::Blocked,
            vec![
                bucket("codex", Some(window(300, 100, earlier)), None),
                bucket("codex_other", Some(window(300, 100, later)), None),
            ],
        );

        let assessed = assess_usage(Provider::Codex, Some(&two_spent), |_| true);
        assert_eq!(
            assessed.resets_at.as_ref().map(Timestamp::as_str),
            Some(later)
        );
    }

    #[test]
    fn antigravity_waits_for_the_spent_model_group_even_with_an_allowed_account() {
        let mut usage = account(
            Allowance::Allowed,
            vec![
                bucket("Claude Models", Some(window(300, 100, SOON)), None),
                bucket("Gemini Models", Some(window(300, 50, SOON)), None),
            ],
        );
        usage.provider = Provider::Antigravity;
        let assessment = assess_usage(Provider::Antigravity, Some(&usage), |_| true);
        assert_eq!(assessment.waits_on.limit_ids, ["Claude Models"]);
        assert_eq!(
            may_continue(&assessment.waits_on, Some(&usage)),
            Readiness::StillSpent
        );
        usage.buckets[0].primary = Some(window(300, 20, LATER));
        assert_eq!(
            may_continue(&assessment.waits_on, Some(&usage)),
            Readiness::Ready
        );
    }

    #[test]
    fn with_both_model_groups_spent_only_the_threads_own_group_sets_the_wait() {
        let mut usage = account(
            Allowance::Blocked,
            vec![
                bucket("Claude Models", Some(window(300, 100, SOON)), None),
                bucket("Gemini Models", None, Some(window(10080, 100, LATER))),
            ],
        );
        usage.provider = Provider::Antigravity;

        let own = assess_usage(Provider::Antigravity, Some(&usage), |bucket| {
            bucket == "Claude Models"
        });
        assert_eq!(own.waits_on.limit_ids, ["Claude Models"]);
        assert_eq!(own.resets_at.as_ref().map(Timestamp::as_str), Some(SOON));

        usage.buckets[0].primary = Some(window(300, 0, LATER));
        usage.allowance = Allowance::Allowed;
        assert_eq!(
            may_continue(&own.waits_on, Some(&usage)),
            Readiness::Ready,
            "Gemini is still spent"
        );
    }

    #[test]
    fn a_continuation_goes_only_on_an_allowed_read_with_every_waited_bucket_back() {
        let waits_on = UsageWait {
            provider: Provider::Codex,
            account: Some("acct".into()),
            limit_ids: vec!["codex".into(), "codex_other".into()],
        };
        let back = || {
            vec![
                bucket("codex", Some(window(300, 0, LATER)), None),
                bucket("codex_other", Some(window(300, 0, LATER)), None),
            ]
        };
        let one_spent = vec![
            bucket("codex", Some(window(300, 0, LATER)), None),
            bucket("codex_other", Some(window(300, 100, LATER)), None),
        ];
        let mut other_account = account(Allowance::Allowed, back());
        other_account.account = Some("someone else".into());
        let unavailable = Allowance::Unavailable {
            reason: "no answer".into(),
        };

        assert_eq!(
            may_continue(&waits_on, Some(&account(Allowance::Allowed, back()))),
            Readiness::Ready
        );
        assert_eq!(
            may_continue(&waits_on, Some(&account(Allowance::Allowed, one_spent))),
            Readiness::StillSpent
        );
        assert_eq!(
            may_continue(&waits_on, Some(&account(Allowance::Blocked, back()))),
            Readiness::StillSpent
        );
        assert_eq!(
            may_continue(&waits_on, Some(&account(unavailable, back()))),
            Readiness::Unanswered
        );
        assert_eq!(may_continue(&waits_on, None), Readiness::Unanswered);
        assert_eq!(
            may_continue(&waits_on, Some(&other_account)),
            Readiness::AccountChanged
        );
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(128))]

        #[test]
        fn auto_schedule_only_accepts_five_hour_future_resets(
            window_minutes in proptest::option::of(proptest::prop_oneof![
                proptest::prelude::Just(60i64),
                proptest::prelude::Just(300i64),
                proptest::prelude::Just(10_080i64),
            ]),
            used_percent in 0i32..=100i32,
            in_future in proptest::prelude::any::<bool>(),
        ) {
            let now = Timestamp::try_from(SOON.to_owned()).expect("soon").instant();
            let reset_str = if in_future { LATER } else { SOON };
            let win = UsageWindow {
                used_percent,
                window_minutes,
                resets_at: Some(Timestamp::try_from(reset_str.to_owned()).expect("reset")),
            };
            let acct = account(Allowance::Blocked, vec![bucket("codex", Some(win), None)]);
            let assessed = assess_usage(Provider::Codex, Some(&acct), |_| true);
            let refusal = auto_schedule_refusal(
                Provider::Codex,
                &assessed.spent,
                assessed.resets_at.as_ref(),
                now,
            );
            let should_schedule = used_percent >= 100
                && window_minutes == Some(AUTOMATIC_WINDOW_MINUTES)
                && in_future;
            proptest::prop_assert_eq!(refusal.is_none(), should_schedule);
        }

        #[test]
        fn may_continue_never_returns_ready_when_blocked_or_waited_bucket_spent(
            used_a in 0i32..=100i32,
            used_b in 0i32..=100i32,
            allowance in proptest::prop_oneof![
                proptest::prelude::Just(Allowance::Allowed),
                proptest::prelude::Just(Allowance::Blocked),
            ],
            account_id in proptest::prop_oneof![
                proptest::prelude::Just("acct-1"),
                proptest::prelude::Just("acct-2"),
            ],
        ) {
            let waits_on = UsageWait {
                provider: Provider::Codex,
                account: Some("acct-1".into()),
                limit_ids: vec!["codex".into()],
            };
            let mut acct = account(
                allowance.clone(),
                vec![
                    bucket("codex", Some(window(300, used_a, LATER)), None),
                    bucket("other", Some(window(300, used_b, LATER)), None),
                ],
            );
            acct.account = Some(account_id.into());
            let readiness = may_continue(&waits_on, Some(&acct));
            let expected = if account_id != "acct-1" {
                Readiness::AccountChanged
            } else if allowance == Allowance::Blocked || used_a >= 100 {
                Readiness::StillSpent
            } else {
                Readiness::Ready
            };
            proptest::prop_assert_eq!(readiness, expected);
        }
    }
}
