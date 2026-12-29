use std::time::{Duration, Instant};

use kratos_codex_client::{Codex, methods, types};
use kratos_protocol::ThreadId;

use super::ProviderError;
use super::actor::{Actor, DeferrableCommand, Reply, ServerDone};
use super::approvals::WaitingRequests;
use super::connection::launch;
use super::servers::{
    CloseReason, MAX_SERVERS, OutstandingRequest, RunningServer, ServerKey, ServerState,
    TerminalCheck,
};
use super::spare::{self, SpareServer};
use super::threads::ThreadLink;

fn backoff_error(wait: Duration) -> ProviderError {
    ProviderError::Unavailable(format!(
        "Codex keeps failing to start; Kratos tries again in {} s",
        wait.as_secs().max(1)
    ))
}

pub(super) fn archived_error() -> ProviderError {
    ProviderError::Conflict("The thread is archived".into())
}

fn refuse_archived(deferred: Vec<DeferrableCommand>) {
    for command in deferred {
        command.fail(archived_error());
    }
}

impl Actor {
    pub(super) fn connection(
        &mut self,
        key: &ServerKey,
    ) -> Result<Option<(Codex, OutstandingRequest)>, ProviderError> {
        let slot = self.servers.slot(key);
        match &mut slot.server {
            ServerState::Up(running) => {
                running.last_used = Instant::now();
                return Ok(Some(running.codex_for_request()));
            }
            ServerState::StartingThenArchived { .. } | ServerState::ClosingArchived { .. } => {
                return Err(archived_error());
            }
            ServerState::Starting { .. } | ServerState::Closing { .. } => return Ok(None),
            ServerState::Down | ServerState::WaitingForRoom { .. } => {}
        }
        if let Err(wait) = slot.restarts.may_start() {
            return Err(backoff_error(wait));
        }
        if self.servers.live() >= MAX_SERVERS {
            self.wait_for_room(key);
        } else {
            self.start_server(key);
        }
        Ok(None)
    }

    fn start_server(&mut self, key: &ServerKey) {
        self.servers.begin_start(key);
        let launch = launch(&self.settings);
        let spare = match key {
            ServerKey::Thread(_) => self.spare.take(),
            ServerKey::Account => None,
        };
        self.spawn(key, async move {
            let result = match spare {
                Some(spare) => spare.started_or(launch).await,
                None => spare::start(launch).await,
            };
            ServerDone::Connected { result }.into()
        });
    }

    pub(super) async fn get_ready(&mut self, chat: Option<ThreadId>) {
        if let Some(id) = &chat
            && let Some(running) = self.servers.running_mut(&ServerKey::Thread(id.clone()))
        {
            running.last_used = Instant::now();
        }
        let has_room = self.servers.live() < MAX_SERVERS;
        match (chat, &mut self.spare) {
            (None, Some(spare)) => spare.keep(),
            (None, None) if has_room => {
                self.spare = Some(SpareServer::start(launch(&self.settings)));
            }
            (Some(thread_id), _) if has_room => {
                self.reconcile.push(thread_id);
                self.reconcile_waiting().await;
            }
            (None, None) | (Some(_), _) => {}
        }
    }

    fn wait_for_room(&mut self, key: &ServerKey) {
        self.servers.wait(key);
        self.servers.recheck_busy();
        if self.retire_one_idle() {
            return;
        }
        if let ServerKey::Thread(thread_id) = key {
            self.hub.publish(
                thread_id,
                kratos_protocol::LiveUpdate::Waiting {
                    reason: format!(
                        "Codex is running {MAX_SERVERS} threads, the most Kratos runs at once. \
                         This thread's message waits and starts when one of them finishes"
                    ),
                },
            );
        }
    }

    pub(super) fn admit_waiting(&mut self) {
        while self.servers.live() < MAX_SERVERS {
            let Some(key) = self.servers.next_waiting() else {
                return;
            };
            self.start_server(&key);
        }
        self.make_room_if_waited_for();
    }

    pub(super) fn make_room_if_waited_for(&mut self) {
        if self.servers.anyone_waits() {
            self.servers.recheck_busy();
            self.retire_one_idle();
        }
    }

    fn retire_one_idle(&mut self) -> bool {
        let candidate = self
            .servers
            .up_by_age()
            .into_iter()
            .find(|key| self.has_no_engine_work(key));
        let Some(key) = candidate else {
            return false;
        };
        self.retire_if_quiet(&key);
        true
    }

    pub(super) fn runs_background_work(&mut self, thread_id: &ThreadId, reply: Reply<bool>) {
        let key = ServerKey::Thread(thread_id.clone());
        let native_id = self
            .threads
            .get(thread_id)
            .and_then(|thread| thread.native_id().map(str::to_owned));
        let (Some((codex, pending_request)), Some(native_id)) =
            (self.servers.codex_for_request(&key), native_id)
        else {
            let _ = reply.send(Ok(false));
            return;
        };
        tokio::spawn(async move {
            let _guard = pending_request;
            let params = types::ThreadBackgroundTerminalsListParams {
                thread_id: native_id,
                cursor: None,
                limit: None,
            };
            let listed = codex
                .request::<methods::ThreadBackgroundTerminalsList>(&params)
                .await
                .map(|listed| !listed.data.is_empty())
                .map_err(|error| {
                    ProviderError::Unavailable(format!(
                        "Codex did not say whether the thread still runs a background command: \
                         {error}"
                    ))
                });
            let _ = reply.send(listed);
        });
    }

