use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kratos_claude_client::{
    Claude, Launch, McpConfig, SessionId, SessionStart, SettingSource, connect,
};
use kratos_protocol::{Provider, ThreadId};
use kratos_store::ProviderThread;
use tokio::sync::{mpsc, oneshot};

use super::actor::{Actor, Connected, Done, ProviderLifecycle, Reply, SessionEvent};
use super::threads::{
    NativeSession, OpenSession, OpeningSession, Session, SessionConfig, Start, TakenProcess,
    TakenSession, ThreadState, Waiter,
};
use super::{ClaudeSettings, ProviderError, hooks, permissions, wire};

use crate::providers::commands::forward_frames;
use crate::providers::instructions::PromptRole;
use crate::providers::load_stored_thread;
use crate::providers::queue::QueueHost;
use crate::providers::stops::answer_stops;

const DISALLOWED_TOOLS: [&str; 2] = ["Monitor", "ReportFindings"];

impl Actor {
    pub(super) async fn load(&mut self, thread_id: &ThreadId) -> Result<(), ProviderError> {
        if self.threads.contains_key(thread_id) {
            return Ok(());
        }
        let stored = load_stored_thread(&self.store, thread_id, Provider::Claude, "Claude").await?;
        let session_id = stored
            .native_id
            .as_deref()
            .map(str::parse::<SessionId>)
            .transpose()
            .map_err(|error| {
                ProviderError::Unavailable(format!("The thread's saved Claude session: {error}"))
            })?;
        let session = match session_id {
            Some(stored) => NativeSession::Recorded(stored),
            None => self.unrecorded_session(&stored).await?,
        };
        self.threads.insert(
            thread_id.clone(),
            ThreadState::new(stored.folder, stored.settings, session),
        );
        Ok(())
    }

    async fn unrecorded_session(
        &self,
        stored: &ProviderThread,
    ) -> Result<NativeSession, ProviderError> {
        let thread_id = stored.thread.id.clone();
        let id = wire::new_session(&thread_id, stored.ended_sessions);
        if stored.ended_sessions > 0 {
            return Ok(NativeSession::Unrecorded(id));
        }
        let parent = self
            .store
            .call(move |store| match store.side_chat_of(&thread_id)? {
                Some(parent) => store.provider_thread(&parent).map(Some),
                None => Ok(None),
            })
            .await?;
        let from = parent.and_then(|parent| saved_session(&self.settings.claude_home, &parent));
        Ok(match from {
            Some(from) => NativeSession::Forking { from, id },
            None => NativeSession::Unrecorded(id),
        })
    }

    pub(super) async fn open_session(
        &mut self,
        thread_id: &ThreadId,
        config: SessionConfig,
        waiters: Vec<Waiter>,
    ) -> Result<(), String> {
        let thread = self.threads.get_mut(thread_id).expect("dispatch loaded it");
        let launch = match thread
            .restarts
            .start_at(Instant::now(), self.settings.max_restarts)
        {
            Start::Now => launch(&self.settings, thread_id, thread, &config),
            Start::After(wait) => {
                self.start_after(thread_id, wait);
                let why =
                    format!("Claude failed to start a moment ago and may start again in {wait:?}");
                fail_all(waiters, &why);
                return Err(why);
            }
            Start::Refused(why) => Err(why),
        };
        let launch = match launch {
            Ok(launch) => launch,
            Err(why) => {
                self.pause_unavailable_if_waiting(thread_id, why.clone())
                    .await;
                fail_all(waiters, &why);
                return Err(why);
            }
        };
        thread.epoch += 1;
        let (connect_finished_tx, connect_finished_rx) = oneshot::channel();
        thread.session = Session::Opening(OpeningSession {
            connect_finished: connect_finished_rx,
            waiters,
            stop_waiters: Vec::new(),
        });
        let epoch = thread.epoch;
        let thread_id = thread_id.clone();
        let report_format = config.report_format.clone();
        let program = self.settings.program.clone();
        let env_set = self.settings.env_set.clone();
        let done = self.done.clone();
        let support = self.support.clone();
        let mut launch = launch;
        tokio::spawn(async move {
            let result = match support.supported(&program, &env_set).await {
                Err(why) => Err(why),
                Ok(hook_events) => {
                    launch.hook_events = hook_events;
                    connect(
                        launch,
                        hooks::initialize(report_format),
                        permissions::startup,
                    )
                    .await
                    .map_err(|error| error.to_string())
                }
            };
            let completion = Done::Opened {
                thread_id,
                epoch,
                config,
                result: result.map(|(claude, incoming, initialized)| {
                    Box::new(Connected {
                        claude,
                        incoming,
                        initialized,
                    })
                }),
                connect_finished: connect_finished_tx,
            };
            if let Err(mpsc::error::SendError(Done::Opened {
                result: Ok(connected),
                connect_finished,
                ..
            })) = done.send(completion)
            {
                connected.claude.close().await;
                drop(connect_finished);
            }
        });
        Ok(())
    }

