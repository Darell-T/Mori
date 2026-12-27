use std::collections::HashMap;
use std::ffi::OsString;
use std::time::{Duration, Instant};

use kratos_codex_client::{
    Codex, ConnectError, Exit, Incoming, Launch, RequestError, connect, methods, types,
};
use kratos_protocol::{ContextLimit, MessageStatus, Provider, RequiredText, ThreadId, TurnId};
use serde_json::json;
use tokio::sync::mpsc;

use super::actor::{Actor, DeferrableCommand, Done, Frame, Opened, Reply, ServerDone};
use super::approvals::WaitingRequests;
use super::compact::ContextWatch;
use super::profiles::{CrewSandboxAccess, NpmCache, Profile, launch_arguments};
use super::recovery::{self, EndReason, Unfinished};
use super::servers::{CloseReason, RunningServer, ServerKey, ServerState, Slot};
use super::threads::{AttachedThread, ThreadLink, ThreadState};
use super::{CodexSettings, ProviderError, policy, wire};
use crate::crews::{ThreadKind, builder_build_dir, thread_kind};
use crate::mcp::{self, McpServer};
use crate::providers::commands::forward_frames;
use crate::providers::load_stored_thread;
use crate::providers::paths::temp_folder;
use crate::providers::queue::{self, QueueHost};
use crate::providers::restarts::Backoff;

const FIRST_RETRY_WAIT: Duration = Duration::from_secs(1);
const LONGEST_RETRY_WAIT: Duration = Duration::from_secs(60);
const SETTLED_AFTER: Duration = Duration::from_secs(60);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

type PendingStarts = HashMap<(ServerKey, u64), Vec<Reply<()>>>;

#[derive(Debug, thiserror::Error)]
pub(super) enum StartError {
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[cfg(windows)]
    #[error("Codex did not complete the handshake: {0}")]
    Sandbox(#[source] super::sandbox::SandboxError),
}

#[derive(Default)]
pub(super) struct Restarts(Backoff);

impl Restarts {
    pub(super) fn in_backoff(&self) -> bool {
        self.may_start().is_err()
    }

    pub(super) fn may_start(&self) -> Result<(), Duration> {
        self.0.may_start()
    }

    pub(super) fn reset(&mut self) {
        self.0.reset();
    }

    fn failed(&mut self) {
        self.0.record_failure(FIRST_RETRY_WAIT, LONGEST_RETRY_WAIT);
    }

