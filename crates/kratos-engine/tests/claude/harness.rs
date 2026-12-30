use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use kratos_claude_client::{SessionId, transcript_path};
use kratos_engine::clock::Clock;
use kratos_engine::hub::Hub;
use kratos_engine::mcp::McpServer;
use kratos_engine::providers::Providers;
use kratos_engine::providers::claude::{self, ClaudeProvider, ClaudeSettings};
use kratos_engine::providers::codex::ProtectedFolders;
use kratos_engine::scheduler::SchedulerHandle;
use kratos_engine::store_thread::StoreThread;
use kratos_engine::usage::UsageTracker;
use kratos_protocol::{
    Continuation, Message, MessageOrigin, Seq, ThreadDetails, ThreadEvent, ThreadEventBody,
    ThreadId, ThreadSettings,
};
use kratos_store::Enqueued;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use super::common::{
    EventFeed, SchedulerState, TestEnv, another_thread as create_another_thread, fake_rpc,
    poll_until, stored_message, thread_details, wait_store_stopped,
};
pub(crate) use super::common::{WAIT, message_id, text_input};

pub(crate) const A: &str = "00000000-0000-4000-8000-00000000000a";
pub(crate) const B: &str = "00000000-0000-4000-8000-00000000000b";
pub(crate) const C: &str = "00000000-0000-4000-8000-00000000000c";
pub(crate) const D: &str = "00000000-0000-4000-8000-00000000000d";
pub(crate) const E: &str = "00000000-0000-4000-8000-00000000000e";

pub(crate) fn initialize() -> Value {
    let hook = |id: &str| json!([{ "hookCallbackIds": [id] }]);
    json!({ "subtype": "initialize", "hooks": {
        "PreToolUse": hook("kratos-pre"),
        "PostToolUse": hook("kratos-post"),
        "PostToolUseFailure": hook("kratos-failed"),
        "PostCompact": hook("kratos-compacted"),
        "SubagentStop": hook("kratos-helper-stopped"),
    } })
}

pub(crate) fn interrupted() -> Value {
    json!({
        "subtype": "error_during_execution",
        "is_error": true,
        "errors": ["Interrupted by user"],
        "terminal_reason": "aborted_streaming",
    })
}

#[derive(Default)]
pub(crate) enum TestMcp {
    #[default]
    Disabled,
    Enabled(McpServer),
}

pub(crate) struct Options {
    pub runaway: kratos_engine::providers::runaway::RunawayLimits,
    pub stop_timeout: Duration,
    pub idle_close: Duration,
    pub control_timeout: Duration,
    pub max_line_bytes: usize,
    pub restart_wait: Duration,
    pub max_restarts: u32,
    pub settings: ThreadSettings,
    pub clock: Option<Arc<dyn Clock>>,
    pub mcp: TestMcp,
    pub update_to: &'static str,
    pub install: &'static str,
    pub update_delay: Duration,
    pub exit_delay: Duration,
    pub report_turn_wait: Duration,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            runaway: Default::default(),
            stop_timeout: Duration::from_secs(5),
            idle_close: Duration::from_secs(30 * 60),
            control_timeout: Duration::from_secs(10),
            max_line_bytes: kratos_claude_client::MAX_LINE_BYTES,
            restart_wait: Duration::from_millis(1),
            max_restarts: 5,
            settings: ThreadSettings::default(),
            clock: None,
            mcp: TestMcp::Disabled,
            update_to: "2.1.400",
            install: "native",
            update_delay: Duration::ZERO,
            exit_delay: Duration::ZERO,
            report_turn_wait: Duration::from_secs(10),
        }
    }
}

fn release_feed(root: &std::path::Path) -> String {
    let feed = root.join("feed");
    std::fs::create_dir_all(&feed).unwrap();
    let path = feed.to_string_lossy().replace('\\', "/");
    format!("file:///{}", path.trim_start_matches('/'))
}

#[derive(Clone, Debug)]
pub(crate) struct Launch {
    pub pid: u32,
    pub port: u16,
    pub arguments: Vec<String>,
    pub cwd: String,
}

impl Launch {
    pub(crate) fn has(&self, argument: &str) -> bool {
        self.arguments.iter().any(|given| given == argument)
    }

    pub(crate) fn value(&self, name: &str) -> Option<&str> {
        let prefix = format!("{name}=");
        self.arguments
            .iter()
            .find_map(|given| given.strip_prefix(&prefix))
    }