    pub(super) async fn when_open(&mut self, thread_id: &ThreadId, waiter: Waiter) {
        match &self.lifecycle {
            ProviderLifecycle::Running => {}
            ProviderLifecycle::ClosingForUpdate { .. } | ProviderLifecycle::HeldForUpdate => {
                waiter.reject(ProviderError::Conflict(
                    "Claude Code is updating. Ask again once it finishes".to_owned(),
                ));
                return;
            }
            ProviderLifecycle::Parked { reason } => {
                waiter.reject(ProviderError::Unavailable(reason.clone()));
                return;
            }
        }
        if let Err(error) = self.load(thread_id).await {
            waiter.reject(error);
            return;
        }
        let role = match PromptRole::resolve(&self.store, thread_id).await {
            Ok(role) => role,
            Err(error) => return waiter.reject(error.into()),
        };
        self.serve_or_open(thread_id, role, waiter).await;
    }

    async fn serve_or_open(&mut self, thread_id: &ThreadId, role: PromptRole, waiter: Waiter) {
        let thread = &self.threads[thread_id];
        let config = SessionConfig::of(&thread.settings, role);
        if thread.idle_since().is_some() && thread.open().is_some_and(|open| open.config != config)
        {
            self.retire_session(thread_id).await;
        }
        let thread = self
            .threads
            .get_mut(thread_id)
            .expect("when_open loaded the thread above");
        match &mut thread.session {
            Session::Open(open) | Session::Closing { open, .. } => {
                open.last_active = Instant::now();
                self.serve(thread_id, waiter);
            }
            Session::Opening(opening) => opening.waiters.push(waiter),
            Session::Closed => {
                let _ = self.open_session(thread_id, config, vec![waiter]).await;
            }
        }
    }

    fn serve(&self, thread_id: &ThreadId, waiter: Waiter) {
        match waiter {
            Waiter::Usage(reply) => self.read_usage(thread_id, Some(reply)),
            Waiter::Context(reply) => self.read_context(thread_id, reply),
            Waiter::Commands(reply) => {
                let open = self.threads.get(thread_id).and_then(|thread| thread.open());
                let _ = reply.send(match open {
                    Some(open) => Ok(wire::slash_commands(&open.commands)),
                    None => Err(ProviderError::Unavailable("Claude is not running".into())),
                });
            }
        }
    }