    fn exited(&mut self, started_at: Instant) {
        if started_at.elapsed() >= SETTLED_AFTER {
            self.reset();
        } else {
            self.failed();
        }
    }
}

const MCP_TOOL_TIMEOUT_SECONDS: u64 = mcp::MAX_WAIT_SECONDS + 100;

fn thread_config(
    context_limit: Option<ContextLimit>,
    mcp: Option<&McpServer>,
    thread_id: &ThreadId,
    npm_cache: NpmCache,
    kind: &ThreadKind,
    codex_home: Option<&std::path::Path>,
    kratos_home: &std::path::Path,
) -> serde_json::Map<String, serde_json::Value> {
    let mut config = serde_json::Map::new();
    if let Some(tokens) = context_limit {
        config.insert(
            "model_auto_compact_token_limit".to_owned(),
            json!(tokens.get()),
        );
    }
    let mut servers = serde_json::Map::new();
    if kind.is_crew() {
        for name in disabled_user_mcp_servers(codex_home) {
            servers.insert(name, json!({ "enabled": false }));
        }
    }
    if let Some(mcp) = mcp {
        let mut kratos = mcp.codex_config(thread_id);
        kratos["default_tools_approval_mode"] = json!("approve");
        kratos["tool_timeout_sec"] = json!(MCP_TOOL_TIMEOUT_SECONDS);
        servers.insert("kratos".to_owned(), kratos);
    }
    if !servers.is_empty() {
        config.insert("mcp_servers".to_owned(), serde_json::Value::Object(servers));
    }
    let mut env_set = serde_json::Map::new();
    if let Some(path) = npm_cache.path() {
        env_set.insert("npm_config_cache".to_owned(), json!(path.to_string_lossy()));
    }
    if let ThreadKind::Crew(member) = kind
        && member.role == kratos_protocol::crews::CrewRole::Builder
    {
        let target = builder_build_dir(kratos_home, &member.run_id, &member.slot_id);
        env_set.insert(
            "CARGO_TARGET_DIR".to_owned(),
            json!(target.to_string_lossy()),
        );
    }
    config.insert(
        "shell_environment_policy".to_owned(),
        json!({ "set": env_set }),
    );
    config
}

fn disabled_user_mcp_servers(codex_home: Option<&std::path::Path>) -> Vec<String> {
    let Some(home) = codex_home else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(home.join("config.toml")) else {
        return Vec::new();
    };
    codex_config_mcp_servers(&text)
}

fn added_instructions(
    kind: &ThreadKind,
    codex_home: Option<&std::path::Path>,
    folder: &std::path::Path,
) -> Option<String> {
    let project = folder.join(".codex");
    let has_own = codex_home
        .into_iter()
        .chain([project.as_path()])
        .any(|home| {
            std::fs::read_to_string(home.join("config.toml"))
                .is_ok_and(|text| text.contains("developer_instructions"))
        });
    (!kind.is_crew() && !has_own)
        .then(|| crate::providers::plans::INTRODUCE_PLANS_TO_CODEX.to_owned())
}

fn codex_config_mcp_servers(text: &str) -> Vec<String> {
    let Ok(value) = toml::from_str::<toml::Value>(text) else {
        return Vec::new();
    };
    let Some(servers) = value.get("mcp_servers").and_then(toml::Value::as_table) else {
        return Vec::new();
    };
    servers
        .keys()
        .filter(|name| name.as_str() != "kratos")
        .cloned()
        .collect()
}

pub(super) fn launch(settings: &CodexSettings, crew_access: Option<&CrewSandboxAccess>) -> Launch {
    let mut args: Vec<OsString> = vec!["app-server".into()];
    args.extend(settings.extra_args.iter().cloned());
    #[cfg(windows)]
    args.extend(super::sandbox::launch_arguments());
    args.extend(launch_arguments(
        &settings.protected,
        &temp_folder(),
        crew_access,
    ));
    Launch {
        child: kratos_process::ChildLaunch {
            program: settings.program.clone(),
            args,
            cwd: settings.server_folder.clone(),
            env_remove: std::env::vars_os()
                .map(|(name, _)| name)
                .filter(|name| is_kratos_variable(name))
                .collect(),
            env_set: settings.env_set.clone(),
        },
        client_info: types::ClientInfo {
            name: "kratos".to_owned(),
            title: Some("Kratos".to_owned()),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        },
        request_timeout: settings.request_timeout,
        close_timeout: CLOSE_TIMEOUT,
        max_line_bytes: kratos_codex_client::MAX_LINE_BYTES,
    }
}

fn is_kratos_variable(name: &std::ffi::OsStr) -> bool {
    name.to_string_lossy()
        .to_ascii_uppercase()
        .starts_with("KRATOS_")
}

impl Actor {
    pub(super) async fn on_connected(
        &mut self,
        key: ServerKey,
        result: Result<(Codex, mpsc::Receiver<Incoming>), StartError>,
    ) {
        if let Some(waiters) = self.servers.take_starting_then_archived(&key) {
            self.finish_starting_then_archived(&key, waiters, result);
            return;
        }
        let generation = self.servers.generation(&key);
        let slot = self.servers.slot(&key);
        let deferred = match std::mem::replace(&mut slot.server, ServerState::Down) {
            ServerState::Starting { deferred } => deferred,
            ServerState::Down
            | ServerState::WaitingForRoom { .. }
            | ServerState::StartingThenArchived { .. }
            | ServerState::Up(_)
            | ServerState::Closing { .. }
            | ServerState::ClosingArchived { .. } => Vec::new(),
        };
        match result {
            Ok((codex, incoming)) => {
                slot.server = ServerState::Up(RunningServer::new(codex.clone()));
                tokio::spawn(forward_frames(incoming, self.frame_sender.clone(), {
                    let key = key.clone();
                    move |incoming| Frame {
                        key: key.clone(),
                        generation,
                        incoming,
                    }
                }));
                self.read_account(&key);
                for command in deferred {
                    self.on_deferrable(command).await;
                }
                self.reconcile_waiting().await;
                if let ServerKey::Thread(thread_id) = &key {
                    self.dispatch(thread_id).await;
                }
            }
            Err(error) => {
                slot.restarts.failed();
                let message = error.to_string();
                for command in deferred {
                    command.fail(ProviderError::Unavailable(message.clone()));
                }
                if let ServerKey::Thread(thread_id) = &key {
                    self.pause_unavailable_if_waiting(thread_id, message).await;
                }
                self.admit_waiting();
            }
        }
    }

