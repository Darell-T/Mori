use std::collections::HashMap;
use std::future::Future;
use std::time::{Duration, Instant};

use kratos_acp_client::{Agent, Incoming, SessionId};
use kratos_protocol::{
    Message, MessageId, PauseReason, SlashCommand, ThreadId, TurnId, TurnOutcome,
};
use kratos_store::{StoreError, ThreadWrite};
use tokio::sync::{mpsc, oneshot};

use super::quiet::reached;
use super::threads::{Session, SessionConfig, ThreadState, Work};
use super::{AntigravitySettings, NAME, PROVIDER};
use crate::hub::Hub;
use crate::providers::ProviderError;
use crate::providers::changes::ChangesRecorder;
use crate::providers::commands::{CommonCommand, QueueCommand, Reply, ThreadCommand};
use crate::providers::queue::{mark_uncertain, pause_if_waiting};
use crate::providers::recovery::{UnfinishedEntry, settle_closed, unfinished_threads};
use crate::providers::stops::{StopId, fail_stops};
use crate::store_thread::StoreThread;
use crate::usage::LimitStop;

const QUEUED_EVENTS: usize = 256;
const IDLE_CHECK_EVERY: Duration = Duration::from_secs(60);
const RESTARTED: &str = "Kratos restarted before Antigravity confirmed it had the message";

pub(super) enum Command {
    Common(CommonCommand),
    GetReady {
        thread_id: ThreadId,
        reply: Reply<()>,
    },
    Discard {
        thread_id: ThreadId,
        message_id: MessageId,
        reply: Reply<Message>,
    },
    SlashCommands {
        thread_id: ThreadId,
        reply: Reply<Vec<SlashCommand>>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
}

impl From<QueueCommand> for Command {
    fn from(command: QueueCommand) -> Self {
        Self::Common(CommonCommand::Queue(command))
    }
}

impl From<ThreadCommand> for Command {
    fn from(command: ThreadCommand) -> Self {
        Self::Common(CommonCommand::Thread(command))
    }
}

pub(super) struct AgentEvent {
    pub thread_id: ThreadId,
    pub epoch: u64,
    pub incoming: Incoming,
}

pub(super) struct Connected {
    pub agent: Agent,
    pub session_id: SessionId,
    pub config: SessionConfig,
}

pub(super) enum Done {
    Opened {
        thread_id: ThreadId,
        epoch: u64,
        result: Result<Connected, String>,
        finished: oneshot::Sender<()>,
    },
    StopExpired {
        thread_id: ThreadId,
        stop_id: StopId,
    },
}

enum Lifecycle {
    Running,
    Parked { reason: String },
}

pub(super) struct Actor {
    pub settings: AntigravitySettings,
    pub limit_stops: mpsc::UnboundedSender<LimitStop>,
    pub hub: Hub,
    pub store: StoreThread,
    pub threads: HashMap<ThreadId, ThreadState>,
    pub closing: tokio::task::JoinSet<()>,
    pub events: mpsc::Sender<AgentEvent>,
    lifecycle: Lifecycle,
    last_epoch: u64,
    incoming: mpsc::Receiver<AgentEvent>,
    done: mpsc::UnboundedSender<Done>,
    completions: mpsc::UnboundedReceiver<Done>,
}

impl Actor {
    pub(super) async fn recover(
        settings: AntigravitySettings,
        hub: Hub,
        store: StoreThread,
        limit_stops: mpsc::UnboundedSender<LimitStop>,
    ) -> Result<Self, StoreError> {
        let unfinished = store
            .call(|store| unfinished_threads(store, PROVIDER))
            .await?;
        for (thread_id, recovery) in unfinished {
            hub.write(thread_id, move |write| {
                settle_recovery(write, recovery.work)
            })
            .await?;
        }
        let (events, incoming) = mpsc::channel(QUEUED_EVENTS);
        let (done, completions) = mpsc::unbounded_channel();
        Ok(Self {
            settings,
            limit_stops,
            hub,
            store,
            threads: HashMap::new(),
            closing: tokio::task::JoinSet::new(),
            events,
            lifecycle: Lifecycle::Running,
            last_epoch: 0,
            incoming,
            done,
            completions,
        })
    }