    pub(crate) fn flag_arg(&self, flag: &str) -> Option<&str> {
        self.arguments
            .windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| pair[1].as_str())
    }

    pub(crate) fn session(&self) -> SessionId {
        let id = self
            .value("--session-id")
            .or_else(|| self.value("--resume"))
            .expect("a launch names its session");
        id.parse().unwrap()
    }
}

pub(crate) struct Harness {
    pub root: TempDir,
    pub hub: Hub,
    pub store: StoreThread,
    pub provider: ClaudeProvider,
    pub usage: UsageTracker,
    pub scheduler: SchedulerState,
    pub thread_id: ThreadId,
    store_runner: std::thread::JoinHandle<()>,
    events: EventFeed,
    log: PathBuf,
    fail_start: PathBuf,
}

impl Harness {
    pub(crate) async fn start(options: Options) -> Harness {
        let root = tempfile::tempdir().unwrap();
        Self::start_in(root, options, None).await
    }

    pub(crate) async fn start_in(
        root: TempDir,
        options: Options,
        thread_id: Option<ThreadId>,
    ) -> Harness {
        let env = TestEnv::open(root, thread_id, "claude", options.settings.clone());
        let log = env.root.path().join("fake-claude.log");
        let fail_start = env.root.path().join("fail-start");
        let env_set: Vec<(OsString, OsString)> = vec![
            ("FAKE_CLAUDE_LOG".into(), log.clone().into()),
            ("FAKE_CLAUDE_FAIL_START".into(), fail_start.clone().into()),
            (
                "FAKE_CLAUDE_PLAN".into(),
                env.root.path().join("plan").into_os_string(),
            ),
            (
                "FAKE_CLAUDE_RELEASE".into(),
                env.root.path().join("release").into_os_string(),
            ),
            ("FAKE_CLAUDE_UPDATE_TO".into(), options.update_to.into()),
            ("FAKE_CLAUDE_INSTALL".into(), options.install.into()),
            (
                "FAKE_CLAUDE_UPDATE_DELAY_MS".into(),
                options.update_delay.as_millis().to_string().into(),
            ),
            (
                "FAKE_CLAUDE_EXIT_DELAY_MS".into(),
                options.exit_delay.as_millis().to_string().into(),
            ),
        ];
        let settings = ClaudeSettings {
            runaway: options.runaway.into(),
            protected: ProtectedFolders::new(
                env.root.path().join("kratos"),
                Some(env.root.path().join("home/.codex")),
                Some(env.root.path().join("home")),
            ),
            program: fake_agents::executable("fake-claude"),
            release_feed: release_feed(env.root.path()),
            claude_home: env.root.path().join("home"),
            env_set,
            stop_timeout: options.stop_timeout,
            idle_close: options.idle_close,
            report_turn_wait: options.report_turn_wait,
            control_timeout: options.control_timeout,
            max_line_bytes: options.max_line_bytes,
            restart_wait: options.restart_wait,
            max_restarts: options.max_restarts,
            mcp: match options.mcp {
                TestMcp::Disabled => None,
                TestMcp::Enabled(mcp) => Some(mcp),
            },
        };
        let usage = options
            .clock
            .map_or_else(UsageTracker::default, UsageTracker::with_clock);
        let (limit_stops, stops) = mpsc::unbounded_channel();
        let provider = claude::start(
            settings,
            env.hub.clone(),
            env.store.clone(),
            usage.clone(),
            limit_stops,
        )
        .await
        .unwrap();
        let events = EventFeed::new(
            env.hub
                .follow(env.thread_id.clone(), Seq::BEFORE_FIRST)
                .await
                .unwrap(),
        );
        Harness {
            root: env.root,
            hub: env.hub,
            store: env.store,
            provider,
            usage,
            scheduler: SchedulerState::Stopped(stops),
            thread_id: env.thread_id,
            store_runner: env.store_runner,
            events,
            log,
            fail_start,
        }
    }

    pub(crate) async fn start_scheduler(&mut self) -> SchedulerHandle {
        let providers = Providers::new(
            Err("Codex is not running in this test".to_owned()),
            Ok(self.provider.clone()),
            Err("Antigravity is not running in this test".to_owned()),
        );
        self.start_scheduler_with(providers).await
    }

    pub(crate) async fn start_scheduler_with(&mut self, providers: Providers) -> SchedulerHandle {
        self.scheduler
            .start(
                self.hub.clone(),
                self.store.clone(),
                self.usage.clone(),
                providers,
            )
            .await
    }