    fn finish_starting_then_archived(
        &mut self,
        key: &ServerKey,
        waiters: Vec<Reply<()>>,
        result: Result<(Codex, mpsc::Receiver<Incoming>), StartError>,
    ) {
        self.servers.advance_generation(key);
        self.servers.forget_if_unused(key);
        self.admit_waiting();
        tokio::spawn(async move {
            if let Ok((codex, _)) = result {
                codex.close().await;
            }
            for reply in waiters {
                let _ = reply.send(Ok(()));
            }
        });
    }

    pub(super) async fn attached(
        &mut self,
        thread_id: &ThreadId,
        limit: Option<kratos_protocol::AccessLimit>,
    ) -> Result<Option<String>, ProviderError> {
        self.load(thread_id).await?;
        let key = ServerKey::Thread(thread_id.clone());
        let thread = self.threads.get(thread_id).expect("loaded above");
        let effective = thread.settings.limited_by(limit);
        let profile = Profile::for_settings(&effective);
        let (codex, reload, access) =
            match self.begin_attach(&key, thread_id, &effective, profile)? {
                AttachTarget::Ready(native_id) => return Ok(Some(native_id)),
                AttachTarget::Wait => return Ok(None),
                AttachTarget::Open {
                    codex,
                    reload,
                    access,
                } => (codex, reload, access),
            };
        let native_id = self
            .store
            .call({
                let thread_id = thread_id.clone();
                move |store| store.provider_thread(&thread_id)
            })
            .await?
            .native_id;
        let thread = self.threads.get_mut(thread_id).expect("loaded above");
        thread.link = ThreadLink::attaching();
        let context_limit = effective.context_limit_tokens;
        let codex_home = self.settings.codex_home_dir();
        let config = thread_config(
            context_limit,
            self.settings.mcp.as_ref(),
            thread_id,
            NpmCache::for_profile(profile),
            &thread.kind,
            codex_home.as_deref(),
            self.settings.protected.kratos_home(),
        );
        let folder = thread.folder.clone();
        let instructions = added_instructions(
            &thread.kind,
            codex_home.as_deref(),
            std::path::Path::new(&folder),
        );
        let model = effective
            .model
            .as_ref()
            .map(|model| model.as_str().to_owned());
        let thread_id = thread_id.clone();
        self.spawn(&key, async move {
            let result = async {
                if let Some(native_id) = reload {
                    let params = types::ThreadUnsubscribeParams {
                        thread_id: native_id,
                    };
                    codex.request::<methods::ThreadUnsubscribe>(&params).await?;
                }
                open_thread(
                    &codex,
                    native_id,
                    folder,
                    model,
                    profile.id().to_owned(),
                    config,
                    instructions,
                )
                .await
            }
            .await;
            Done::Attached {
                thread_id,
                context_limit,
                access,
                profile,
                result,
            }
        });
        Ok(None)
    }

    fn begin_attach(
        &mut self,
        key: &ServerKey,
        thread_id: &ThreadId,
        effective: &kratos_protocol::ThreadSettings,
        profile: Profile,
    ) -> Result<AttachTarget, ProviderError> {
        if self.servers.get(key).is_some_and(|slot| {
            matches!(
                slot.server,
                ServerState::Closing { .. }
                    | ServerState::ClosingArchived { .. }
                    | ServerState::StartingThenArchived { .. }
            )
        }) {
            return Ok(AttachTarget::Wait);
        }
        let thread = self.threads.get(thread_id).expect("loaded above");
        let (reload, access) = match attach_action(thread, effective, profile) {
            AttachAction::Ready(native_id) => return Ok(AttachTarget::Ready(native_id)),
            AttachAction::Wait => return Ok(AttachTarget::Wait),
            AttachAction::Open { reload, access } => (reload, access),
        };
        let Some((codex, _)) = self.connection(key)? else {
            return Ok(AttachTarget::Wait);
        };
        Ok(AttachTarget::Open {
            codex,
            reload,
            access,
        })
    }