    pub(super) async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        let mut idle_check = tokio::time::interval(self.settings.idle_close.min(IDLE_CHECK_EVERY));
        idle_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let quiet_due = self.next_quiet_turn();
            tokio::select! {
                biased;
                command = commands.recv() => match command {
                    Some(Command::Shutdown { reply }) => {
                        self.shutdown().await;
                        let _ = reply.send(());
                        return;
                    }
                    Some(command) => self.on_command(command).await,
                    None => {
                        self.shutdown().await;
                        return;
                    }
                },
                Some(done) = self.completions.recv() => self.on_done(done).await,
                Some(event) = self.incoming.recv() => self.on_event(event).await,
                Some(closed) = self.closing.join_next(), if !self.closing.is_empty() => {
                    closed.expect("an Antigravity close task never panics");
                }
                () = reached(quiet_due) => self.show_quiet_turns(Instant::now()),
                _ = idle_check.tick() => self.close_idle_sessions().await,
            }
        }
    }

    pub(super) fn spawn<F>(&self, work: F)
    where
        F: Future<Output = Done> + Send + 'static,
    {
        let done = self.done.clone();
        tokio::spawn(async move {
            let _ = done.send(work.await);
        });
    }

    pub(super) fn next_epoch(&mut self) -> u64 {
        self.last_epoch += 1;
        self.last_epoch
    }

    async fn on_done(&mut self, done: Done) {
        match done {
            Done::Opened {
                thread_id,
                epoch,
                result,
                finished,
            } => self.on_opened(thread_id, epoch, result, finished).await,
            Done::StopExpired { thread_id, stop_id } => {
                self.on_stop_expired(&thread_id, stop_id);
            }
        }
    }

    pub(super) async fn write<T, F>(
        &mut self,
        thread_id: &ThreadId,
        job: F,
    ) -> Result<T, ProviderError>
    where
        F: FnOnce(&mut ThreadWrite<'_>) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        self.refuse_if_parked()?;
        match self.hub.write(thread_id.clone(), job).await {
            Ok(written) => Ok(written.value),
            Err(error) if error.is_refusal() => Err(ProviderError::Store(error)),
            Err(error) => {
                self.park(format!("Kratos could not record {NAME}'s work: {error}"));
                Err(ProviderError::Store(error))
            }
        }
    }

    fn park(&mut self, reason: String) {
        eprintln!("{reason}, so {NAME} stops");
        for thread in self.threads.values_mut() {
            if let Some(turn) = thread.turn_mut() {
                fail_stops(turn.stop.take_waiters(), &reason);
            }
            if let Session::Open(open) = std::mem::replace(&mut thread.session, Session::Closed) {
                self.closing.spawn(async move { open.agent.close().await });
            }
        }
        self.lifecycle = Lifecycle::Parked { reason };
    }

    pub(super) fn refuse_if_parked(&self) -> Result<(), ProviderError> {
        match &self.lifecycle {
            Lifecycle::Parked { reason } => Err(ProviderError::Unavailable(reason.clone())),
            Lifecycle::Running => Ok(()),
        }
    }

    async fn close_idle_sessions(&mut self) {
        let Some(before) = Instant::now().checked_sub(self.settings.idle_close) else {
            return;
        };
        for (id, thread) in &mut self.threads {
            if thread.is_idle_since(before)
                && crate::providers::can_idle_close(&self.store, id).await
                && let Session::Open(open) = std::mem::replace(&mut thread.session, Session::Closed)
            {
                self.closing.spawn(async move { open.agent.close().await });
            }
        }
    }

    async fn shutdown(&mut self) {
        for thread_id in self.threads.keys().cloned().collect::<Vec<_>>() {
            let _ = self
                .close_requests(&thread_id, "Kratos is shutting down")
                .await;
        }
        for (_, thread) in self.threads.drain() {
            match thread.session {
                Session::Open(open) => {
                    self.closing.spawn(async move { open.agent.close().await });
                }
                Session::Opening { finished, .. } => {
                    self.closing.spawn(async move {
                        let _ = finished.await;
                    });
                }
                Session::Ending(_) | Session::Closed => {}
            }
        }
        loop {
            tokio::select! {
                Some(done) = self.completions.recv() => self.on_done(done).await,
                closed = self.closing.join_next() => match closed {
                    Some(closed) => closed.expect("an Antigravity close task never panics"),
                    None => return,
                },
            }
        }
    }
}

fn settle_recovery(write: &mut ThreadWrite<'_>, work: UnfinishedEntry) -> Result<(), StoreError> {
    let cancelled = crate::providers::runaway::cancel_pending_runaway_warnings(write)?;
    settle_closed(write, &work.requests, "Kratos restarted")?;
    if let Some(turn_id) = work.running_turn {
        interrupt_unfinished(write, turn_id)?;
    }
    for message_id in work
        .sending
        .into_iter()
        .filter(|id| !cancelled.contains(id))
    {
        mark_uncertain(write, message_id, RESTARTED.to_owned())?;
    }
    Ok(())
}

fn interrupt_unfinished(write: &mut ThreadWrite<'_>, turn_id: TurnId) -> Result<(), StoreError> {
    write.complete_turn(
        turn_id,
        TurnOutcome::Interrupted,
        ChangesRecorder::default().finish(),
        None,
    )?;
    pause_if_waiting(write, PauseReason::Interrupted)
}

impl Work {
    pub(super) fn idle() -> Self {
        Self::Idle {
            since: Instant::now(),
        }
    }
}