    fn start_after(&mut self, thread_id: &ThreadId, wait: Duration) {
        let thread = self.threads.get_mut(thread_id).expect("dispatch loaded it");
        if thread.restarts.is_waiting() {
            return;
        }
        let (done, thread_id) = (self.done.clone(), thread_id.clone());
        let timer = tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            let _ = done.send(Done::RestartDue { thread_id });
        });
        thread.restarts.wait_with(timer.abort_handle());
    }

    pub(super) async fn on_restart_due(&mut self, thread_id: ThreadId) {
        if let Some(thread) = self.threads.get_mut(&thread_id) {
            thread.restarts.cancel_timer();
            self.dispatch(&thread_id).await;
        }
    }

    pub(super) async fn on_opened(
        &mut self,
        thread_id: ThreadId,
        epoch: u64,
        config: SessionConfig,
        result: Result<Box<Connected>, String>,
        connect_finished: oneshot::Sender<()>,
    ) {
        let opening = self
            .threads
            .get_mut(&thread_id)
            .filter(|thread| thread.epoch == epoch)
            .and_then(ThreadState::take_opening);
        let Some(opening) = opening else {
            if let Ok(connected) = result {
                self.retiring.spawn(async move {
                    connected.claude.close().await;
                    drop(connect_finished);
                });
            }
            return;
        };
        drop(connect_finished);
        match result {
            Ok(connected) => {
                self.on_started(thread_id.clone(), epoch, config, *connected, opening)
                    .await;
            }
            Err(error) => {
                let reason = format!("Claude could not start: {error}");
                fail_all(opening.waiters, &reason);
                answer_stops(opening.stop_waiters);
                if let Some(thread) = self.threads.get_mut(&thread_id) {
                    thread.restarts.failed(
                        Instant::now(),
                        self.settings.restart_wait,
                        reason.clone(),
                    );
                }
                self.pause_unavailable_if_waiting(&thread_id, reason).await;
            }
        }
    }

    async fn on_started(
        &mut self,
        thread_id: ThreadId,
        epoch: u64,
        config: SessionConfig,
        connected: Connected,
        opening: OpeningSession,
    ) {
        let Connected {
            claude,
            incoming,
            initialized,
        } = connected;
        let OpeningSession {
            waiters,
            stop_waiters,
            ..
        } = opening;
        let plan = wire::plan(&initialized);
        self.note_plan(plan.as_deref());
        let Some(thread) = self.threads.get_mut(&thread_id) else {
            return;
        };
        thread.session = Session::Open(Box::new(OpenSession::new(
            claude,
            config,
            plan,
            initialized.commands,
        )));
        tokio::spawn(forward_frames(incoming, self.frames.clone(), {
            let thread_id = thread_id.clone();
            move |incoming| SessionEvent {
                thread_id: thread_id.clone(),
                epoch,
                incoming,
            }
        }));
        self.read_usage(&thread_id, None);
        for waiter in waiters {
            self.serve(&thread_id, waiter);
        }
        self.dispatch(&thread_id).await;
        let nothing_to_stop = match self.threads.get_mut(&thread_id) {
            Some(thread) => thread.stop_after_send(stop_waiters),
            None => stop_waiters,
        };
        answer_stops(nothing_to_stop);
    }

    pub(super) async fn retire_session(&mut self, thread_id: &ThreadId) {
        if self
            .threads
            .get(thread_id)
            .is_some_and(ThreadState::is_closing)
        {
            return;
        }
        self.stop_helpers_of_open_session(thread_id).await;
        if let Some(process) =
            self.take_session(thread_id, "Claude's session closed before it started")
        {
            self.retiring.spawn(process.close());
        }
    }

    pub(super) async fn close_archived(&mut self, thread_id: &ThreadId, reply: Reply<()>) {
        self.stop_helpers_of_open_session(thread_id).await;
        let taken = self.take_session(thread_id, "The thread is archived");
        self.retiring.spawn(async move {
            if let Some(process) = taken {
                process.close().await;
            }
            let _ = reply.send(Ok(()));
        });
    }

    fn take_session(
        &mut self,
        thread_id: &ThreadId,
        why_waiters_fail: &str,
    ) -> Option<TakenProcess> {
        let TakenSession {
            process,
            start_waiters,
            stop_waiters,
        } = self.threads.get_mut(thread_id)?.take_session()?;
        fail_all(start_waiters, why_waiters_fail);
        answer_stops(stop_waiters);
        Some(process)
    }

    pub(super) async fn hold_for_update(&mut self, reply: Reply<()>) {
        if reply.is_closed() {
            return;
        }
        match &self.lifecycle {
            ProviderLifecycle::Running => {}
            ProviderLifecycle::Parked { reason } => {
                let _ = reply.send(Err(ProviderError::Unavailable(reason.clone())));
                return;
            }
            ProviderLifecycle::ClosingForUpdate { .. } | ProviderLifecycle::HeldForUpdate => {
                let _ = reply.send(Err(ProviderError::Conflict(
                    "Claude Code is already updating".to_owned(),
                )));
                return;
            }
        }
        if self.threads.values().any(ThreadState::is_busy) {
            let _ = reply.send(Err(ProviderError::Conflict(
                "Claude Code cannot update while a Claude thread is working. Update once its turn ends"
                    .to_owned(),
            )));
            return;
        }
        if self
            .threads
            .values()
            .any(ThreadState::holds_background_work)
        {
            let _ = reply.send(Err(ProviderError::Conflict(
                "Claude Code cannot update while a Claude thread runs a background command, which \
                 closing its CLI would end. Update once the command ends"
                    .to_owned(),
            )));
            return;
        }
        self.lifecycle = ProviderLifecycle::ClosingForUpdate { waiter: reply };
        for thread_id in self.threads.keys().cloned().collect::<Vec<_>>() {
            self.retire_session(&thread_id).await;
        }
        self.release_updater_when_idle().await;
    }

    pub(super) async fn release_updater_when_idle(&mut self) {
        if !self.retiring.is_empty()
            || !matches!(self.lifecycle, ProviderLifecycle::ClosingForUpdate { .. })
        {
            return;
        }
        let ProviderLifecycle::ClosingForUpdate { waiter } =
            std::mem::replace(&mut self.lifecycle, ProviderLifecycle::HeldForUpdate)
        else {
            return;
        };
        if waiter.send(Ok(())).is_err() {
            self.lifecycle = ProviderLifecycle::Running;
            self.dispatch_all().await;
        }
    }

    pub(super) async fn end_update_hold(&mut self) -> Result<(), ProviderError> {
        match &self.lifecycle {
            ProviderLifecycle::HeldForUpdate => {
                self.lifecycle = ProviderLifecycle::Running;
                self.dispatch_all().await;
                Ok(())
            }
            ProviderLifecycle::ClosingForUpdate { waiter } if waiter.is_closed() => {
                self.lifecycle = ProviderLifecycle::Running;
                self.dispatch_all().await;
                Ok(())
            }
            ProviderLifecycle::ClosingForUpdate { .. } => Err(ProviderError::Conflict(
                "Claude Code is still closing sessions for an update".to_owned(),
            )),
            ProviderLifecycle::Running => Ok(()),
            ProviderLifecycle::Parked { reason } => Err(ProviderError::Unavailable(reason.clone())),
        }
    }

    async fn dispatch_all(&mut self) {
        let thread_ids: Vec<_> = self.threads.keys().cloned().collect();
        for thread_id in thread_ids {
            self.dispatch(&thread_id).await;
        }
    }

    pub(super) async fn close_sessions_idle_for(&mut self, idle_for: Duration) {
        let now = Instant::now();
        let idle: Vec<ThreadId> = self
            .threads
            .iter()
            .filter(|(_, thread)| {
                thread
                    .idle_since()
                    .is_some_and(|since| now.duration_since(since) >= idle_for)
            })
            .map(|(thread_id, _)| thread_id.clone())
            .collect();
        for thread_id in idle {
            if crate::providers::can_idle_close(&self.store, &thread_id).await {
                self.retire_session(&thread_id).await;
            }
        }
    }

    pub(super) fn close_session(&mut self, thread_id: &ThreadId, reason: &str) {
        if let Some(claude) = self.begin_closing(thread_id, reason) {
            self.retiring.spawn(async move { claude.close().await });
        }
    }

    pub(super) fn terminate_session(&mut self, thread_id: &ThreadId, reason: &str) {
        if let Some(claude) = self.begin_closing(thread_id, reason) {
            self.retiring.spawn(async move { claude.terminate().await });
        }
    }

    fn begin_closing(&mut self, thread_id: &ThreadId, reason: &str) -> Option<Claude> {
        let claude = self.threads.get_mut(thread_id)?.begin_closing(reason)?;
        eprintln!("closing Claude for thread {thread_id}: {reason}");
        Some(claude)
    }
}