    pub(super) async fn on_attached(
        &mut self,
        thread_id: ThreadId,
        context_limit: Option<ContextLimit>,
        access: kratos_protocol::AccessLimit,
        profile: Profile,
        result: Result<Opened, RequestError>,
    ) {
        let lookup = thread_id.clone();
        let last_tokens = self
            .store
            .call(move |store| store.last_context_tokens(&lookup))
            .await
            .unwrap_or_default();
        let Some(thread) = self.threads.get_mut(&thread_id) else {
            return;
        };
        let discards = thread.link.take_discards();
        let opened = match result {
            Ok(opened) => opened,
            Err(error) => {
                self.on_attach_failed(&thread_id, discards, error).await;
                return;
            }
        };
        thread.link = ThreadLink::Attached(Box::new(AttachedThread::new(
            opened.native_id.clone(),
            opened.model.clone(),
            context_limit,
            access,
            profile,
            ContextWatch::last_known(last_tokens),
        )));
        let recorded = if opened.is_new {
            let plan = self.plan.clone();
            let native_id = opened.native_id.clone();
            self.write(&thread_id, move |write| {
                write.begin_provider_session(Provider::Codex, &native_id, plan)
            })
            .await
        } else {
            self.reconcile_history(&thread_id, &opened.turns).await
        };
        for (message_id, reply) in discards {
            self.discard(thread_id.clone(), message_id, reply).await;
        }
        if recorded.is_ok() {
            self.dispatch(&thread_id).await;
        }
    }

    async fn on_attach_failed(
        &mut self,
        thread_id: &ThreadId,
        discards: Vec<(kratos_protocol::MessageId, Reply<kratos_protocol::Message>)>,
        error: RequestError,
    ) {
        let message = format!("Codex could not load the thread: {error}");
        if let Some(thread) = self.threads.get_mut(thread_id) {
            thread.link = ThreadLink::Detached;
        }
        if error.is_missing_rollout() {
            for (message_id, reply) in discards {
                self.settle_discard(thread_id, message_id, None, reply)
                    .await;
            }
        } else {
            fail_discards(discards, &message);
        }
        self.pause_unavailable_if_waiting(thread_id, message).await;
    }

    pub(super) fn fork_for_access(
        &mut self,
        thread_id: &ThreadId,
        limit: Option<kratos_protocol::AccessLimit>,
    ) -> bool {
        let key = ServerKey::Thread(thread_id.clone());
        let (Some(codex), Some(thread)) =
            (self.servers.codex(&key), self.threads.get_mut(thread_id))
        else {
            return false;
        };
        let settings = thread.settings.limited_by(limit);
        let Some(attached) = thread.attached() else {
            return false;
        };
        if !needs_access_fork(thread, &settings, attached.access) {
            return false;
        }
        let context_limit = settings.context_limit_tokens;
        let access = settings.access();
        let profile = Profile::for_settings(&settings);
        let mut params: types::ThreadForkParams = wire::required(json!({
            "threadId": attached.native_id, "ephemeral": false, "excludeTurns": true,
            "deferGoalContinuation": true,
        }));
        params.cwd = Some(thread.folder.clone());
        params.runtime_workspace_roots = Some(vec![types::AbsolutePathBuf(thread.folder.clone())]);
        params.approval_policy = Some(policy::APPROVAL_POLICY);
        params.approvals_reviewer = Some(policy::APPROVALS_REVIEWER);
        params.permissions = Some(profile.id().to_owned());
        params.model = settings.model.map(RequiredText::into_string);
        let codex_home = self.settings.codex_home_dir();
        params.config = Some(thread_config(
            context_limit,
            self.settings.mcp.as_ref(),
            thread_id,
            NpmCache::for_profile(profile),
            &thread.kind,
            codex_home.as_deref(),
            self.settings.protected.kratos_home(),
        ));
        let native_id = attached.native_id.clone();
        thread.link = ThreadLink::attaching();
        let thread_id = thread_id.clone();
        self.spawn(&key, async move {
            let result = codex
                .request::<methods::ThreadFork>(&params)
                .await
                .map(|forked| Opened {
                    native_id: forked.thread.id,
                    model: forked.model,
                    turns: forked.thread.turns,
                    is_new: true,
                });
            if result.is_ok()
                && let Err(error) = codex
                    .request::<methods::ThreadUnsubscribe>(&types::ThreadUnsubscribeParams {
                        thread_id: native_id,
                    })
                    .await
            {
                eprintln!("could not unsubscribe the previous Codex session: {error}");
            }
            Done::Attached {
                thread_id,
                context_limit,
                access,
                profile,
                result,
            }
        });
        true
    }

    pub(super) async fn reconcile_waiting(&mut self) {
        for thread_id in std::mem::take(&mut self.reconcile) {
            let key = ServerKey::Thread(thread_id.clone());
            let waits_for_codex = matches!(self.attached(&thread_id, None).await, Ok(None))
                && (self
                    .servers
                    .get(&key)
                    .is_some_and(|slot| matches!(slot.server, ServerState::Starting { .. }))
                    || self.servers.waits(&key));
            if waits_for_codex {
                self.reconcile.push(thread_id);
            }
        }
    }