    pub(crate) async fn stop(self) -> (TempDir, ThreadId) {
        self.provider.shutdown().await;
        let Harness {
            root,
            hub,
            store,
            provider,
            thread_id,
            store_runner,
            events,
            scheduler,
            ..
        } = self;
        drop(provider);
        wait_store_stopped(hub, store, events, scheduler, store_runner).await;
        (root, thread_id)
    }

    pub(crate) fn folder(&self) -> PathBuf {
        self.root.path().join("project")
    }

    pub(crate) fn claude_home(&self) -> PathBuf {
        self.root.path().join("home")
    }

    pub(crate) fn set_plan(&self, plan: &str) {
        std::fs::write(self.root.path().join("plan"), plan).unwrap();
    }

    pub(crate) async fn another_thread(&self, name: &str) -> ThreadId {
        create_another_thread(&self.store, self.root.path(), "claude", name).await
    }

    pub(crate) fn start_failing(&self, code: i32) {
        std::fs::write(&self.fail_start, code.to_string()).unwrap();
    }

    pub(crate) fn start_working(&self) {
        std::fs::remove_file(&self.fail_start).unwrap();
    }

    pub(crate) async fn send(&self, id: &str, text: &str) -> Enqueued {
        self.provider
            .send(
                self.thread_id.clone(),
                message_id(id),
                text_input(text),
                MessageOrigin::User,
            )
            .await
            .unwrap()
    }

    pub(crate) fn launches(&self) -> Vec<Launch> {
        let Ok(log) = std::fs::read_to_string(&self.log) else {
            return Vec::new();
        };
        log.lines()
            .map(|line| {
                let line: Value = serde_json::from_str(line).unwrap();
                Launch {
                    pid: line["pid"].as_u64().unwrap().try_into().unwrap(),
                    port: line["port"].as_u64().unwrap().try_into().unwrap(),
                    arguments: serde_json::from_value(line["arguments"].clone()).unwrap(),
                    cwd: line["cwd"].as_str().unwrap().to_owned(),
                }
            })
            .collect()
    }

    pub(crate) async fn launch(&self, n: usize) -> Launch {
        poll_until(|| async {
            self.launches()
                .get(n - 1)
                .cloned()
                .ok_or_else(|| format!("the provider never started process {n}"))
        })
        .await
    }

    pub(crate) async fn call(&self, launch: &Launch, method: &str, params: Value) -> Value {
        fake_rpc(launch.port, method, params)
            .await
            .expect("the fake answers its control requests")
    }

    pub(crate) async fn received(&self, launch: &Launch) -> Vec<Value> {
        self.call(launch, "test/received", json!({}))
            .await
            .as_array()
            .unwrap()
            .clone()
    }

    pub(crate) async fn written(&self, launch: &Launch) -> Vec<String> {
        self.received(launch)
            .await
            .iter()
            .filter(|frame| frame["type"] == "user")
            .map(|frame| frame["uuid"].as_str().unwrap().to_owned())
            .collect()
    }

    pub(crate) async fn controls(&self, launch: &Launch, subtype: &str) -> usize {
        self.received(launch)
            .await
            .iter()
            .filter(|frame| frame["request"]["subtype"] == subtype)
            .count()
    }

    pub(crate) async fn wait_written(&self, launch: &Launch, expected: &[&str]) {
        poll_until(|| async {
            let written = self.written(launch).await;
            if written == expected {
                Ok(())
            } else {
                Err(format!("written {written:?}, not {expected:?}"))
            }
        })
        .await;
    }

    pub(crate) async fn assert_written(&self, launch: &Launch, expected: &[&str]) {
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(self.written(launch).await, expected);
    }

    pub(crate) async fn emit(&self, launch: &Launch, message: Value) {
        self.call(launch, "test/emit", json!({ "message": message }))
            .await;
    }

    pub(crate) async fn emit_until_claude_is_closed(&self, launch: &Launch, message: Value) {
        let _closed_before_or_after_it_answered =
            fake_rpc(launch.port, "test/emit", json!({ "message": message })).await;
        self.wait_ended(launch).await;
    }

    pub(crate) async fn init(&self, launch: &Launch) {
        let session = launch.session().to_string();
        self.emit(
            launch,
            json!({ "type": "system", "subtype": "init", "model": "claude-test",
                    "session_id": session }),
        )
        .await;
    }

    pub(crate) async fn accept(&self, launch: &Launch, id: &str) {
        let acceptance = self.acceptance(launch, id);
        self.emit(launch, acceptance).await;
    }