pub(super) fn fail_all(waiters: Vec<Waiter>, why: &str) {
    for waiter in waiters {
        waiter.fail(why);
    }
}

pub(super) fn saved_session(claude_home: &Path, thread: &ProviderThread) -> Option<SessionId> {
    let id = thread.native_id.as_deref()?.parse().ok()?;
    let start = SessionStart::for_session(claude_home, Path::new(&thread.folder), id);
    matches!(start, Ok(SessionStart::Resume(_))).then_some(id)
}

const COMPACT_WINDOW_VAR: &str = "CLAUDE_CODE_AUTO_COMPACT_WINDOW";

fn compact_window(config: &SessionConfig) -> Option<(OsString, OsString)> {
    let limit = config.compacts_within?;
    Some((COMPACT_WINDOW_VAR.into(), limit.get().to_string().into()))
}

fn launch(
    settings: &ClaudeSettings,
    thread_id: &ThreadId,
    thread: &mut ThreadState,
    config: &SessionConfig,
) -> Result<Launch, String> {
    let id = thread.session_record.id();
    let start = SessionStart::for_session(&settings.claude_home, Path::new(&thread.folder), id)
        .map_err(|error| format!("Kratos cannot check Claude's saved session: {error}"))?;
    if thread.session_record.is_recorded() && matches!(start, SessionStart::New(_)) {
        return Err(format!(
            "Claude cannot resume this thread: its saved session {id} is gone from Claude's own history. Kratos does not start a new session in its place"
        ));
    }
    let start = match (start, thread.session_record) {
        (SessionStart::New(new_id), NativeSession::Forking { from, .. }) => {
            SessionStart::Fork { from, new_id }
        }
        (start, _) => start,
    };
    let mut launch = Launch::new(
        settings.program.clone(),
        PathBuf::from(&thread.folder),
        start,
    );
    launch.model = config.model.clone();
    launch.effort = config.effort.clone();
    launch.permission_mode = config.mode;
    launch.setting_sources = vec![SettingSource::User];
    launch.env_set = settings.env_set.clone();
    if let Some(mcp) = &settings.mcp {
        launch.env_set.push(mcp.claude_env(thread_id));
        launch.mcp_config = McpConfig::Add(mcp.claude_config(thread_id));
    }
    launch.added_instructions = config.prompt_role.claude_instructions();
    launch.disallowed_tools = DISALLOWED_TOOLS.map(str::to_owned).to_vec();
    launch.env_set.extend(compact_window(config));
    launch.control_timeout = settings.control_timeout;
    launch.max_line_bytes = settings.max_line_bytes;
    Ok(launch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::McpServer;
    use crate::providers::ProtectedFolders;
    use crate::server::ClientToken;
    use kratos_protocol::ThreadSettings;

    fn test_settings(kratos_home: PathBuf, claude_home: PathBuf) -> ClaudeSettings {
        ClaudeSettings {
            runaway: Default::default(),
            protected: ProtectedFolders::new(kratos_home, None, None),
            program: PathBuf::from("claude"),
            release_feed: String::new(),
            claude_home,
            env_set: Vec::new(),
            stop_timeout: Duration::from_secs(5),
            idle_close: Duration::from_secs(30),
            report_turn_wait: Duration::from_secs(5),
            control_timeout: Duration::from_secs(5),
            max_line_bytes: kratos_claude_client::MAX_LINE_BYTES,
            restart_wait: Duration::from_millis(1),
            max_restarts: 1,
            mcp: None,
        }
    }

    #[test]
    fn a_chat_with_its_own_compact_mark_starts_claude_with_it() {
        let root = tempfile::tempdir().unwrap();
        let settings = test_settings(root.path().join("kratos"), root.path().join("claude"));
        let thread_id = ThreadId::new("t-1".to_owned());
        let window_of = |context_limit_tokens| {
            let thread_settings = ThreadSettings {
                context_limit_tokens,
                ..ThreadSettings::default()
            };
            let config = SessionConfig::of(&thread_settings, PromptRole::Lead(Default::default()));
            let mut state = ThreadState::new(
                root.path().to_string_lossy().into_owned(),
                thread_settings,
                NativeSession::Unrecorded(wire::new_session(&thread_id, 0)),
            );
            launch(&settings, &thread_id, &mut state, &config)
                .unwrap()
                .env_set
                .into_iter()
                .find(|(name, _)| name == COMPACT_WINDOW_VAR)
                .map(|(_, tokens)| tokens.into_string().unwrap())
        };

        assert_eq!(window_of(None), None);
        assert_eq!(
            window_of(kratos_protocol::ContextLimit::new(400_000)).as_deref(),
            Some("400000")
        );
    }

    #[test]
    fn claude_gets_its_thread_s_key_without_showing_it_on_the_command_line() {
        let root = tempfile::tempdir().unwrap();
        let token = ClientToken::issue(root.path()).unwrap();
        let mut settings = test_settings(root.path().join("kratos"), root.path().join("claude"));
        settings.mcp = Some(McpServer {
            program: PathBuf::from("kratos-engine"),
            port: 4200,
            token: token.clone(),
        });
        let thread_settings = ThreadSettings::default();
        let config = SessionConfig::of(&thread_settings, PromptRole::Lead(Default::default()));
        let thread_id = ThreadId::new("t-1".to_owned());
        let key = token.agent_key(&thread_id);

        let mut state = ThreadState::new(
            root.path().to_string_lossy().into_owned(),
            thread_settings,
            NativeSession::Unrecorded(wire::new_session(&thread_id, 0)),
        );
        let launched = launch(&settings, &thread_id, &mut state, &config).unwrap();
        assert!(
            launched
                .env_set
                .contains(&("KRATOS_AGENT_KEY".into(), key.clone().into()))
        );
        let McpConfig::Add(shown) = launched.mcp_config else {
            panic!("Claude was started without Kratos's tools");
        };
        assert!(!shown.contains(&key), "{shown}");
    }
}