    async fn reconcile_history(
        &mut self,
        thread_id: &ThreadId,
        turns: &[types::Turn],
    ) -> Result<(), ProviderError> {
        let found: Vec<(kratos_protocol::MessageId, TurnId)> = self
            .store
            .call({
                let thread_id = thread_id.clone();
                move |store| store.pending_messages(&thread_id)
            })
            .await?
            .into_iter()
            .filter(|message| matches!(message.status, MessageStatus::Unknown { .. }))
            .filter_map(|message| {
                wire::turn_with_message(turns, message.id.as_str())
                    .map(|turn| (message.id, TurnId::new(turn.id.clone())))
            })
            .collect();
        if found.is_empty() {
            return Ok(());
        }
        self.write(thread_id, move |write| {
            queue::settle_from_history(write, found)
        })
        .await
    }

    pub(super) async fn detach(&mut self, thread_id: &ThreadId, error: &str) {
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        let (sending, running_turn, mut requests) =
            match std::mem::replace(&mut thread.link, ThreadLink::Detached) {
                ThreadLink::Detached => (Vec::new(), None, WaitingRequests::default()),
                ThreadLink::Attaching { discards } => {
                    fail_discards(
                        discards,
                        &format!("Codex could not load the thread: {error}"),
                    );
                    (Vec::new(), None, WaitingRequests::default())
                }
                ThreadLink::Attached(attached) => attached.into_unsettled(),
            };
        requests.append(std::mem::take(&mut thread.requests_outside_turn));
        let unfinished = Unfinished {
            running_turn,
            sending,
            requests: requests.ids(),
        };
        let reason = EndReason::Exited(error.to_owned());
        let _ = self
            .write(thread_id, move |write| {
                write.stop_working_helpers()?;
                recovery::settle(write, unfinished, reason)
            })
            .await;
    }

    pub(super) async fn on_exit(&mut self, key: ServerKey, exit: Exit) {
        self.servers.advance_generation(&key);
        let place = self.servers.next_waiting_place();
        let slot = self.servers.slot(&key);
        let ended = std::mem::replace(&mut slot.server, ServerState::Down);
        let (deferred, archive_waiters) = waiting_after_exit(ended, &mut slot.restarts);
        if !deferred.is_empty() {
            slot.server = ServerState::WaitingForRoom { place, deferred };
        }
        if let ServerKey::Thread(thread_id) = &key {
            self.detach(thread_id, &exit.to_string()).await;
            if archive_waiters.is_empty() {
                self.dispatch(thread_id).await;
            }
        }
        self.servers.forget_if_unused(&key);
        self.admit_waiting();
        for reply in archive_waiters {
            let _ = reply.send(Ok(()));
        }
    }

    pub(super) async fn stop_server(&mut self, key: &ServerKey, reason: &str) {
        if let Some(codex) = self.servers.begin_close(key, CloseReason::WriteFailed) {
            eprintln!("closing Codex for {key:?}: {reason}");
            tokio::spawn(async move { codex.close().await });
        }
    }

    pub(super) async fn close_all(&mut self) {
        let (closes, pending_starts) = self.take_servers_for_shutdown();
        if let Some(spare) = self.spare.take() {
            spare.close().await;
        }
        futures_util::future::join_all(closes.into_iter().map(|codex| async move {
            codex.close().await;
        }))
        .await;
        self.drain_pending_starts(pending_starts).await;
    }

    fn take_servers_for_shutdown(&mut self) -> (Vec<Codex>, PendingStarts) {
        let mut closes = Vec::new();
        let mut pending_starts = HashMap::new();
        for key in self.servers.keys() {
            let Some(slot) = self.servers.get_mut(&key) else {
                continue;
            };
            let deferred = collect_shutdown(key, slot, &mut closes, &mut pending_starts);
            for command in deferred {
                command.fail(ProviderError::Stopped);
            }
        }
        (closes, pending_starts)
    }

    async fn drain_pending_starts(&mut self, mut pending_starts: PendingStarts) {
        while !pending_starts.is_empty() {
            let Some(completion) = self.completions.recv().await else {
                break;
            };
            match completion.done {
                Done::Server(ServerDone::Connected { result }) => {
                    if let Some(waiters) =
                        pending_starts.remove(&(completion.key, completion.generation))
                    {
                        if let Ok((codex, _)) = result {
                            codex.close().await;
                        }
                        for reply in waiters {
                            let _ = reply.send(Ok(()));
                        }
                    } else {
                        Done::Server(ServerDone::Connected { result })
                            .discard_stale()
                            .await;
                    }
                }
                other => other.discard_stale().await,
            }
        }
    }