    pub(super) fn close_archived(&mut self, thread_id: &ThreadId, reply: Reply<()>) {
        let key = ServerKey::Thread(thread_id.clone());
        let Some(slot) = self.servers.get_mut(&key) else {
            let _ = reply.send(Ok(()));
            return;
        };
        let (refused, closing) = match std::mem::replace(&mut slot.server, ServerState::Down) {
            ServerState::Starting { deferred } => {
                refuse_archived(deferred);
                slot.server = ServerState::StartingThenArchived {
                    waiters: vec![reply],
                };
                return;
            }
            ServerState::StartingThenArchived { mut waiters } => {
                waiters.push(reply);
                slot.server = ServerState::StartingThenArchived { waiters };
                return;
            }
            ServerState::ClosingArchived { codex, mut waiters } => {
                waiters.push(reply);
                slot.server = ServerState::ClosingArchived { codex, waiters };
                return;
            }
            ServerState::Up(RunningServer { codex, .. }) => (Vec::new(), Some(codex)),
            ServerState::Closing {
                codex, deferred, ..
            } => (deferred, Some(codex)),
            ServerState::WaitingForRoom { deferred, .. } => (deferred, None),
            ServerState::Down => (Vec::new(), None),
        };
        refuse_archived(refused);
        if let Some(codex) = closing {
            slot.server = ServerState::ClosingArchived {
                codex: codex.clone(),
                waiters: vec![reply],
            };
            tokio::spawn(async move { codex.close().await });
        } else {
            self.servers.forget_if_unused(&key);
            let _ = reply.send(Ok(()));
        }
    }

    pub(super) fn retire_idle(&mut self, now: Instant) {
        if let Some(spare) = self.spare.take_if(|spare| spare.is_unused(now)) {
            tokio::spawn(spare.close());
        }
        self.make_room_if_waited_for();
        self.servers.recheck_busy_unused(now);
        for key in self.servers.up_by_age() {
            let unused_for = self
                .servers
                .running(&key)
                .map_or(Duration::ZERO, |running| {
                    now.duration_since(running.last_used)
                });
            if unused_for >= key.idle_close() && self.has_no_engine_work(&key) {
                self.retire_if_quiet(&key);
            }
        }
    }

    fn has_no_engine_work(&self, key: &ServerKey) -> bool {
        let quiet_slot = self
            .servers
            .running(key)
            .is_some_and(|running| !running.has_outstanding_requests());
        let ServerKey::Thread(thread_id) = key else {
            return quiet_slot;
        };
        let thread_idle = self.threads.get(thread_id).is_none_or(|thread| {
            let link_idle = match &thread.link {
                ThreadLink::Detached => true,
                ThreadLink::Attaching { .. } => false,
                ThreadLink::Attached(attached) => {
                    !attached.is_busy() && !attached.helpers.any_working()
                }
            };
            link_idle && thread.waiting_requests().all(WaitingRequests::is_empty)
        });
        quiet_slot && thread_idle
    }

    fn retire_if_quiet(&mut self, key: &ServerKey) {
        let native_id = match key {
            ServerKey::Thread(thread_id) => self
                .threads
                .get(thread_id)
                .and_then(|thread| thread.native_id().map(str::to_owned)),
            ServerKey::Account => None,
        };
        let Some(running) = self.servers.running_mut(key) else {
            return;
        };
        running.terminal_check = TerminalCheck::Asking;
        let last_used = running.last_used;
        let codex = running.codex.clone();
        self.spawn(key, async move {
            let quiet = match native_id {
                None => Ok(true),
                Some(thread_id) => {
                    let params = types::ThreadBackgroundTerminalsListParams {
                        thread_id,
                        cursor: None,
                        limit: None,
                    };
                    codex
                        .request::<methods::ThreadBackgroundTerminalsList>(&params)
                        .await
                        .map(|listed| listed.data.is_empty() && listed.next_cursor.is_none())
                        .map_err(|error| error.to_string())
                }
            };
            ServerDone::Quiet { last_used, quiet }.into()
        });
    }

    pub(super) async fn on_quiet(
        &mut self,
        key: ServerKey,
        last_used: Instant,
        quiet: Result<bool, String>,
    ) {
        let Some(running) = self.servers.running_mut(&key) else {
            return;
        };
        if running.last_used != last_used {
            running.terminal_check = TerminalCheck::NotAsked;
            self.make_room_if_waited_for();
            return;
        }
        let quiet = quiet.unwrap_or_else(|error| {
            eprintln!("Codex did not list the background terminals of {key:?}: {error}");
            false
        });
        let quiet = match &key {
            ServerKey::Thread(id) => {
                quiet && crate::providers::can_idle_close(&self.store, id).await
            }
            ServerKey::Account => quiet,
        };
        self.finish_idle_check(key, quiet);
    }

    fn finish_idle_check(&mut self, key: ServerKey, quiet: bool) {
        if quiet && self.has_no_engine_work(&key) {
            if let Some(codex) = self.servers.begin_close(&key, CloseReason::Idle) {
                tokio::spawn(async move { codex.close().await });
            }
            return;
        }
        if let Some(running) = self.servers.running_mut(&key) {
            running.terminal_check = if quiet {
                TerminalCheck::NotAsked
            } else {
                TerminalCheck::KeepAlive
            };
            running.last_used = Instant::now();
        }
        if self.servers.anyone_waits() {
            self.retire_one_idle();
        }
    }
}