    pub(crate) fn acceptance(&self, launch: &Launch, id: &str) -> Value {
        self.record(launch, id);
        let session = launch.session().to_string();
        json!({ "type": "user", "isReplay": true, "uuid": id, "session_id": session,
                "message": { "role": "user", "content": [] }, "parent_tool_use_id": null })
    }

    pub(crate) fn record(&self, launch: &Launch, id: &str) {
        let path = transcript_path(&self.claude_home(), &self.folder(), launch.session());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let row = format!("{}\n", json!({ "type": "user", "uuid": id }));
        let mut text = std::fs::read_to_string(&path).unwrap_or_default();
        text.push_str(&row);
        std::fs::write(path, text).unwrap();
    }

    pub(crate) async fn finish(&self, launch: &Launch, ids: &[&str], outcome: Value) {
        self.emit(launch, turn_result(ids, outcome)).await;
    }

    pub(crate) async fn begin(&self, id: &str, n: usize) -> Launch {
        self.send(id, id).await;
        let launch = self.launch(n).await;
        self.wait_written(&launch, &[id]).await;
        self.init(&launch).await;
        self.accept(&launch, id).await;
        launch
    }

    pub(crate) async fn interrupts(&self, launch: &Launch, mode: &str) {
        self.call(launch, "test/interrupts", json!({ "mode": mode }))
            .await;
    }

    pub(crate) async fn exit(&self, launch: &Launch, code: i32) {
        let stream = TcpStream::connect(("127.0.0.1", launch.port))
            .await
            .unwrap();
        let (mut reader, mut writer) = stream.into_split();
        let line = format!(
            "{}\n",
            json!({ "id": 1, "method": "test/exit", "params": { "code": code } })
        );
        writer.write_all(line.as_bytes()).await.unwrap();
        let mut rest = Vec::new();
        let _ = tokio::time::timeout(
            WAIT,
            tokio::io::AsyncReadExt::read_to_end(&mut reader, &mut rest),
        )
        .await;
        self.wait_ended(launch).await;
    }

    pub(crate) async fn wait_ended(&self, launch: &Launch) {
        poll_until(|| async {
            if !fake_agents::process_is_running(launch.pid) {
                Ok(())
            } else {
                Err(format!("process {} never ended", launch.pid))
            }
        })
        .await;
    }

    pub(crate) fn is_running(&self, launch: &Launch) -> bool {
        fake_agents::process_is_running(launch.pid)
    }

    pub(crate) async fn next_event(&mut self) -> ThreadEvent {
        self.events.next_event().await
    }

    pub(crate) async fn wait_for(
        &mut self,
        wanted: impl FnMut(&ThreadEventBody) -> bool,
    ) -> ThreadEventBody {
        self.events.wait_for(wanted).await
    }

    pub(crate) async fn next_continuation(&mut self) -> Continuation {
        self.events.next_continuation().await
    }

    pub(crate) async fn log(&self) -> Vec<ThreadEventBody> {
        let thread_id = self.thread_id.clone();
        self.store
            .call(move |store| store.events_after(&thread_id, Seq::BEFORE_FIRST, usize::MAX))
            .await
            .unwrap()
            .into_iter()
            .map(|event| event.event)
            .collect()
    }

    pub(crate) async fn details(&self) -> ThreadDetails {
        thread_details(&self.store, &self.thread_id).await
    }

    pub(crate) async fn message(&self, id: &str) -> Message {
        stored_message(&self.store, &self.thread_id, id).await
    }

    pub(crate) async fn message_becomes(
        &self,
        id: &str,
        wanted: impl Fn(&kratos_protocol::MessageStatus) -> bool,
    ) -> Message {
        poll_until(|| async {
            let message = self.message(id).await;
            if wanted(&message.status) {
                Ok(message)
            } else {
                Err(format!("message {id} stays {:?}", message.status))
            }
        })
        .await
    }

    pub(crate) async fn paused_for(
        &self,
        wanted: impl Fn(&kratos_protocol::PauseReason) -> bool,
    ) -> kratos_protocol::PauseReason {
        poll_until(|| async {
            match self.details().await.paused {
                Some(reason) if wanted(&reason) => Ok(reason),
                other => Err(format!("the thread is paused for {other:?}")),
            }
        })
        .await
    }
}

pub(crate) fn turn_result(ids: &[&str], outcome: Value) -> Value {
    let mut result = json!({
        "type": "result", "subtype": "success", "is_error": false, "result": "Done",
        "user_message_uuids": ids,
    });
    if let Value::Object(fields) = outcome {
        result.as_object_mut().unwrap().extend(fields);
    }
    result
}