    pub(super) async fn load(&mut self, thread_id: &ThreadId) -> Result<(), ProviderError> {
        if self.threads.contains_key(thread_id) {
            return Ok(());
        }
        let stored = load_stored_thread(&self.store, thread_id, Provider::Codex, "Codex").await?;
        let kind = thread_kind(&self.store, thread_id).await?;
        self.threads.insert(
            thread_id.clone(),
            ThreadState::new(stored.folder, stored.settings, kind),
        );
        Ok(())
    }
}

pub(super) async fn connect_ready(
    launch: Launch,
    capabilities: types::InitializeCapabilities,
) -> Result<(Codex, mpsc::Receiver<Incoming>), StartError> {
    #[cfg(windows)]
    let cwd = launch.child.cwd.clone();
    let (codex, incoming) = connect(launch, capabilities).await?;
    #[cfg(windows)]
    {
        let mut incoming = incoming;
        if let Err(error) = super::sandbox::prepare(&codex, &mut incoming, cwd).await {
            codex.close().await;
            return Err(StartError::Sandbox(error));
        }
        Ok((codex, incoming))
    }
    #[cfg(not(windows))]
    Ok((codex, incoming))
}

enum AttachTarget {
    Ready(String),
    Wait,
    Open {
        codex: Codex,
        reload: Option<String>,
        access: kratos_protocol::AccessLimit,
    },
}

fn waiting_after_exit(
    ended: ServerState,
    restarts: &mut Restarts,
) -> (Vec<DeferrableCommand>, Vec<Reply<()>>) {
    match ended {
        ServerState::Closing {
            reason: CloseReason::Idle | CloseReason::StopTimeout,
            deferred,
            ..
        } => {
            restarts.reset();
            (deferred, Vec::new())
        }
        ServerState::ClosingArchived { waiters, .. } => {
            restarts.reset();
            (Vec::new(), waiters)
        }
        ServerState::Closing {
            reason: CloseReason::WriteFailed,
            started_at,
            deferred,
            ..
        } => {
            restarts.exited(started_at);
            (deferred, Vec::new())
        }
        ServerState::Up(running) => {
            restarts.exited(running.started_at);
            (Vec::new(), Vec::new())
        }
        ServerState::Starting { deferred } | ServerState::WaitingForRoom { deferred, .. } => {
            restarts.failed();
            (deferred, Vec::new())
        }
        ServerState::Down | ServerState::StartingThenArchived { .. } => {
            restarts.failed();
            (Vec::new(), Vec::new())
        }
    }
}

fn collect_shutdown(
    key: ServerKey,
    slot: &mut Slot,
    closes: &mut Vec<Codex>,
    pending_starts: &mut PendingStarts,
) -> Vec<DeferrableCommand> {
    let generation = slot.generation;
    match std::mem::replace(&mut slot.server, ServerState::Down) {
        ServerState::Up(RunningServer { codex, .. }) => {
            closes.push(codex);
            Vec::new()
        }
        ServerState::ClosingArchived { codex, waiters } => {
            closes.push(codex);
            for reply in waiters {
                let _ = reply.send(Ok(()));
            }
            Vec::new()
        }
        ServerState::Closing {
            codex, deferred, ..
        } => {
            closes.push(codex);
            deferred
        }
        ServerState::Starting { deferred } => {
            pending_starts.insert((key, generation), Vec::new());
            deferred
        }
        ServerState::StartingThenArchived { waiters } => {
            pending_starts.insert((key, generation), waiters);
            Vec::new()
        }
        ServerState::WaitingForRoom { deferred, .. } => deferred,
        ServerState::Down => Vec::new(),
    }
}

enum AttachAction {
    Ready(String),
    Wait,
    Open {
        reload: Option<String>,
        access: kratos_protocol::AccessLimit,
    },
}

fn needs_access_fork(
    thread: &ThreadState,
    effective: &kratos_protocol::ThreadSettings,
    session_access: kratos_protocol::AccessLimit,
) -> bool {
    thread.turn_settings.is_some() && !effective.access().covers(session_access)
}

fn attach_action(
    thread: &ThreadState,
    effective: &kratos_protocol::ThreadSettings,
    profile: Profile,
) -> AttachAction {
    match &thread.link {
        ThreadLink::Attached(attached) => {
            let matches = attached.context_limit == effective.context_limit_tokens
                && attached.opened_with.can_switch_to(profile);
            if attached.is_busy()
                || needs_access_fork(thread, effective, attached.access)
                || matches
            {
                AttachAction::Ready(attached.native_id.clone())
            } else {
                AttachAction::Open {
                    reload: Some(attached.native_id.clone()),
                    access: attached.access,
                }
            }
        }
        ThreadLink::Attaching { .. } => AttachAction::Wait,
        ThreadLink::Detached => AttachAction::Open {
            reload: None,
            access: thread.turn_settings().access(),
        },
    }
}

fn fail_discards(
    discards: Vec<(kratos_protocol::MessageId, Reply<kratos_protocol::Message>)>,
    error: &str,
) {
    for (_, reply) in discards {
        let _ = reply.send(Err(ProviderError::Unavailable(error.to_owned())));
    }
}

async fn open_thread(
    codex: &Codex,
    native_id: Option<String>,
    folder: String,
    model: Option<String>,
    profile: String,
    config: serde_json::Map<String, serde_json::Value>,
    instructions: Option<String>,
) -> Result<Opened, RequestError> {
    let config = Some(config);
    match native_id {
        Some(native_id) => {
            let mut params: types::ThreadResumeParams =
                wire::required(json!({ "threadId": native_id }));
            params.cwd = Some(folder);
            params.model = model;
            params.approval_policy = Some(policy::APPROVAL_POLICY);
            params.approvals_reviewer = Some(policy::APPROVALS_REVIEWER);
            params.permissions = Some(profile);
            params.config = config;
            params.developer_instructions = instructions;
            let resumed = codex.request::<methods::ThreadResume>(&params).await?;
            Ok(Opened {
                native_id: resumed.thread.id,
                model: resumed.model,
                turns: resumed.thread.turns,
                is_new: false,
            })
        }
        None => {
            let params = types::ThreadStartParams {
                cwd: Some(folder),
                model,
                approval_policy: Some(policy::APPROVAL_POLICY),
                approvals_reviewer: Some(policy::APPROVALS_REVIEWER),
                permissions: Some(profile),
                config,
                developer_instructions: instructions,
                ephemeral: Some(false),
                ..types::ThreadStartParams::default()
            };
            let started = codex.request::<methods::ThreadStart>(&params).await?;
            Ok(Opened {
                native_id: started.thread.id,
                model: started.model,
                turns: started.thread.turns,
                is_new: true,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kratos_variables_are_found_in_any_case() {
        for name in ["KRATOS_HOME", "kratos_token", "Kratos_Port"] {
            assert!(is_kratos_variable(std::ffi::OsStr::new(name)), "{name}");
        }
        for name in ["PATH", "KRATOSX", "MY_KRATOS_HOME"] {
            assert!(!is_kratos_variable(std::ffi::OsStr::new(name)), "{name}");
        }
    }

    #[test]
    fn app_server_launch_does_not_override_npm_config_cache() {
        let settings = CodexSettings {
            program: "codex".into(),
            extra_args: Vec::new(),
            env_set: Vec::new(),
            codex_home: std::path::PathBuf::new(),
            server_folder: std::path::PathBuf::from("."),
            protected: crate::providers::ProtectedFolders::new(
                std::path::PathBuf::from(".kratos"),
                None,
                None,
            ),
            stop_timeout: Duration::from_secs(5),
            request_timeout: Duration::from_secs(5),
            platform: kratos_command_safety::DangerousCommandPlatform::Posix,
            mcp: None,
        };
        let launched = launch(&settings, None);
        assert!(
            launched
                .child
                .env_set
                .iter()
                .all(|(name, _)| !name.eq_ignore_ascii_case("npm_config_cache")),
            "launch must not set npm_config_cache: {:?}",
            launched.child.env_set
        );
    }

    #[test]
    fn codex_is_asked_to_introduce_plans_unless_the_user_has_their_own_instructions() {
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let added = || added_instructions(&ThreadKind::Normal, Some(home.path()), folder.path());
        let wording = added().expect("a new user has none");
        assert!(
            wording.contains("before the opening <proposed_plan> tag"),
            "{wording}"
        );

        let project = folder.path().join(".codex");
        std::fs::create_dir(&project).unwrap();
        for owner in [home.path(), project.as_path()] {
            let config = owner.join("config.toml");
            std::fs::write(&config, "developer_instructions = \"Be brief.\"").unwrap();
            assert_eq!(added(), None, "{config:?}");
            std::fs::remove_file(config).unwrap();
        }
    }

    #[test]
    fn an_exit_soon_after_its_start_counts_as_a_failed_start() {
        let mut restarts = Restarts::default();
        restarts.exited(Instant::now());
        assert!(restarts.in_backoff());
    }

    #[test]
    fn an_exit_long_after_its_start_clears_the_backoff() {
        let mut restarts = Restarts::default();
        restarts.failed();
        restarts.exited(Instant::now() - SETTLED_AFTER);
        assert!(!restarts.in_backoff());
    }

    #[test]
    fn codex_config_mcp_servers_extracts_user_server_names() {
        let headers = r#"
[mcp_servers.github] # work comment
command = "github-mcp"

[mcp_servers.github.env]
TOKEN = "abc"

[mcp_servers."my.server"]
command = "local"

[mcp_servers.kratos]
command = "kratos-engine"
"#;
        assert_eq!(
            codex_config_mcp_servers(headers),
            vec!["github".to_owned(), "my.server".to_owned()]
        );

        let inline_table = r#"
[mcp_servers]
slack = { command = "slack-mcp" }
kratos = { command = "kratos-engine" }
"#;
        assert_eq!(
            codex_config_mcp_servers(inline_table),
            vec!["slack".to_owned()]
        );

        let dotted = r#"
mcp_servers.linear.command = "linear-mcp"
mcp_servers."dot.name".command = "dot-mcp"
mcp_servers.kratos.command = "kratos-engine"
"#;
        assert_eq!(
            codex_config_mcp_servers(dotted),
            vec!["dot.name".to_owned(), "linear".to_owned()]
        );
    }

    #[test]
    fn only_builder_codex_threads_get_cargo_target_dir() {
        use kratos_protocol::crews::{CrewRole, CrewRunId, RosterSlotId};
        let home = std::path::Path::new(".kratos");
        let thread_id = ThreadId::new("t-1".to_owned());
        let member = |role| {
            ThreadKind::Crew(kratos_store::CrewMemberRecord {
                run_id: CrewRunId::new("run-1".to_owned()),
                slot_id: RosterSlotId::new("slot-1".to_owned()),
                role,
                thread_id: thread_id.clone(),
                created_at: kratos_protocol::Timestamp::try_from(
                    "2026-12-20T00:00:00.000Z".to_owned(),
                )
                .unwrap(),
            })
        };
        let builder_cfg = thread_config(
            None,
            None,
            &thread_id,
            NpmCache::Default,
            &member(CrewRole::Builder),
            None,
            home,
        );
        let expected = builder_build_dir(
            home,
            &CrewRunId::new("run-1".to_owned()),
            &RosterSlotId::new("slot-1".to_owned()),
        );
        assert_eq!(
            builder_cfg["shell_environment_policy"]["set"]["CARGO_TARGET_DIR"],
            json!(expected.to_string_lossy())
        );

        for kind in [
            ThreadKind::Normal,
            member(CrewRole::Orchestrator),
            member(CrewRole::Reviewer),
        ] {
            let cfg = thread_config(None, None, &thread_id, NpmCache::Default, &kind, None, home);
            assert!(
                cfg["shell_environment_policy"]["set"]
                    .get("CARGO_TARGET_DIR")
                    .is_none()
            );
        }
    }

    #[test]
    fn codex_home_dir_prefers_env_set_over_field_and_ignores_ambient_env() {
        let mut settings = CodexSettings {
            program: "codex".into(),
            extra_args: Vec::new(),
            env_set: Vec::new(),
            codex_home: std::path::PathBuf::new(),
            server_folder: std::path::PathBuf::from("."),
            protected: crate::providers::ProtectedFolders::new(
                std::path::PathBuf::from(".kratos"),
                None,
                Some(std::path::PathBuf::from("ambient-home")),
            ),
            stop_timeout: Duration::from_secs(5),
            request_timeout: Duration::from_secs(5),
            platform: kratos_command_safety::DangerousCommandPlatform::Posix,
            mcp: None,
        };
        assert_eq!(settings.codex_home_dir(), None);

        settings.codex_home = std::path::PathBuf::from("configured-codex-home");
        assert_eq!(
            settings.codex_home_dir(),
            Some(std::path::PathBuf::from("configured-codex-home"))
        );

        settings.env_set.push((
            std::ffi::OsString::from("CODEX_HOME"),
            std::ffi::OsString::from("override-codex-home"),
        ));
        assert_eq!(
            settings.codex_home_dir(),
            Some(std::path::PathBuf::from("override-codex-home"))
        );
    }
}
