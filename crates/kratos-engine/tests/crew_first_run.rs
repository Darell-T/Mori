#[expect(
    clippy::unreachable,
    reason = "shared test harness uses unreachable! on a variant it already ruled out"
)]
#[path = "common/mod.rs"]
mod common;
#[path = "crew_first_run/contract_change.rs"]
mod contract_change;
#[path = "crew_first_run/disputes.rs"]
mod disputes;
#[path = "crew_first_run/old_tests.rs"]
mod old_tests;
#[path = "crew_first_run/restart.rs"]
mod restart;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use fake_agents::codex_control;
use kratos_api_client::Client;
use kratos_command_safety::DangerousCommandPlatform;
use kratos_engine::crews::runner::{
    CrewLaunchConfig, CrewRunContext, CrewRunResult, CrewRunner, CrewRunnerError, RoleAssignment,
};
use kratos_engine::crews::tools::CrewToolRouter;
use kratos_engine::crews::{CrewRuns, builder_build_dir};
use kratos_engine::hub::Hub;
use kratos_engine::mcp::McpServer;
use kratos_engine::providers::claude::ClaudeSettings;
use kratos_engine::providers::codex::CodexSettings;
use kratos_engine::providers::{ProtectedFolders, Providers};
use kratos_engine::scheduler;
use kratos_engine::server::{self, ClientToken, ServerState};
use kratos_engine::store_thread::{self, StoreThread};
use kratos_engine::usage::UsageTracker;
use kratos_engine::worktrees::Worktrees;
use kratos_protocol::crews::{
    AgentState, BreakerTrip, CrewFeedKind, CrewMembers, CrewRole, CrewRun, CrewRunId,
    CrewToolRequest, CrewWork, EndReason, PartState, Phase, PhaseSnapshot, RosterSlotId, Round,
    RunState, UsageLimitResume, UserRequestId,
};
use kratos_protocol::{
    AnswerQuestion, ApprovalDecision, ContinuationState, CreateWorkspace, DecideApproval, Effort,
    Permission, Provider, QuestionId, RequiredText, Seq, ThreadEventBody, ThreadId, Timestamp,
    routes,
};
use kratos_store::Store;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};

use common::{HOUR, ManualClock, RESET, at, fake_rpc, poll_until};

#[derive(Clone, Debug)]
struct Launch {
    port: u16,
    arguments: Vec<String>,
}

impl Launch {
    fn flag_arg(&self, flag: &str) -> Option<&str> {
        self.arguments
            .windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| pair[1].as_str())
    }

    fn has(&self, flag: &str) -> bool {
        self.arguments.iter().any(|arg| arg == flag)
    }

    fn thread_id(&self) -> ThreadId {
        let raw = self
            .flag_arg("--mcp-config")
            .expect("crew launch must pass --mcp-config");
        let parsed: Value = serde_json::from_str(raw).unwrap();
        let id = parsed["mcpServers"]["kratos"]["env"]["KRATOS_THREAD_ID"]
            .as_str()
            .unwrap();
        ThreadId::new(id.to_owned())
    }

    fn session_id(&self) -> String {
        for flag in ["--session-id=", "--resume="] {
            if let Some(arg) = self.arguments.iter().find(|arg| arg.starts_with(flag)) {
                return arg.trim_start_matches(flag).to_owned();
            }
        }
        panic!("launch missing session id: {:?}", self.arguments);
    }
}

struct TestRig {
    root: TempDir,
    repo: PathBuf,
    kratos_home: PathBuf,
    log: PathBuf,
    codex_control_file: PathBuf,
    clock: Arc<ManualClock>,
    ctx: CrewRunContext,
    client: Client,
    workspace_id: kratos_protocol::WorkspaceId,
    shutdown: Option<oneshot::Sender<()>>,
    serving: tokio::task::JoinHandle<std::io::Result<()>>,
    store_worker: std::thread::JoinHandle<()>,
    crew_runs: Arc<CrewRuns>,
}

impl TestRig {
    async fn start(test_command: &str) -> TestRig {
        #[cfg(windows)]
        kratos_process::contain_current_process().unwrap();
        let root = tempfile::tempdir().unwrap();
        let kratos_home = root.path().join("kratos");
        let repo = root.path().join("repo");
        fs::create_dir_all(&kratos_home).unwrap();
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo, test_command);
        TestRig::open(root, ManualClock::starting_at(at(RESET - HOUR))).await
    }

    async fn open(root: TempDir, clock: Arc<ManualClock>) -> TestRig {
        let kratos_home = root.path().join("kratos");
        let repo = root.path().join("repo");
        let raw_store = Store::open(&kratos_home).unwrap();
        let (store, jobs) = store_thread::channel();
        let store_worker = std::thread::spawn(move || jobs.run(raw_store));
        let hub = Hub::new(store.clone());
        let usage = UsageTracker::with_clock(clock.clone());
        let token = ClientToken::issue(&kratos_home).unwrap();
        let worktrees = Arc::new(Worktrees::open(&kratos_home, "gh".into()).unwrap());
        let crew_tools = Arc::new(CrewToolRouter::new());

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let log = root.path().join("fake-claude.log");
        let feed = root.path().join("feed");
        fs::create_dir_all(&feed).unwrap();
        let feed_url = format!(
            "file:///{}",
            feed.to_string_lossy()
                .replace('\\', "/")
                .trim_start_matches('/')
        );
        let claude_settings = ClaudeSettings {
            protected: ProtectedFolders::new(
                kratos_home.clone(),
                Some(root.path().join("home/.codex")),
                Some(root.path().join("home")),
            ),
            program: fake_agents::executable("fake-claude"),
            release_feed: feed_url,
            claude_home: root.path().join("home"),
            env_set: vec![
                ("FAKE_CLAUDE_LOG".into(), log.clone().into()),
                (
                    "FAKE_CLAUDE_PLAN".into(),
                    root.path().join("plan").into_os_string(),
                ),
                (
                    "FAKE_CLAUDE_RELEASE".into(),
                    root.path().join("release").into_os_string(),
                ),
                ("FAKE_CLAUDE_UPDATE_TO".into(), "".into()),
                ("FAKE_CLAUDE_INSTALL".into(), "".into()),
                ("FAKE_CLAUDE_UPDATE_DELAY_MS".into(), "0".into()),
                ("FAKE_CLAUDE_EXIT_DELAY_MS".into(), "0".into()),
            ],
            stop_timeout: Duration::from_secs(5),
            idle_close: Duration::from_secs(30 * 60),
            report_turn_wait: Duration::from_secs(10),
            control_timeout: Duration::from_secs(10),
            max_line_bytes: kratos_claude_client::MAX_LINE_BYTES,
            restart_wait: Duration::from_millis(1),
            max_restarts: 5,
            mcp: Some(McpServer {
                program: PathBuf::from(env!("CARGO_BIN_EXE_kratos-engine")),
                port,
                token: token.clone(),
            }),
        };
        let codex_control_file = root.path().join("fake-codex.control");
        let codex_server_folder = root.path().join("codex-server");
        fs::create_dir_all(&codex_server_folder).unwrap();
        let codex_settings = CodexSettings {
            program: fake_agents::executable("fake-codex"),
            extra_args: vec!["--control-file".into(), codex_control_file.clone().into()],
            env_set: Vec::new(),
            codex_home: root.path().join("home/.codex"),
            server_folder: codex_server_folder,
            protected: ProtectedFolders::new(
                kratos_home.clone(),
                Some(root.path().join("home/.codex")),
                Some(root.path().join("home")),
            ),
            stop_timeout: Duration::from_secs(5),
            request_timeout: Duration::from_secs(10),
            platform: DangerousCommandPlatform::Posix,
            mcp: Some(McpServer {
                program: PathBuf::from(env!("CARGO_BIN_EXE_kratos-engine")),
                port,
                token: token.clone(),
            }),
        };
        let (limit_stops, stops) = mpsc::unbounded_channel();
        let providers = Providers::start_all(
            Ok(codex_settings),
            Ok(claude_settings),
            Err("Antigravity is not running in this test".to_owned()),
            &hub,
            &store,
            &usage,
            limit_stops,
        )
        .await
        .unwrap();
        let ctx = CrewRunContext {
            kratos_home,
            store,
            hub,
            providers,
            worktrees,
            crew_tools,
        };
        let crew_runs = Arc::new(CrewRuns::new(ctx.clone()));
        crew_runs.pause_after_restart().await.unwrap();
        let CrewRunContext {
            kratos_home,
            store,
            hub,
            providers,
            worktrees,
            crew_tools,
        } = ctx.clone();
        let scheduler_handle = scheduler::start(
            hub.clone(),
            store.clone(),
            usage.clone(),
            providers.clone(),
            worktrees.clone(),
            stops,
        )
        .await
        .unwrap();

        let state = ServerState {
            test_runs: kratos_engine::test_runs::TestRuns::new(
                hub.clone(),
                store.clone(),
                worktrees.clone(),
            ),
            store: store.clone(),
            hub: hub.clone(),
            providers: providers.clone(),
            scheduler: Some(scheduler_handle),
            usage,
            token,
            worktrees,
            crew_tools,
            crew_runs: crew_runs.clone(),
            chat_stops: kratos_engine::server::ChatStops::default(),
        };
        let (shutdown, stopped) = oneshot::channel();
        let serving = tokio::spawn(server::serve(listener, state, async {
            let _ = stopped.await;
        }));
        let client = Client::new(&format!("http://127.0.0.1:{port}"))
            .unwrap()
            .with_token_from(&kratos_home);
        let ws_path = repo.to_string_lossy().into_owned();
        let workspace = store
            .call(move |store| {
                if let Some(opened_before) = store.list_workspaces()?.into_iter().next() {
                    return Ok(opened_before);
                }
                store.create_workspace(&CreateWorkspace {
                    name: RequiredText::new("repo").unwrap(),
                    path: RequiredText::new(&ws_path).unwrap(),
                })
            })
            .await
            .unwrap();
        TestRig {
            root,
            repo,
            kratos_home: ctx.kratos_home.clone(),
            log,
            codex_control_file,
            clock,
            ctx,
            client,
            workspace_id: workspace.id,
            shutdown: Some(shutdown),
            serving,
            store_worker,
            crew_runs,
        }
    }

    fn launch_config(&self, prompt: &str, branch: &str) -> CrewLaunchConfig {
        self.launch_config_with_permission(prompt, branch, Permission::FullAccess)
    }

    fn launch_config_with_permission(
        &self,
        prompt: &str,
        branch: &str,
        permission: Permission,
    ) -> CrewLaunchConfig {
        CrewLaunchConfig {
            workspace_id: self.workspace_id.clone(),
            project: self.repo.clone(),
            title: "Add greeting".to_owned(),
            prompt: prompt.to_owned(),
            crew_branch: branch.to_owned(),
            permission,
            rules: kratos_protocol::crews::CrewRules::default(),
            orchestrator: role("orchestrator", CrewRole::Orchestrator, "claude-opus-4-6"),
            builder: role("builder", CrewRole::Builder, "claude-sonnet-4-6"),
            reviewer: role("reviewer", CrewRole::Reviewer, "claude-haiku-4-5"),
        }
    }

    fn codex_launch_config(
        &self,
        prompt: &str,
        branch: &str,
        permission: Permission,
    ) -> CrewLaunchConfig {
        CrewLaunchConfig {
            workspace_id: self.workspace_id.clone(),
            project: self.repo.clone(),
            title: "Codex crew".to_owned(),
            prompt: prompt.to_owned(),
            crew_branch: branch.to_owned(),
            permission,
            rules: kratos_protocol::crews::CrewRules::default(),
            orchestrator: role_with_provider(
                "orchestrator",
                CrewRole::Orchestrator,
                Provider::Codex,
                "gpt-5.4",
            ),
            builder: role_with_provider(
                "builder",
                CrewRole::Builder,
                Provider::Codex,
                "gpt-5.4-mini",
            ),
            reviewer: role_with_provider(
                "reviewer",
                CrewRole::Reviewer,
                Provider::Codex,
                "gpt-5.4-mini",
            ),
        }
    }

    async fn wait_codex_role(&self, role: CrewRole) -> CodexRoleHandle {
        poll_until(|| async {
            for port in codex_control::every_port(&self.codex_control_file) {
                let Some(requests) = fake_rpc(port, "test/threadRequests", json!({})).await else {
                    continue;
                };
                let Some(rows) = requests.as_array() else {
                    continue;
                };
                for row in rows {
                    if row["method"] != "thread/start" {
                        continue;
                    }
                    let Some(tid_text) =
                        row["params"]["config"]["mcp_servers"]["kratos"]["env"]["KRATOS_THREAD_ID"]
                            .as_str()
                    else {
                        continue;
                    };
                    let thread_id = ThreadId::new(tid_text.to_owned());
                    let (run_id, found_role) = self.role_of(&thread_id).await;
                    if found_role == role {
                        return Ok(CodexRoleHandle {
                            port,
                            run_id,
                            thread_id,
                            native_id: "thread-A".to_owned(),
                            thread_start: row["params"].clone(),
                        });
                    }
                }
            }
            Err(format!("waiting for fake-codex thread/start for {role:?}"))
        })
        .await
    }

    fn launches(&self) -> Vec<Launch> {
        let Ok(text) = fs::read_to_string(&self.log) else {
            return Vec::new();
        };
        text.lines()
            .map(|line| {
                let value: Value = serde_json::from_str(line).unwrap();
                Launch {
                    port: value["port"].as_u64().unwrap().try_into().unwrap(),
                    arguments: serde_json::from_value(value["arguments"].clone()).unwrap(),
                }
            })
            .collect()
    }

    async fn wait_launch(
        &self,
        index: usize,
        run_task: &mut tokio::task::JoinHandle<Result<CrewRunResult, CrewRunnerError>>,
    ) -> Launch {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(launch) = self.launches().get(index).cloned() {
                return launch;
            }
            if run_task.is_finished() {
                let outcome = run_task.await.unwrap();
                panic!(
                    "crew runner exited before fake-claude launch {}: {outcome:?}",
                    index + 1
                );
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected fake-claude launch {}",
                index + 1
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn role_of(&self, thread_id: &ThreadId) -> (CrewRunId, CrewRole) {
        let lookup = thread_id.clone();
        let member = self
            .ctx
            .store
            .call(move |store| store.crew_member_by_thread(&lookup))
            .await
            .unwrap()
            .expect("launch thread must belong to crew run");
        (member.run_id, member.role)
    }

    fn agent(&self, thread_id: &ThreadId) -> Client {
        let token = ClientToken::read(&self.kratos_home).unwrap();
        self.client.clone().with_token(&token.agent_key(thread_id))
    }

    async fn call_crew_tool(&self, thread_id: &ThreadId, name: &str, arguments: Value) -> Value {
        let (status, body) = self.call_crew_tool_raw(thread_id, name, arguments).await;
        assert_eq!(status, 200, "crew tool refused: {body:?}");
        body
    }

    async fn call_crew_tool_raw(
        &self,
        thread_id: &ThreadId,
        name: &str,
        arguments: Value,
    ) -> (u16, Value) {
        let client = self.agent(thread_id);
        let request = CrewToolRequest {
            name: name.to_owned(),
            arguments,
        };
        tokio::task::spawn_blocking(move || {
            let reply = client.post(routes::CREW_MCP_CALL, &request).unwrap();
            (reply.status, reply.body)
        })
        .await
        .unwrap()
    }

    async fn stop(mut self) {
        self.ctx.providers.shutdown().await;
        if let Some(sender) = self.shutdown.take() {
            let _ = sender.send(());
        }
        let _ = self.serving.await;
    }
}

fn role(slot: &str, role: CrewRole, model: &str) -> RoleAssignment {
    role_with_provider(slot, role, Provider::Claude, model)
}

fn role_with_provider(
    slot: &str,
    role: CrewRole,
    provider: Provider,
    model: &str,
) -> RoleAssignment {
    RoleAssignment {
        slot_id: RosterSlotId::new(slot.to_owned()),
        role,
        provider,
        model: model.to_owned(),
        effort: Effort::Low,
    }
}

#[derive(Clone, Debug)]
struct CodexRoleHandle {
    port: u16,
    run_id: CrewRunId,
    thread_id: ThreadId,
    native_id: String,
    thread_start: Value,
}

impl CodexRoleHandle {
    async fn arguments(&self) -> Vec<String> {
        let env = fake_rpc(self.port, "test/environment", json!({}))
            .await
            .unwrap();
        serde_json::from_value(env["arguments"].clone()).unwrap()
    }

    async fn filesystem_table(&self, profile_id: &str) -> String {
        let prefix = format!("permissions.{profile_id}.filesystem=");
        let args = self.arguments().await;
        args.into_iter()
            .find(|arg| arg.starts_with(&prefix))
            .unwrap_or_else(|| panic!("missing {prefix}"))
    }

    async fn wait_turn_start(&self, index: usize) {
        poll_until(|| async {
            let held = fake_rpc(self.port, "test/heldNow", json!({}))
                .await
                .ok_or_else(|| "no heldNow".to_owned())?;
            let count = held
                .as_array()
                .map(|rows| {
                    rows.iter()
                        .filter(|row| row["method"] == "turn/start")
                        .count()
                })
                .unwrap_or(0);
            if count > index {
                Ok(())
            } else {
                Err(format!(
                    "waiting for codex turn/start #{}, got {count}",
                    index + 1
                ))
            }
        })
        .await;
    }

    async fn settle_turn(&self, turn_id: &str) {
        let request = codex_control::settle_start(turn_id, "inProgress", Some(&self.native_id));
        fake_rpc(self.port, request.method, request.params)
            .await
            .unwrap();
    }

    async fn emit(&self, method: &str, params: Value) {
        let request = codex_control::emit(method, params);
        fake_rpc(self.port, request.method, request.params)
            .await
            .unwrap();
    }

    async fn ask(&self, request_id: &str, method: &str, params: Value) {
        let request = codex_control::ask(Some(json!(request_id)), method, params);
        fake_rpc(self.port, request.method, request.params)
            .await
            .unwrap();
    }

    async fn complete_turn(&self, turn_id: &str) {
        let request = codex_control::complete(&self.native_id, turn_id, "completed");
        fake_rpc(self.port, request.method, request.params)
            .await
            .unwrap();
    }

    async fn wait_answer(&self, request_id: &str) -> Value {
        let request_id = request_id.to_owned();
        poll_until(|| {
            let request_id = request_id.clone();
            async move {
                let answers = fake_rpc(self.port, "test/answers", json!({}))
                    .await
                    .ok_or_else(|| "no answers".to_owned())?;
                answers
                    .as_array()
                    .and_then(|rows| rows.iter().find(|row| row["id"] == request_id))
                    .cloned()
                    .ok_or_else(|| format!("waiting for codex answer {request_id}"))
            }
        })
        .await
    }
}

fn toml_path(path: &Path) -> String {
    serde_json::to_string(&path.to_string_lossy().into_owned()).unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn init_repo(dir: &Path, test_command: &str) {
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    fs::write(
        dir.join("AGENTS.md"),
        "# Repo AGENTS rule: keep it simple\n",
    )
    .unwrap();
    fs::write(dir.join("CLAUDE.md"), "# Repo CLAUDE rule: write tests\n").unwrap();
    fs::write(dir.join("app.txt"), "v1\n").unwrap();
    fs::write(dir.join("check.txt"), test_command).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "base"]);
}

async fn next_user_message(launch: &Launch, seen: &mut HashSet<String>) -> (String, String) {
    let found = poll_until(|| {
        let already_seen = seen.clone();
        async move {
            let frames = fake_rpc(launch.port, "test/received", json!({}))
                .await
                .ok_or_else(|| "fake_rpc returned None".to_owned())?;
            let Some(rows) = frames.as_array() else {
                return Err("received frames not array".to_owned());
            };
            for row in rows {
                if row["type"] == "user" {
                    let uuid = row["uuid"].as_str().unwrap_or("").to_owned();
                    if !uuid.is_empty() && !already_seen.contains(&uuid) {
                        let text = row["message"]["content"][0]["text"]
                            .as_str()
                            .unwrap_or("")
                            .to_owned();
                        return Ok((uuid, text));
                    }
                }
            }
            Err("waiting for next user message on fake-claude".to_owned())
        }
    })
    .await;
    seen.insert(found.0.clone());
    found
}

async fn emit_init(launch: &Launch) {
    let session = launch.session_id();
    fake_rpc(
        launch.port,
        "test/emit",
        json!({
            "message": {
                "type": "system",
                "subtype": "init",
                "model": "claude-test",
                "session_id": session
            }
        }),
    )
    .await
    .unwrap();
}

async fn emit_accept(launch: &Launch, uuid: &str) {
    let session = launch.session_id();
    fake_rpc(
        launch.port,
        "test/emit",
        json!({
            "message": {
                "type": "user",
                "isReplay": true,
                "uuid": uuid,
                "session_id": session,
                "message": { "role": "user", "content": [] },
                "parent_tool_use_id": null
            }
        }),
    )
    .await
    .unwrap();
}

async fn emit_accept_and_finish(launch: &Launch, uuid: &str) {
    emit_accept(launch, uuid).await;
    emit_finish(launch, uuid).await;
}

async fn emit_finish(launch: &Launch, uuid: &str) {
    fake_rpc(
        launch.port,
        "test/emit",
        json!({
            "message": {
                "type": "result",
                "subtype": "success",
                "is_error": false,
                "result": "Done",
                "user_message_uuids": [uuid]
            }
        }),
    )
    .await
    .unwrap();
}

async fn emit_limit_stop(launch: &Launch, uuid: &str) {
    let session = launch.session_id();
    fake_rpc(
        launch.port,
        "test/emit",
        json!({
            "message": {
                "type": "user",
                "isReplay": true,
                "uuid": uuid,
                "session_id": session,
                "message": { "role": "user", "content": [] },
                "parent_tool_use_id": null
            }
        }),
    )
    .await
    .unwrap();
    fake_rpc(
        launch.port,
        "test/emit",
        json!({
            "message": {
                "type": "rate_limit_event",
                "uuid": "00000000-0000-4000-8000-0000000000e1",
                "session_id": session,
                "rate_limit_info": {
                    "status": "rejected",
                    "rateLimitType": "five_hour",
                    "resetsAt": RESET
                }
            }
        }),
    )
    .await
    .unwrap();
    fake_rpc(
        launch.port,
        "test/emit",
        json!({
            "message": {
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": true,
                "errors": ["Claude usage limit reached"],
                "user_message_uuids": [uuid]
            }
        }),
    )
    .await
    .unwrap();
}

fn measured(seconds: u64) -> String {
    let stamp = Timestamp::at(at(seconds)).unwrap();
    format!("{}.000000+00:00", &stamp.as_str()[..19])
}

fn sample_finding(problem: &str) -> Value {
    json!({
        "severity": "blocker",
        "impact": "people see the wrong text",
        "kind": "bug",
        "class": "logic",
        "location": { "path": "app.txt", "line": 1 },
        "problem": problem,
        "evidence": "observed r1-buggy",
        "fixed_when": "app.txt contains r2-fixed",
        "probes": ["check app.txt"]
    })
}

fn pass_command() -> &'static str {
    if cfg!(windows) {
        "cmd /C exit 0"
    } else {
        "true"
    }
}

fn fail_command() -> &'static str {
    if cfg!(windows) {
        "cmd /C exit 1"
    } else {
        "false"
    }
}

fn require_fixed_command() -> &'static str {
    if cfg!(windows) {
        "findstr /C:fixed app.txt"
    } else {
        "grep -q fixed app.txt"
    }
}

async fn write_plan_and_dispatch(
    rig: &TestRig,
    orch_launch: &Launch,
    orch_seen: &mut HashSet<String>,
    test_command: &str,
    emit_session_init: bool,
) -> (CrewRunId, ThreadId) {
    let orch_id = orch_launch.thread_id();
    let (run_id, _) = rig.role_of(&orch_id).await;
    let (u1, _) = next_user_message(orch_launch, orch_seen).await;
    let plan_path = rig
        .kratos_home
        .join("crews")
        .join(run_id.as_str())
        .join("plan.md");
    fs::write(&plan_path, "# Plan\nUpdate app.txt.\n").unwrap();
    rig.call_crew_tool(
        &orch_id,
        "set_contract",
        json!({ "test_command": test_command }),
    )
    .await;
    rig.call_crew_tool(
        &orch_id,
        "dispatch_builder",
        json!({ "instructions": "Update app.txt." }),
    )
    .await;
    if emit_session_init {
        emit_init(orch_launch).await;
    }
    emit_accept_and_finish(orch_launch, &u1).await;
    (run_id, orch_id)
}

#[tokio::test]
async fn the_round_2_reviewer_gets_r1_to_r2_and_the_open_ids() {
    let prompt = "Add a clean greeting helper without touching unrelated files.";
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config(prompt, "add-greeting");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    assert!(orch_launch.has("--strict-mcp-config"));
    assert_eq!(
        orch_launch.flag_arg("--tools"),
        Some("Bash,Read,Edit,Write,Glob,Grep,AskUserQuestion")
    );
    let mcp_config: Value =
        serde_json::from_str(orch_launch.flag_arg("--mcp-config").unwrap()).unwrap();
    assert_eq!(mcp_config["mcpServers"]["kratos"]["alwaysLoad"], true);
    let orch_id = orch_launch.thread_id();
    let (run_id, orch_role) = rig.role_of(&orch_id).await;
    assert_eq!(orch_role, CrewRole::Orchestrator);

    let mut orch_seen = HashSet::new();
    let (u1, orch_text) = next_user_message(&orch_launch, &mut orch_seen).await;
    assert!(orch_text.starts_with(prompt), "{orch_text}");
    assert!(orch_text.contains("AGENTS.md"), "{orch_text}");
    assert!(orch_text.contains("CLAUDE.md"), "{orch_text}");
    assert!(orch_text.contains("claude-sonnet-4-6"), "{orch_text}");
    assert!(orch_text.contains("claude-haiku-4-5"), "{orch_text}");
    assert!(orch_text.contains("low"), "{orch_text}");
    assert_eq!(orch_text.matches("set_contract").count(), 1, "{orch_text}");
    assert_eq!(
        orch_text.matches("dispatch_builder").count(),
        1,
        "{orch_text}"
    );

    let plan_path = rig
        .kratos_home
        .join("crews")
        .join(run_id.as_str())
        .join("plan.md");
    fs::write(&plan_path, "# Plan\nUpdate app.txt.\n").unwrap();
    rig.call_crew_tool(
        &orch_id,
        "set_contract",
        json!({ "test_command": pass_command() }),
    )
    .await;
    rig.call_crew_tool(
        &orch_id,
        "dispatch_builder",
        json!({ "instructions": "Update app.txt to implement greeting." }),
    )
    .await;
    emit_init(&orch_launch).await;
    emit_accept_and_finish(&orch_launch, &u1).await;

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    assert!(builder_launch.has("--strict-mcp-config"));
    let builder_id = builder_launch.thread_id();
    let (_, builder_role) = rig.role_of(&builder_id).await;
    assert_eq!(builder_role, CrewRole::Builder);

    let put_status = put_settings_http(
        &rig,
        &builder_id,
        json!({
            "model": "claude-sonnet-4-6",
            "permission": "askMe",
            "planMode": false,
            "contextLimitTokens": null,
            "effort": "low"
        }),
    )
    .await;
    assert_eq!(put_status, 409);

    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    let wt_path = find_builder_worktree(&rig.ctx.store, &builder_id).await;
    assert_eq!(git(&wt_path, &["branch", "--show-current"]), "add-greeting");
    fs::write(wt_path.join("app.txt"), "r1-buggy\n").unwrap();
    rig.call_crew_tool(&builder_id, "ready", json!({ "summary": "Round 1 done" }))
        .await;
    emit_init(&builder_launch).await;
    emit_accept_and_finish(&builder_launch, &b1).await;

    let rev_launch = rig.wait_launch(2, &mut run_task).await;
    assert!(rev_launch.has("--strict-mcp-config"));
    let rev_id = rev_launch.thread_id();
    let (_, rev_role) = rig.role_of(&rev_id).await;
    assert_eq!(rev_role, CrewRole::Reviewer);

    let mut rev_seen = HashSet::new();
    let (r1, rev1_text) = next_user_message(&rev_launch, &mut rev_seen).await;
    assert!(rev1_text.contains(prompt), "{rev1_text}");
    assert!(rev1_text.contains("r1-buggy"), "{rev1_text}");
    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Found F1", "findings": [sample_finding("buggy greeting")] }),
    )
    .await;
    emit_init(&rev_launch).await;
    emit_accept_and_finish(&rev_launch, &r1).await;

    let (u2, decide_text) = next_user_message(&orch_launch, &mut orch_seen).await;
    assert!(
        decide_text.contains("### Builder Report\nRound 1 done"),
        "{decide_text}"
    );
    rig.call_crew_tool(&orch_id, "send_back", json!({ "feedback": "Fix F1" }))
        .await;
    emit_accept_and_finish(&orch_launch, &u2).await;

    let (b2, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    fs::write(wt_path.join("app.txt"), "r2-fixed\n").unwrap();
    rig.call_crew_tool(&builder_id, "ready", json!({ "summary": "Fixed F1" }))
        .await;
    emit_accept_and_finish(&builder_launch, &b2).await;

    let (r2, rev2_text) = next_user_message(&rev_launch, &mut rev_seen).await;
    assert!(rev2_text.contains("r1-buggy"), "{rev2_text}");
    assert!(rev2_text.contains("r2-fixed"), "{rev2_text}");
    assert!(!rev2_text.contains("-v1\n"), "{rev2_text}");
    let open_finding =
        "- F1, blocker (app.txt:1): buggy greeting Fixed when: app.txt contains r2-fixed";
    assert!(decide_text.contains(open_finding), "{decide_text}");
    assert!(rev2_text.contains(open_finding), "{rev2_text}");
    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "F1 resolved", "findings": [], "resolved_finding_ids": ["F1"] }),
    )
    .await;
    emit_accept_and_finish(&rev_launch, &r2).await;

    let (u3, decide_text) = next_user_message(&orch_launch, &mut orch_seen).await;
    assert!(
        decide_text.contains("### Builder Report\nFixed F1"),
        "{decide_text}"
    );
    rig.call_crew_tool(
        &orch_id,
        "declare_done",
        json!({ "summary": "Greeting complete" }),
    )
    .await;
    emit_accept_and_finish(&orch_launch, &u3).await;

    let result = run_task.await.unwrap().unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));
    assert_eq!(result.builder_worktree.branch, "add-greeting");
    assert_eq!(
        PathBuf::from(&result.run.run_dir),
        rig.kratos_home.join("crews").join(result.run.id.as_str())
    );

    let (commits, findings) = rig
        .ctx
        .store
        .call(move |store| {
            Ok::<_, kratos_store::StoreError>((
                store.crew_commits(&run_id)?,
                store.crew_findings(&run_id)?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].round, Round::FIRST);
    assert_eq!(commits.len(), 2);
    assert_eq!(commits[0].round, Round::FIRST);
    assert_eq!(commits[0].role, CrewRole::Builder);
    assert_eq!(commits[0].thread_id, result.builder_thread);
    assert_eq!(commits[1].round, Round::new(2).unwrap());
    assert_eq!(commits[1].role, CrewRole::Builder);
    assert_eq!(commits[1].thread_id, result.builder_thread);

    let log_text = git(
        &result.builder_worktree.path,
        &["log", "-n", "2", "--format=%B"],
    );
    assert!(!log_text.contains("Kratos-Agent:"), "{log_text}");
    assert!(!log_text.contains("Kratos-Thread:"), "{log_text}");

    rig.stop().await;
}

#[tokio::test]
async fn a_usage_limit_waits_and_resumes_in_the_same_place() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config("Implement feature X.", "feature-x");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let orch_id = orch_launch.thread_id();
    let (run_id, _) = rig.role_of(&orch_id).await;
    let mut orch_seen = HashSet::new();
    let (u1, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    let plan_path = rig
        .kratos_home
        .join("crews")
        .join(run_id.as_str())
        .join("plan.md");
    fs::write(&plan_path, "# Plan\nUpdate app.txt.\n").unwrap();
    rig.call_crew_tool(
        &orch_id,
        "set_contract",
        json!({ "test_command": pass_command() }),
    )
    .await;
    rig.call_crew_tool(
        &orch_id,
        "dispatch_builder",
        json!({ "instructions": "Implement feature X." }),
    )
    .await;
    emit_init(&orch_launch).await;
    emit_accept_and_finish(&orch_launch, &u1).await;

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let wt_path = find_builder_worktree(&rig.ctx.store, &builder_id).await;
    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    emit_init(&builder_launch).await;
    poll_until(|| async {
        match rig.ctx.providers.claude.as_ref().ok() {
            Some(_) => Ok(()),
            None => Err("claude unavailable".to_owned()),
        }
    })
    .await;
    fake_rpc(
        builder_launch.port,
        "test/usage",
        json!({
            "fiveHour": { "utilization": 5, "resetsAt": measured(RESET + 5 * HOUR) },
            "sevenDay": { "utilization": 7, "resetsAt": measured(RESET + 100 * HOUR) }
        }),
    )
    .await
    .unwrap();
    emit_limit_stop(&builder_launch, &b1).await;

    let waiting_run_id = run_id.clone();
    poll_until(|| async {
        let lookup = waiting_run_id.clone();
        let stored = rig
            .ctx
            .store
            .call(move |store| store.crew_run(&lookup))
            .await
            .map_err(|e| e.to_string())?;
        let waiting = matches!(
            stored.run.state,
            RunState::NoPrYet(CrewWork::InPhase(Phase::Building { round, ref parts }))
                if round == Round::FIRST
                    && matches!(
                        parts.head().state,
                        PartState::BuilderWorking(AgentState::PausedForUsageLimit { .. })
                    )
        );
        if waiting {
            Ok(())
        } else {
            Err(format!(
                "expected WaitingForUsageLimit, got {:?}",
                stored.run.state
            ))
        }
    })
    .await;

    rig.clock.wait_for_wake_up_at(at(RESET)).await;
    fake_rpc(
        builder_launch.port,
        "test/usage",
        json!({
            "fiveHour": { "utilization": 0, "resetsAt": measured(RESET + 5 * HOUR) },
            "sevenDay": { "utilization": 7, "resetsAt": measured(RESET + 100 * HOUR) }
        }),
    )
    .await
    .unwrap();
    rig.clock.advance_to(at(RESET + 1));

    let (b2, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    fs::write(wt_path.join("app.txt"), "feature-x-done\n").unwrap();
    rig.call_crew_tool(
        &builder_id,
        "ready",
        json!({ "summary": "Done after wait" }),
    )
    .await;
    emit_accept_and_finish(&builder_launch, &b2).await;

    let rev_launch = rig.wait_launch(2, &mut run_task).await;
    let rev_id = rev_launch.thread_id();
    let mut rev_seen = HashSet::new();
    let (r1, _) = next_user_message(&rev_launch, &mut rev_seen).await;
    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Looks good", "findings": [] }),
    )
    .await;
    emit_init(&rev_launch).await;
    emit_accept_and_finish(&rev_launch, &r1).await;

    let (u2, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    rig.call_crew_tool(&orch_id, "declare_done", json!({ "summary": "All done" }))
        .await;
    emit_accept_and_finish(&orch_launch, &u2).await;

    let result = run_task.await.unwrap().unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));

    rig.stop().await;
}

#[tokio::test]
async fn reviewer_sees_full_diff_from_base_after_auto_check_failure() {
    let command = require_fixed_command();
    let rig = TestRig::start(command).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config("Add first.txt and fix app.txt.", "diff-after-fail");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let mut orch_seen = HashSet::new();
    let (_, orch_id) =
        write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, command, true).await;

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let wt_path = find_builder_worktree(&rig.ctx.store, &builder_id).await;
    let mut builder_seen = HashSet::new();

    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    fs::write(wt_path.join("first.txt"), "part-1-work\n").unwrap();
    fs::write(wt_path.join("app.txt"), "broken\n").unwrap();
    rig.call_crew_tool(&builder_id, "ready", json!({ "summary": "Attempt 1" }))
        .await;
    emit_init(&builder_launch).await;
    emit_accept_and_finish(&builder_launch, &b1).await;

    let (b2, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    fs::write(wt_path.join("app.txt"), "fixed\n").unwrap();
    rig.call_crew_tool(&builder_id, "ready", json!({ "summary": "Attempt 2" }))
        .await;
    emit_accept_and_finish(&builder_launch, &b2).await;

    let rev_launch = rig.wait_launch(2, &mut run_task).await;
    let rev_id = rev_launch.thread_id();
    let mut rev_seen = HashSet::new();
    let (r1, rev_text) = next_user_message(&rev_launch, &mut rev_seen).await;
    assert!(rev_text.contains("part-1-work"), "{rev_text}");
    assert!(rev_text.contains("fixed"), "{rev_text}");
    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Looks good", "findings": [] }),
    )
    .await;
    emit_init(&rev_launch).await;
    emit_accept_and_finish(&rev_launch, &r1).await;

    let (u2, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    rig.call_crew_tool(&orch_id, "declare_done", json!({ "summary": "Done" }))
        .await;
    emit_accept_and_finish(&orch_launch, &u2).await;

    let result = run_task.await.unwrap().unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));
    rig.stop().await;
}

#[tokio::test]
async fn auto_check_trips_breaker_after_three_failures_in_one_round() {
    let command = fail_command();
    let rig = TestRig::start(command).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config("Try a broken test command.", "broken-check");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let mut orch_seen = HashSet::new();
    let (run_id, _) =
        write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, command, true).await;

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let mut builder_seen = HashSet::new();
    for attempt in 1..=3 {
        let (msg_id, _) = next_user_message(&builder_launch, &mut builder_seen).await;
        rig.call_crew_tool(
            &builder_id,
            "ready",
            json!({ "summary": format!("Attempt {attempt}") }),
        )
        .await;
        if attempt == 1 {
            emit_init(&builder_launch).await;
        }
        emit_accept_and_finish(&builder_launch, &msg_id).await;
    }

    let result = tokio::time::timeout(Duration::from_secs(10), run_task)
        .await
        .expect("runner should trip breaker instead of starting a 4th Builder turn")
        .unwrap()
        .unwrap();
    let expected = RunState::NoPrYet(CrewWork::PausedByBreaker {
        paused_in: PhaseSnapshot::AutoCheck(Round::FIRST),
        trip: BreakerTrip::TooManyCheckFailures,
    });
    assert_eq!(result.run.run.state, expected);

    let stored = rig
        .ctx
        .store
        .call(move |store| store.crew_run(&run_id))
        .await
        .unwrap();
    assert_eq!(stored.run.state, expected);
    let stopped = rig.feed(&stored.id).await.pop().unwrap();
    assert_eq!(stopped.kind, CrewFeedKind::BreakerTripped);
    assert!(
        stopped.summary.ends_with("Attempt 3"),
        "{}",
        stopped.summary
    );
    assert_eq!(builder_seen.len(), 3);
    rig.stop().await;
}

#[tokio::test]
async fn missing_tool_call_nudges_once_and_recovers() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config("Make change with a nudge.", "nudge-recover");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let mut orch_seen = HashSet::new();
    let (_, orch_id) =
        write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, pass_command(), true).await;

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    emit_init(&builder_launch).await;
    emit_accept_and_finish(&builder_launch, &b1).await;

    let (b2, nudge_text) = next_user_message(&builder_launch, &mut builder_seen).await;
    assert!(nudge_text.contains("ready"), "{nudge_text}");
    rig.call_crew_tool(
        &builder_id,
        "ready",
        json!({ "summary": "Ready after nudge" }),
    )
    .await;
    emit_accept_and_finish(&builder_launch, &b2).await;

    let rev_launch = rig.wait_launch(2, &mut run_task).await;
    let rev_id = rev_launch.thread_id();
    let mut rev_seen = HashSet::new();
    let (r1, _) = next_user_message(&rev_launch, &mut rev_seen).await;
    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Clean", "findings": [] }),
    )
    .await;
    emit_init(&rev_launch).await;
    emit_accept_and_finish(&rev_launch, &r1).await;

    let (u2, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    rig.call_crew_tool(&orch_id, "declare_done", json!({ "summary": "Done" }))
        .await;
    emit_accept_and_finish(&orch_launch, &u2).await;

    let result = run_task.await.unwrap().unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));
    rig.stop().await;
}

#[tokio::test]
async fn missing_tool_call_after_nudge_marks_run_stopped_on_error() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config("Forget ready twice.", "nudge-stop");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let mut orch_seen = HashSet::new();
    let (run_id, _) =
        write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, pass_command(), true).await;

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    emit_init(&builder_launch).await;
    emit_accept_and_finish(&builder_launch, &b1).await;

    let (b2, nudge_text) = next_user_message(&builder_launch, &mut builder_seen).await;
    assert!(nudge_text.contains("ready"), "{nudge_text}");
    emit_accept_and_finish(&builder_launch, &b2).await;

    let result = run_task.await.unwrap().unwrap();
    let expected = RunState::Ended {
        ended_in: PhaseSnapshot::Building(Round::FIRST),
        reason: EndReason::StoppedOnError,
    };
    assert_eq!(result.run.run.state, expected);

    let stored = rig
        .ctx
        .store
        .call(move |store| store.crew_run(&run_id))
        .await
        .unwrap();
    assert_eq!(stored.run.state, expected);
    rig.stop().await;
}

#[tokio::test]
async fn declare_done_with_open_blocker_is_refused_nudges_once_and_stops_if_ignored() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config("Try done with blocker.", "done-with-blocker");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let mut orch_seen = HashSet::new();
    let (run_id, orch_id) =
        write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, pass_command(), true).await;

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    rig.call_crew_tool(&builder_id, "ready", json!({ "summary": "Built" }))
        .await;
    emit_init(&builder_launch).await;
    emit_accept_and_finish(&builder_launch, &b1).await;

    let rev_launch = rig.wait_launch(2, &mut run_task).await;
    let rev_id = rev_launch.thread_id();
    let mut rev_seen = HashSet::new();
    let (r1, _) = next_user_message(&rev_launch, &mut rev_seen).await;
    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Blocker F1", "findings": [sample_finding("broken logic")] }),
    )
    .await;
    emit_init(&rev_launch).await;
    emit_accept_and_finish(&rev_launch, &r1).await;

    let (u2, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    let (status, body) = rig
        .call_crew_tool_raw(&orch_id, "declare_done", json!({ "summary": "Premature" }))
        .await;
    assert_eq!(status, 403, "expected 403 refusal, got {status}: {body}");
    emit_accept_and_finish(&orch_launch, &u2).await;

    let (u3, nudge_text) = next_user_message(&orch_launch, &mut orch_seen).await;
    assert!(nudge_text.contains("send_back"), "{nudge_text}");
    emit_accept_and_finish(&orch_launch, &u3).await;

    let result = run_task.await.unwrap().unwrap();
    let expected = RunState::Ended {
        ended_in: PhaseSnapshot::DecidingAfterReview(Round::FIRST),
        reason: EndReason::StoppedOnError,
    };
    assert_eq!(result.run.run.state, expected);

    let stored = rig
        .ctx
        .store
        .call(move |store| store.crew_run(&run_id))
        .await
        .unwrap();
    assert_eq!(stored.run.state, expected);
    rig.stop().await;
}

#[tokio::test]
async fn a_role_approval_records_waiting_emits_crew_event_and_resumes_when_answered() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config =
        rig.launch_config_with_permission("Ask before writing.", "ask-approval", Permission::AskMe);
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let mut orch_seen = HashSet::new();
    let (run_id, orch_id) =
        write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, pass_command(), true).await;
    let mut crew_events = rig
        .ctx
        .hub
        .follow(orch_id.clone(), Seq::BEFORE_FIRST)
        .await
        .unwrap();

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    let mut builder_events = rig
        .ctx
        .hub
        .follow(builder_id.clone(), Seq::BEFORE_FIRST)
        .await
        .unwrap();
    emit_init(&builder_launch).await;
    emit_accept(&builder_launch, &b1).await;
    wait_for_crew_event(&mut builder_events, |body| {
        matches!(body, ThreadEventBody::TurnStarted { .. }).then_some(())
    })
    .await;
    fake_rpc(
        builder_launch.port,
        "test/ask",
        json!({
            "requestId": "write-1",
            "request": {
                "subtype": "can_use_tool",
                "tool_name": "Write",
                "input": { "file_path": "app.txt", "content": "approved\n" },
                "tool_use_id": "write-1"
            }
        }),
    )
    .await
    .unwrap();

    let approval_id = wait_for_approval_id(&rig, &run_id).await;
    let requested_event = wait_for_crew_event(&mut crew_events, |body| match body {
        ThreadEventBody::CrewApprovalRequested {
            role,
            thread_id,
            approval,
            ..
        } if *role == CrewRole::Builder
            && *thread_id == builder_id
            && approval.id == approval_id =>
        {
            Some(approval.id.clone())
        }
        _ => None,
    })
    .await;
    assert_eq!(requested_event, approval_id);

    decide_approval_http(&rig, &approval_id, ApprovalDecision::Accept).await;
    let answer = wait_for_control_response(builder_launch.port, "write-1").await;
    assert_eq!(answer["behavior"], "allow");

    let resolved_id = wait_for_crew_event(&mut crew_events, |body| match body {
        ThreadEventBody::CrewApprovalResolved {
            approval_id: id, ..
        } if *id == approval_id => Some(id.clone()),
        _ => None,
    })
    .await;
    assert_eq!(resolved_id, approval_id);

    rig.call_crew_tool(
        &builder_id,
        "ready",
        json!({ "summary": "Built after approval" }),
    )
    .await;
    emit_finish(&builder_launch, &b1).await;

    let rev_launch = rig.wait_launch(2, &mut run_task).await;
    let rev_id = rev_launch.thread_id();
    let mut rev_seen = HashSet::new();
    let (r1, _) = next_user_message(&rev_launch, &mut rev_seen).await;
    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Looks good", "findings": [] }),
    )
    .await;
    emit_init(&rev_launch).await;
    emit_accept_and_finish(&rev_launch, &r1).await;

    let (u2, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    rig.call_crew_tool(&orch_id, "declare_done", json!({ "summary": "Done" }))
        .await;
    emit_accept_and_finish(&orch_launch, &u2).await;

    let result = run_task.await.unwrap().unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));
    rig.stop().await;
}

async fn wait_for_approval_id(rig: &TestRig, run_id: &CrewRunId) -> kratos_protocol::ApprovalId {
    tokio::time::timeout(
        Duration::from_secs(10),
        poll_until(|| async {
            let lookup = run_id.clone();
            let stored = rig
                .ctx
                .store
                .call(move |store| store.crew_run(&lookup))
                .await
                .map_err(|e| e.to_string())?;
            match stored.run.state {
                RunState::NoPrYet(CrewWork::InPhase(Phase::Building { parts, .. })) => {
                    match &parts.head().state {
                        PartState::BuilderWorking(AgentState::WaitingForUser(pending)) => pending
                            .iter()
                            .find_map(|id| match id {
                                UserRequestId::Approval(approval_id) => Some(approval_id.clone()),
                                UserRequestId::Question(_) => None,
                            })
                            .ok_or_else(|| format!("expected approval in {pending:?}")),
                        other => Err(format!("expected WaitingForUser, got {other:?}")),
                    }
                }
                other => Err(format!("expected Building, got {other:?}")),
            }
        }),
    )
    .await
    .expect("runner should record WaitingForUser instead of hanging")
}

async fn wait_for_question_id(rig: &TestRig, run_id: &CrewRunId) -> QuestionId {
    tokio::time::timeout(
        Duration::from_secs(5),
        poll_until(|| async {
            let lookup = run_id.clone();
            let stored = rig
                .ctx
                .store
                .call(move |store| store.crew_run(&lookup))
                .await
                .map_err(|e| e.to_string())?;
            match stored.run.state {
                RunState::NoPrYet(CrewWork::InPhase(Phase::Building { parts, .. })) => {
                    match &parts.head().state {
                        PartState::BuilderWorking(AgentState::WaitingForUser(pending)) => pending
                            .iter()
                            .find_map(|id| match id {
                                UserRequestId::Question(question_id) => Some(question_id.clone()),
                                UserRequestId::Approval(_) => None,
                            })
                            .ok_or_else(|| format!("expected question in {pending:?}")),
                        other => Err(format!("expected WaitingForUser, got {other:?}")),
                    }
                }
                other => Err(format!("expected Building, got {other:?}")),
            }
        }),
    )
    .await
    .expect("runner should record WaitingForUser for question instead of hanging")
}

async fn answer_question_http(
    rig: &TestRig,
    question_id: &QuestionId,
    answers: std::collections::BTreeMap<String, Vec<String>>,
) {
    let client = rig.client.clone();
    let answer_id = question_id.clone();
    let status = tokio::task::spawn_blocking(move || {
        client
            .post(&routes::question(&answer_id), &AnswerQuestion { answers })
            .unwrap()
            .status
    })
    .await
    .unwrap();
    assert_eq!(status, 200);
}

async fn decide_approval_http(
    rig: &TestRig,
    approval_id: &kratos_protocol::ApprovalId,
    decision: ApprovalDecision,
) {
    let client = rig.client.clone();
    let decide_id = approval_id.clone();
    let status = tokio::task::spawn_blocking(move || {
        client
            .post(&routes::approval(&decide_id), &DecideApproval { decision })
            .unwrap()
            .status
    })
    .await
    .unwrap();
    assert_eq!(status, 200);
}

async fn wait_for_control_response(port: u16, request_id: &str) -> Value {
    let request_id = request_id.to_owned();
    poll_until(|| {
        let request_id = request_id.clone();
        async move {
            let frames = fake_rpc(port, "test/received", json!({}))
                .await
                .ok_or_else(|| "no received frames".to_owned())?;
            frames
                .as_array()
                .and_then(|rows| {
                    rows.iter().find(|frame| {
                        frame["type"] == "control_response"
                            && frame["response"]["request_id"] == request_id
                    })
                })
                .map(|frame| frame["response"]["response"].clone())
                .ok_or_else(|| format!("waiting for control_response {request_id}"))
        }
    })
    .await
}

async fn wait_for_crew_event<T>(
    stream: &mut kratos_engine::hub::EventPages,
    mut pick: impl FnMut(&ThreadEventBody) -> Option<T>,
) -> T {
    use futures_util::StreamExt;
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(page) = stream.next().await {
            for event in page.unwrap() {
                if let Some(found) = pick(&event.event) {
                    return found;
                }
            }
        }
        panic!("crew event stream closed before matching event");
    })
    .await
    .expect("timed out waiting for crew approval event")
}

async fn find_builder_worktree(store: &StoreThread, builder_id: &ThreadId) -> PathBuf {
    let lookup = builder_id.clone();
    let stored = store
        .call(move |store| store.provider_thread(&lookup))
        .await
        .unwrap();
    PathBuf::from(stored.folder)
}

#[tokio::test]
async fn existing_crew_branch_fails_without_leaving_worktree_or_run_record() {
    let rig = TestRig::start(pass_command()).await;
    let config = rig.launch_config("Use an existing branch name.", "main");
    let result = CrewRunner::start_and_run(&rig.ctx, config).await;
    assert!(
        matches!(result, Err(CrewRunnerError::Git(_))),
        "expected Err(Git(_)), got {result:?}"
    );
    let workspace_id = rig.workspace_id.clone();
    let (runs, worktrees) = rig
        .ctx
        .store
        .call(move |store| {
            Ok::<_, kratos_store::StoreError>((
                store.list_crew_runs(&workspace_id)?,
                store.kratos_worktrees()?,
            ))
        })
        .await
        .unwrap();
    assert!(runs.is_empty(), "left stray crew runs: {runs:?}");
    assert!(worktrees.is_empty(), "left stray worktrees: {worktrees:?}");
    assert!(
        !rig.kratos_home.join("crews").exists(),
        "left stray run folder"
    );
    rig.stop().await;
}

#[tokio::test]
async fn invalid_launch_config_fails_without_leaving_run_worktree_or_folder() {
    let rig = TestRig::start(pass_command()).await;
    let mut bad_model = rig.launch_config("Invalid reviewer model.", "bad-model-branch");
    bad_model.reviewer.model = "   ".to_owned();
    let err = CrewRunner::start_and_run(&rig.ctx, bad_model)
        .await
        .expect_err("blank reviewer model must fail");
    assert!(matches!(err, CrewRunnerError::Protocol(_)), "got {err:?}");

    let mut bad_slot = rig.launch_config("Invalid slot id.", "bad-slot-branch");
    bad_slot.orchestrator.slot_id = RosterSlotId::new("../escape".to_owned());
    let err = CrewRunner::start_and_run(&rig.ctx, bad_slot)
        .await
        .expect_err("path-traversal slot id must fail");
    assert!(matches!(err, CrewRunnerError::Folder(_)), "got {err:?}");

    let mut duplicate_slot = rig.launch_config("Duplicate slot id.", "dup-slot-branch");
    duplicate_slot.reviewer.slot_id = duplicate_slot.builder.slot_id.clone();
    let err = CrewRunner::start_and_run(&rig.ctx, duplicate_slot)
        .await
        .expect_err("duplicate slot ids must fail");
    assert!(matches!(err, CrewRunnerError::Protocol(_)), "got {err:?}");

    let workspace_id = rig.workspace_id.clone();
    let (runs, worktrees) = rig
        .ctx
        .store
        .call(move |store| {
            Ok::<_, kratos_store::StoreError>((
                store.list_crew_runs(&workspace_id)?,
                store.kratos_worktrees()?,
            ))
        })
        .await
        .unwrap();
    assert!(runs.is_empty(), "left stray crew runs: {runs:?}");
    assert!(worktrees.is_empty(), "left stray worktrees: {worktrees:?}");
    assert!(
        !rig.kratos_home.join("crews").exists(),
        "left stray run folder"
    );
    rig.stop().await;
}

#[tokio::test]
async fn orchestrator_plan_edits_record_new_plan_versions() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config("Update plan across rounds.", "plan-versions");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let orch_id = orch_launch.thread_id();
    let (run_id, _) = rig.role_of(&orch_id).await;
    let plan_path = rig
        .kratos_home
        .join("crews")
        .join(run_id.as_str())
        .join("plan.md");
    let mut orch_seen = HashSet::new();
    let (u1, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    fs::write(&plan_path, "# Plan v1\n").unwrap();
    rig.call_crew_tool(
        &orch_id,
        "set_contract",
        json!({ "test_command": pass_command() }),
    )
    .await;
    rig.call_crew_tool(
        &orch_id,
        "dispatch_builder",
        json!({ "instructions": "Round 1." }),
    )
    .await;
    emit_init(&orch_launch).await;
    emit_accept_and_finish(&orch_launch, &u1).await;

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    rig.call_crew_tool(&builder_id, "ready", json!({ "summary": "R1" }))
        .await;
    emit_init(&builder_launch).await;
    emit_accept_and_finish(&builder_launch, &b1).await;

    let rev_launch = rig.wait_launch(2, &mut run_task).await;
    let rev_id = rev_launch.thread_id();
    let mut rev_seen = HashSet::new();
    let (r1, _) = next_user_message(&rev_launch, &mut rev_seen).await;
    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Revise plan", "findings": [] }),
    )
    .await;
    emit_init(&rev_launch).await;
    emit_accept_and_finish(&rev_launch, &r1).await;

    let (u2, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    fs::write(&plan_path, "# Plan v2\n").unwrap();
    rig.call_crew_tool(&orch_id, "send_back", json!({ "feedback": "Follow v2." }))
        .await;
    emit_accept_and_finish(&orch_launch, &u2).await;

    let (b2, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    rig.call_crew_tool(&builder_id, "ready", json!({ "summary": "R2" }))
        .await;
    emit_accept_and_finish(&builder_launch, &b2).await;

    let (r2, _) = next_user_message(&rev_launch, &mut rev_seen).await;
    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Good", "findings": [] }),
    )
    .await;
    emit_accept_and_finish(&rev_launch, &r2).await;

    let (u3, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    rig.call_crew_tool(&orch_id, "declare_done", json!({ "summary": "Done" }))
        .await;
    emit_accept_and_finish(&orch_launch, &u3).await;

    let result = run_task.await.unwrap().unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));
    let versions = rig
        .ctx
        .store
        .call(move |store| store.plan_versions(&run_id))
        .await
        .unwrap();
    let contents: Vec<&str> = versions.iter().map(|v| v.markdown.as_str()).collect();
    assert_eq!(contents, vec!["# Plan v1\n", "# Plan v2\n"]);
    rig.stop().await;
}

#[tokio::test]
async fn codex_roles_under_ask_me_access_own_folders_and_plan_without_widening_kratos_home() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config =
        rig.codex_launch_config("Codex sandboxed run.", "codex-sandbox", Permission::AskMe);
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch = rig.wait_codex_role(CrewRole::Orchestrator).await;
    let orch_copy = rig
        .kratos_home
        .join("crew-copies")
        .join(orch.run_id.as_str())
        .join("orchestrator");
    let run_dir = rig.kratos_home.join("crews").join(orch.run_id.as_str());
    let plan_path = run_dir.join("plan.md");
    let kratos_deny = format!("{}=\"deny\"", toml_path(&rig.kratos_home));
    for profile in ["kratos-ask", "kratos-approve"] {
        let table = orch.filesystem_table(profile).await;
        assert!(table.contains(&kratos_deny), "{profile}: {table}");
        assert!(
            table.contains(&format!("{}=\"write\"", toml_path(&orch_copy))),
            "{profile}: {table}"
        );
        assert!(
            table.contains(&format!("{}=\"write\"", toml_path(&run_dir))),
            "{profile}: {table}"
        );
        assert!(
            !table.contains(&format!("{}=\"write\"", toml_path(&plan_path))),
            "{profile}: {table}"
        );
        assert!(
            !table.contains(r#"":workspace_roots"="write""#),
            "{profile}: {table}"
        );
    }

    let mut orch_events = rig
        .ctx
        .hub
        .follow(orch.thread_id.clone(), Seq::BEFORE_FIRST)
        .await
        .unwrap();
    orch.wait_turn_start(0).await;
    orch.settle_turn("orch-turn-1").await;
    wait_for_crew_event(&mut orch_events, |body| {
        matches!(body, ThreadEventBody::TurnStarted { .. }).then_some(())
    })
    .await;
    orch.emit(
        "item/started",
        json!({
            "threadId": orch.native_id,
            "turnId": "orch-turn-1",
            "startedAtMs": 0,
            "item": {
                "type": "fileChange",
                "id": "fc-plan",
                "status": "inProgress",
                "changes": [{ "path": plan_path, "kind": { "type": "update", "move_path": null }, "diff": "# Plan\n" }]
            }
        }),
    )
    .await;
    orch.ask(
        "plan-ask",
        "item/fileChange/requestApproval",
        json!({
            "threadId": orch.native_id,
            "turnId": "orch-turn-1",
            "itemId": "fc-plan",
            "startedAtMs": 0
        }),
    )
    .await;
    let plan_answer = orch.wait_answer("plan-ask").await;
    assert_eq!(plan_answer["result"], json!({ "decision": "accept" }));

    let orch_history = {
        let lookup = orch.thread_id.clone();
        rig.ctx
            .store
            .call(move |store| store.events_after(&lookup, Seq::BEFORE_FIRST, 100))
            .await
            .unwrap()
    };
    assert!(
        orch_history
            .iter()
            .all(|ev| !matches!(ev.event, ThreadEventBody::ApprovalRequested { .. })),
        "orchestrator plan edit must not ask: {orch_history:?}"
    );

    fs::write(&plan_path, "# Plan\nUpdate app.txt.\n").unwrap();
    rig.call_crew_tool(
        &orch.thread_id,
        "set_contract",
        json!({ "test_command": pass_command() }),
    )
    .await;
    rig.call_crew_tool(
        &orch.thread_id,
        "dispatch_builder",
        json!({ "instructions": "Update app.txt." }),
    )
    .await;
    orch.complete_turn("orch-turn-1").await;

    let builder = rig.wait_codex_role(CrewRole::Builder).await;
    let build_dir = builder_build_dir(
        &rig.kratos_home,
        &builder.run_id,
        &RosterSlotId::new("builder".to_owned()),
    );
    assert_eq!(
        builder.thread_start["config"]["shell_environment_policy"]["set"]["CARGO_TARGET_DIR"],
        json!(build_dir.to_string_lossy())
    );
    for profile in ["kratos-ask", "kratos-approve"] {
        let table = builder.filesystem_table(profile).await;
        assert!(table.contains(&kratos_deny), "{profile}: {table}");
        assert!(
            table.contains(r#"":workspace_roots"="write""#),
            "{profile}: {table}"
        );
        assert!(
            table.contains(&format!("{}=\"write\"", toml_path(&build_dir))),
            "{profile}: {table}"
        );
        assert!(
            !table.contains(&format!("{}=\"write\"", toml_path(&run_dir))),
            "{profile}: {table}"
        );
        assert!(
            !table.contains(&format!("{}=\"read\"", toml_path(&plan_path))),
            "{profile}: {table}"
        );
    }
    builder.wait_turn_start(0).await;
    builder.settle_turn("builder-turn-1").await;
    rig.call_crew_tool(&builder.thread_id, "ready", json!({ "summary": "Built" }))
        .await;
    builder.complete_turn("builder-turn-1").await;

    let reviewer = rig.wait_codex_role(CrewRole::Reviewer).await;
    let rev_copy = rig
        .kratos_home
        .join("crew-copies")
        .join(reviewer.run_id.as_str())
        .join("reviewer");
    for profile in ["kratos-ask", "kratos-approve"] {
        let table = reviewer.filesystem_table(profile).await;
        assert!(table.contains(&kratos_deny), "{profile}: {table}");
        assert!(
            table.contains(&format!("{}=\"write\"", toml_path(&rev_copy))),
            "{profile}: {table}"
        );
        assert!(
            !table.contains(&format!("{}=\"write\"", toml_path(&run_dir))),
            "{profile}: {table}"
        );
        assert!(
            !table.contains(&format!("{}=\"read\"", toml_path(&rev_copy))),
            "{profile}: {table}"
        );
        assert!(
            !table.contains(&format!("{}=\"read\"", toml_path(&plan_path))),
            "{profile}: {table}"
        );
        assert!(
            !table.contains(r#"":workspace_roots"="write""#),
            "{profile}: {table}"
        );
    }
    reviewer.wait_turn_start(0).await;
    reviewer.settle_turn("reviewer-turn-1").await;
    rig.call_crew_tool(
        &reviewer.thread_id,
        "submit_review",
        json!({ "summary": "Clean", "findings": [] }),
    )
    .await;
    reviewer.complete_turn("reviewer-turn-1").await;

    orch.wait_turn_start(0).await;
    orch.settle_turn("orch-turn-2").await;
    rig.call_crew_tool(
        &orch.thread_id,
        "declare_done",
        json!({ "summary": "Done" }),
    )
    .await;
    orch.complete_turn("orch-turn-2").await;

    let result = tokio::time::timeout(Duration::from_secs(10), &mut run_task)
        .await
        .expect("codex crew should finish")
        .unwrap()
        .unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));
    rig.stop().await;
}

#[tokio::test]
async fn a_role_question_records_waiting_emits_crew_event_and_resumes_when_answered_or_closed() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config("Ask user a question.", "role-question");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let mut orch_seen = HashSet::new();
    let (run_id, orch_id) =
        write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, pass_command(), true).await;
    let mut crew_events = rig
        .ctx
        .hub
        .follow(orch_id.clone(), Seq::BEFORE_FIRST)
        .await
        .unwrap();

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    let mut builder_events = rig
        .ctx
        .hub
        .follow(builder_id.clone(), Seq::BEFORE_FIRST)
        .await
        .unwrap();
    emit_init(&builder_launch).await;
    emit_accept(&builder_launch, &b1).await;
    wait_for_crew_event(&mut builder_events, |body| {
        matches!(body, ThreadEventBody::TurnStarted { .. }).then_some(())
    })
    .await;

    let questions = json!([{
        "question": "Which format?",
        "header": "Format",
        "options": [{ "label": "JSON", "description": "Structured" }],
        "multiSelect": false
    }]);
    fake_rpc(
        builder_launch.port,
        "test/ask",
        json!({
            "requestId": "question-1",
            "request": {
                "subtype": "can_use_tool",
                "tool_name": "AskUserQuestion",
                "input": { "questions": questions },
                "tool_use_id": "question-1"
            }
        }),
    )
    .await
    .unwrap();

    let q1_id = wait_for_question_id(&rig, &run_id).await;
    let asked_event = wait_for_crew_event(&mut crew_events, |body| match body {
        ThreadEventBody::CrewQuestionAsked {
            role,
            thread_id,
            question,
            ..
        } if *role == CrewRole::Builder && *thread_id == builder_id && question.id == q1_id => {
            Some(question.id.clone())
        }
        _ => None,
    })
    .await;
    assert_eq!(asked_event, q1_id);

    let answers =
        std::collections::BTreeMap::from([("Which format?".to_owned(), vec!["JSON".to_owned()])]);
    answer_question_http(&rig, &q1_id, answers).await;
    let answer = wait_for_control_response(builder_launch.port, "question-1").await;
    assert_eq!(answer["behavior"], "allow");
    assert_eq!(answer["updatedInput"]["answers"]["Which format?"], "JSON");

    let resolved_q1 = wait_for_crew_event(&mut crew_events, |body| match body {
        ThreadEventBody::CrewQuestionResolved {
            question_id: id, ..
        } if *id == q1_id => Some(id.clone()),
        _ => None,
    })
    .await;
    assert_eq!(resolved_q1, q1_id);

    fake_rpc(
        builder_launch.port,
        "test/ask",
        json!({
            "requestId": "question-2",
            "request": {
                "subtype": "can_use_tool",
                "tool_name": "AskUserQuestion",
                "input": { "questions": questions },
                "tool_use_id": "question-2"
            }
        }),
    )
    .await
    .unwrap();
    let q2_id = wait_for_question_id(&rig, &run_id).await;
    fake_rpc(
        builder_launch.port,
        "test/emit",
        json!({
            "message": {
                "type": "control_cancel_request",
                "request_id": "question-2"
            }
        }),
    )
    .await
    .unwrap();
    let resolved_q2 = wait_for_crew_event(&mut crew_events, |body| match body {
        ThreadEventBody::CrewQuestionResolved {
            question_id: id, ..
        } if *id == q2_id => Some(id.clone()),
        _ => None,
    })
    .await;
    assert_eq!(resolved_q2, q2_id);

    let lookup = run_id.clone();
    let after_q2 = rig
        .ctx
        .store
        .call(move |store| store.crew_run(&lookup))
        .await
        .unwrap();
    assert!(matches!(
        after_q2.run.state,
        RunState::NoPrYet(CrewWork::InPhase(Phase::Building { parts, .. }))
            if matches!(parts.head().state, PartState::BuilderWorking(AgentState::Running))
    ));

    rig.call_crew_tool(
        &builder_id,
        "ready",
        json!({ "summary": "Built after questions" }),
    )
    .await;
    emit_finish(&builder_launch, &b1).await;

    let rev_launch = rig.wait_launch(2, &mut run_task).await;
    let rev_id = rev_launch.thread_id();
    let mut rev_seen = HashSet::new();
    let (r1, _) = next_user_message(&rev_launch, &mut rev_seen).await;
    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Looks good", "findings": [] }),
    )
    .await;
    emit_init(&rev_launch).await;
    emit_accept_and_finish(&rev_launch, &r1).await;

    let (u2, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    rig.call_crew_tool(&orch_id, "declare_done", json!({ "summary": "Done" }))
        .await;
    emit_accept_and_finish(&orch_launch, &u2).await;

    let result = run_task.await.unwrap().unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));
    rig.stop().await;
}

#[tokio::test]
async fn a_codex_role_approval_records_waiting_emits_crew_event_and_resumes_when_answered() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.codex_launch_config(
        "Ask before running command.",
        "codex-approval",
        Permission::AskMe,
    );
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch = rig.wait_codex_role(CrewRole::Orchestrator).await;
    let plan_path = rig
        .kratos_home
        .join("crews")
        .join(orch.run_id.as_str())
        .join("plan.md");
    let mut crew_events = rig
        .ctx
        .hub
        .follow(orch.thread_id.clone(), Seq::BEFORE_FIRST)
        .await
        .unwrap();
    orch.wait_turn_start(0).await;
    orch.settle_turn("orch-turn-1").await;
    fs::write(&plan_path, "# Plan\nRun cargo test.\n").unwrap();
    rig.call_crew_tool(
        &orch.thread_id,
        "set_contract",
        json!({ "test_command": pass_command() }),
    )
    .await;
    rig.call_crew_tool(
        &orch.thread_id,
        "dispatch_builder",
        json!({ "instructions": "Run cargo test and finish." }),
    )
    .await;
    orch.complete_turn("orch-turn-1").await;

    let builder = rig.wait_codex_role(CrewRole::Builder).await;
    let mut builder_events = rig
        .ctx
        .hub
        .follow(builder.thread_id.clone(), Seq::BEFORE_FIRST)
        .await
        .unwrap();
    builder.wait_turn_start(0).await;
    builder.settle_turn("builder-turn-1").await;
    wait_for_crew_event(&mut builder_events, |body| {
        matches!(body, ThreadEventBody::TurnStarted { .. }).then_some(())
    })
    .await;

    builder
        .ask(
            "cmd-1",
            "item/commandExecution/requestApproval",
            json!({
                "threadId": builder.native_id,
                "turnId": "builder-turn-1",
                "itemId": "item-cmd-1",
                "startedAtMs": 0,
                "command": "cargo test",
                "cwd": find_builder_worktree(&rig.ctx.store, &builder.thread_id).await
            }),
        )
        .await;

    let approval_id = wait_for_approval_id(&rig, &orch.run_id).await;
    let requested_id = wait_for_crew_event(&mut crew_events, |body| match body {
        ThreadEventBody::CrewApprovalRequested {
            role,
            thread_id,
            approval,
            ..
        } if *role == CrewRole::Builder
            && *thread_id == builder.thread_id
            && approval.id == approval_id =>
        {
            Some(approval.id.clone())
        }
        _ => None,
    })
    .await;
    assert_eq!(requested_id, approval_id);

    decide_approval_http(&rig, &approval_id, ApprovalDecision::Accept).await;
    let answer = builder.wait_answer("cmd-1").await;
    assert_eq!(answer["result"], json!({ "decision": "accept" }));

    let resolved_id = wait_for_crew_event(&mut crew_events, |body| match body {
        ThreadEventBody::CrewApprovalResolved {
            approval_id: id, ..
        } if *id == approval_id => Some(id.clone()),
        _ => None,
    })
    .await;
    assert_eq!(resolved_id, approval_id);

    let lookup = orch.run_id.clone();
    let resumed = rig
        .ctx
        .store
        .call(move |store| store.crew_run(&lookup))
        .await
        .unwrap();
    assert!(matches!(
        resumed.run.state,
        RunState::NoPrYet(CrewWork::InPhase(Phase::Building { parts, .. }))
            if matches!(parts.head().state, PartState::BuilderWorking(AgentState::Running))
    ));

    rig.call_crew_tool(
        &builder.thread_id,
        "ready",
        json!({ "summary": "Built after codex approval" }),
    )
    .await;
    builder.complete_turn("builder-turn-1").await;

    let reviewer = rig.wait_codex_role(CrewRole::Reviewer).await;
    reviewer.wait_turn_start(0).await;
    reviewer.settle_turn("reviewer-turn-1").await;
    rig.call_crew_tool(
        &reviewer.thread_id,
        "submit_review",
        json!({ "summary": "Clean", "findings": [] }),
    )
    .await;
    reviewer.complete_turn("reviewer-turn-1").await;

    orch.wait_turn_start(0).await;
    orch.settle_turn("orch-turn-2").await;
    rig.call_crew_tool(
        &orch.thread_id,
        "declare_done",
        json!({ "summary": "Done" }),
    )
    .await;
    orch.complete_turn("orch-turn-2").await;

    let result = tokio::time::timeout(Duration::from_secs(10), &mut run_task)
        .await
        .expect("codex crew should finish after approval")
        .unwrap()
        .unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));
    rig.stop().await;
}

#[tokio::test]
async fn runner_error_records_run_stopped_feed_entry_with_error_reason() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config("Fail builder turn.", "runner-error-feed");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let mut orch_seen = HashSet::new();
    let (run_id, _) =
        write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, pass_command(), true).await;

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    emit_init(&builder_launch).await;
    emit_accept(&builder_launch, &b1).await;
    fake_rpc(
        builder_launch.port,
        "test/emit",
        json!({
            "message": {
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": true,
                "errors": ["builder crashed"],
                "user_message_uuids": [b1]
            }
        }),
    )
    .await
    .unwrap();

    let err = run_task.await.unwrap().unwrap_err();
    assert!(
        matches!(err, CrewRunnerError::TurnFailed(_)),
        "expected TurnFailed, got {err:?}"
    );

    let lookup_run = run_id.clone();
    let (stored, feed) = rig
        .ctx
        .store
        .call(move |store| {
            Ok::<_, kratos_store::StoreError>((
                store.crew_run(&lookup_run)?,
                store.crew_feed(&lookup_run)?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(
        stored.run.state,
        RunState::Ended {
            ended_in: PhaseSnapshot::Building(Round::FIRST),
            reason: EndReason::StoppedOnError,
        }
    );
    let stopped = feed
        .iter()
        .find(|entry| entry.kind == CrewFeedKind::RunStopped)
        .expect("expected run_stopped feed entry with error reason");
    assert_eq!(stopped.role, CrewRole::Builder);
    assert_eq!(stopped.slot_id.as_str(), "builder");
    assert!(
        stopped.summary.contains("builder crashed"),
        "expected error text in summary, got {:?}",
        stopped.summary
    );
    rig.stop().await;
}

async fn wait_for_writing_plan_approval_id(
    rig: &TestRig,
    run_id: &CrewRunId,
) -> kratos_protocol::ApprovalId {
    tokio::time::timeout(
        Duration::from_secs(10),
        poll_until(|| async {
            let lookup = run_id.clone();
            let stored = rig
                .ctx
                .store
                .call(move |store| store.crew_run(&lookup))
                .await
                .map_err(|e| e.to_string())?;
            match stored.run.state {
                RunState::NoPrYet(CrewWork::InPhase(Phase::WritingPlan(
                    AgentState::WaitingForUser(pending),
                ))) => pending
                    .iter()
                    .find_map(|id| match id {
                        UserRequestId::Approval(id) => Some(id.clone()),
                        UserRequestId::Question(_) => None,
                    })
                    .ok_or_else(|| format!("expected approval in {pending:?}")),
                other => Err(format!(
                    "expected WritingPlan WaitingForUser, got {other:?}"
                )),
            }
        }),
    )
    .await
    .expect("runner should record orchestrator WaitingForUser")
}

#[tokio::test]
async fn orchestrator_approval_emits_only_one_decision_event_on_crew_thread() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config_with_permission(
        "Orchestrator approval should show once.",
        "orch-single-approval",
        Permission::AskMe,
    );
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let orch_id = orch_launch.thread_id();
    let (run_id, _) = rig.role_of(&orch_id).await;
    let mut orch_seen = HashSet::new();
    let (u1, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    let mut orch_events = rig
        .ctx
        .hub
        .follow(orch_id.clone(), Seq::BEFORE_FIRST)
        .await
        .unwrap();
    emit_init(&orch_launch).await;
    emit_accept(&orch_launch, &u1).await;
    wait_for_crew_event(&mut orch_events, |body| {
        matches!(body, ThreadEventBody::TurnStarted { .. }).then_some(())
    })
    .await;

    fake_rpc(
        orch_launch.port,
        "test/ask",
        json!({
            "requestId": "orch-write-1",
            "request": {
                "subtype": "can_use_tool",
                "tool_name": "Write",
                "input": { "file_path": "app.txt", "content": "nope\n" },
                "tool_use_id": "orch-write-1"
            }
        }),
    )
    .await
    .unwrap();

    let approval_id = wait_for_writing_plan_approval_id(&rig, &run_id).await;

    decide_approval_http(&rig, &approval_id, ApprovalDecision::Decline).await;
    let answer = wait_for_control_response(orch_launch.port, "orch-write-1").await;
    assert_eq!(answer["behavior"], "deny");

    let plan_path = rig
        .kratos_home
        .join("crews")
        .join(run_id.as_str())
        .join("plan.md");
    fs::write(&plan_path, "# Plan\nUpdate app.txt.\n").unwrap();
    rig.call_crew_tool(
        &orch_id,
        "set_contract",
        json!({ "test_command": pass_command() }),
    )
    .await;
    rig.call_crew_tool(
        &orch_id,
        "dispatch_builder",
        json!({ "instructions": "Update app.txt." }),
    )
    .await;
    emit_finish(&orch_launch, &u1).await;

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    rig.call_crew_tool(&builder_id, "ready", json!({ "summary": "Built" }))
        .await;
    emit_init(&builder_launch).await;
    emit_accept_and_finish(&builder_launch, &b1).await;

    let rev_launch = rig.wait_launch(2, &mut run_task).await;
    let rev_id = rev_launch.thread_id();
    let mut rev_seen = HashSet::new();
    let (r1, _) = next_user_message(&rev_launch, &mut rev_seen).await;
    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Clean", "findings": [] }),
    )
    .await;
    emit_init(&rev_launch).await;
    emit_accept_and_finish(&rev_launch, &r1).await;

    let (u2, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    rig.call_crew_tool(&orch_id, "declare_done", json!({ "summary": "Done" }))
        .await;
    emit_accept_and_finish(&orch_launch, &u2).await;

    let result = run_task.await.unwrap().unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));

    let lookup_orch = orch_id.clone();
    let lookup_run = run_id.clone();
    let (events, feed) = rig
        .ctx
        .store
        .call(move |store| {
            Ok::<_, kratos_store::StoreError>((
                store.events_after(&lookup_orch, Seq::BEFORE_FIRST, 1024 * 1024)?,
                store.crew_feed(&lookup_run)?,
            ))
        })
        .await
        .unwrap();
    let approval_requested_count = events
        .iter()
        .filter(|ev| matches!(&ev.event, ThreadEventBody::ApprovalRequested { approval } if approval.id == approval_id))
        .count();
    let crew_requested_count = events
        .iter()
        .filter(|ev| matches!(&ev.event, ThreadEventBody::CrewApprovalRequested { .. }))
        .count();
    let crew_resolved_count = events
        .iter()
        .filter(|ev| matches!(&ev.event, ThreadEventBody::CrewApprovalResolved { .. }))
        .count();
    assert_eq!(approval_requested_count, 1);
    assert_eq!(crew_requested_count, 0);
    assert_eq!(crew_resolved_count, 0);
    assert!(feed.iter().any(|entry| {
        entry.role == CrewRole::Orchestrator && entry.kind == CrewFeedKind::ApprovalRequested
    }));
    assert!(feed.iter().any(|entry| {
        entry.role == CrewRole::Orchestrator && entry.kind == CrewFeedKind::ApprovalResolved
    }));
    rig.stop().await;
}

#[tokio::test]
async fn send_back_at_round_limit_pauses_by_breaker_instead_of_stopping_on_error() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let mut config = rig.launch_config("Reach the 3-round limit.", "round-limit");
    config.rules.stop_early_when.clear();
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let mut orch_seen = HashSet::new();
    let (run_id, orch_id) =
        write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, pass_command(), true).await;

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let wt_path = find_builder_worktree(&rig.ctx.store, &builder_id).await;
    let mut builder_seen = HashSet::new();
    let mut rev_launch: Option<Launch> = None;
    let mut rev_seen = HashSet::new();

    for round in 1..=3 {
        let (b_msg, _) = next_user_message(&builder_launch, &mut builder_seen).await;
        fs::write(wt_path.join("app.txt"), format!("attempt-{round}\n")).unwrap();
        rig.call_crew_tool(
            &builder_id,
            "ready",
            json!({ "summary": format!("Round {round} work") }),
        )
        .await;
        if round == 1 {
            emit_init(&builder_launch).await;
        }
        emit_accept_and_finish(&builder_launch, &b_msg).await;

        let reviewer = match &rev_launch {
            Some(launch) => launch.clone(),
            None => {
                let launch = rig.wait_launch(2, &mut run_task).await;
                rev_launch = Some(launch.clone());
                launch
            }
        };
        let rev_id = reviewer.thread_id();
        let (r_msg, _) = next_user_message(&reviewer, &mut rev_seen).await;
        rig.call_crew_tool(
            &rev_id,
            "submit_review",
            json!({
                "summary": format!("Round {round} still has blocker"),
                "findings": [sample_finding(&format!("issue {round}"))]
            }),
        )
        .await;
        if round == 1 {
            emit_init(&reviewer).await;
        }
        emit_accept_and_finish(&reviewer, &r_msg).await;

        let (o_msg, _) = next_user_message(&orch_launch, &mut orch_seen).await;
        rig.call_crew_tool(
            &orch_id,
            "send_back",
            json!({ "feedback": format!("Fix round {round}") }),
        )
        .await;
        emit_accept_and_finish(&orch_launch, &o_msg).await;
    }

    let result = run_task.await.unwrap().unwrap();
    assert_eq!(
        result.run.run.state,
        RunState::NoPrYet(CrewWork::PausedByBreaker {
            paused_in: PhaseSnapshot::DecidingAfterReview(Round::new(3).unwrap()),
            trip: BreakerTrip::RoundLimitReached,
        })
    );
    let feed = rig
        .ctx
        .store
        .call(move |store| store.crew_feed(&run_id))
        .await
        .unwrap();
    assert!(
        feed.iter().any(|entry| {
            entry.role == CrewRole::Orchestrator && entry.kind == CrewFeedKind::BreakerTripped
        }),
        "expected breaker_tripped feed entry, got {feed:?}"
    );
    rig.stop().await;
}

async fn wait_for_builder_resumes_at(
    store: &StoreThread,
    run_id: &CrewRunId,
    expected_reset: &Timestamp,
) {
    tokio::time::timeout(
        Duration::from_secs(5),
        poll_until(|| {
            let lookup = run_id.clone();
            let store = store.clone();
            let expected_reset = expected_reset.clone();
            async move {
                let stored = store
                    .call(move |store| store.crew_run(&lookup))
                    .await
                    .map_err(|e| e.to_string())?;
                match stored.run.state {
                    RunState::NoPrYet(CrewWork::InPhase(Phase::Building { parts, .. }))
                        if matches!(
                            &parts.head().state,
                            PartState::BuilderWorking(AgentState::PausedForUsageLimit {
                                resume: UsageLimitResume::At(ts),
                            }) if *ts == expected_reset
                        ) =>
                    {
                        Ok(())
                    }
                    other => Err(format!("expected real reset time, got {other:?}")),
                }
            }
        }),
    )
    .await
    .expect("run state should carry the real reset timestamp");
}

async fn wait_for_builder_usage_limit_needs_you(
    store: &StoreThread,
    run_id: &CrewRunId,
    expected_id: &kratos_protocol::ContinuationId,
) {
    tokio::time::timeout(
        Duration::from_secs(5),
        poll_until(|| {
            let lookup = run_id.clone();
            let store = store.clone();
            let expected_id = expected_id.clone();
            async move {
                let stored = store
                    .call(move |store| store.crew_run(&lookup))
                    .await
                    .map_err(|e| e.to_string())?;
                match stored.run.state {
                    RunState::NoPrYet(CrewWork::InPhase(Phase::Building { parts, .. }))
                        if matches!(
                            &parts.head().state,
                            PartState::BuilderWorking(AgentState::PausedForUsageLimit {
                                resume: UsageLimitResume::NeedsYou(id),
                            }) if *id == expected_id
                        ) =>
                    {
                        Ok(())
                    }
                    other => Err(format!(
                        "expected PausedForUsageLimit::NeedsYou, got {other:?}"
                    )),
                }
            }
        }),
    )
    .await
    .expect("run state should record PausedForUsageLimit::NeedsYou for awaiting-user usage limit");
}

#[tokio::test]
async fn a_codex_usage_limit_updates_resumes_at_from_continuation_and_resumes() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.codex_launch_config(
        "Handle Codex usage limit.",
        "codex-usage-limit",
        Permission::FullAccess,
    );
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch = rig.wait_codex_role(CrewRole::Orchestrator).await;
    let run_id = orch.run_id.clone();
    let plan_path = rig
        .kratos_home
        .join("crews")
        .join(run_id.as_str())
        .join("plan.md");
    let mut crew_events = rig
        .ctx
        .hub
        .follow(orch.thread_id.clone(), Seq::BEFORE_FIRST)
        .await
        .unwrap();
    orch.wait_turn_start(0).await;
    orch.settle_turn("orch-turn-1").await;
    fs::write(&plan_path, "# Plan\nUpdate app.txt.\n").unwrap();
    rig.call_crew_tool(
        &orch.thread_id,
        "set_contract",
        json!({ "test_command": pass_command() }),
    )
    .await;
    rig.call_crew_tool(
        &orch.thread_id,
        "dispatch_builder",
        json!({ "instructions": "Update app.txt." }),
    )
    .await;
    orch.complete_turn("orch-turn-1").await;

    let builder = rig.wait_codex_role(CrewRole::Builder).await;
    let wt_path = find_builder_worktree(&rig.ctx.store, &builder.thread_id).await;
    let mut builder_events = rig
        .ctx
        .hub
        .follow(builder.thread_id.clone(), Seq::BEFORE_FIRST)
        .await
        .unwrap();
    builder.wait_turn_start(0).await;
    builder.settle_turn("builder-turn-1").await;
    wait_for_crew_event(&mut builder_events, |body| {
        matches!(body, ThreadEventBody::TurnStarted { .. }).then_some(())
    })
    .await;

    let spent = json!({
        "accountId": "account-1",
        "ordinaryUsageAllowed": false,
        "rateLimits": {
            "limitId": "codex",
            "planType": "plus",
            "primary": { "usedPercent": 100, "windowDurationMins": 300, "resetsAt": RESET }
        }
    });
    for port in [orch.port, builder.port] {
        fake_rpc(port, "test/rateLimits", spent.clone())
            .await
            .unwrap();
    }
    builder
        .emit(
            "turn/completed",
            json!({
                "threadId": builder.native_id,
                "turn": {
                    "id": "builder-turn-1",
                    "items": [],
                    "status": "failed",
                    "error": {
                        "message": "You've hit your usage limit.",
                        "codexErrorInfo": "usageLimitExceeded"
                    }
                }
            }),
        )
        .await;

    let expected_reset = Timestamp::at(at(RESET)).unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_crew_event(&mut crew_events, |body| match body {
            ThreadEventBody::CrewContinuationChanged {
                role,
                thread_id,
                continuation,
                ..
            } if *role == CrewRole::Builder
                && *thread_id == builder.thread_id
                && continuation.state == ContinuationState::Scheduled
                && continuation.resets_at.as_ref() == Some(&expected_reset) =>
            {
                Some(())
            }
            _ => None,
        }),
    )
    .await
    .expect("runner should surface scheduled continuation with real reset time");

    wait_for_builder_resumes_at(&rig.ctx.store, &run_id, &expected_reset).await;

    rig.clock.wait_for_wake_up_at(at(RESET)).await;
    let free = json!({
        "accountId": "account-1",
        "ordinaryUsageAllowed": true,
        "rateLimits": {
            "limitId": "codex",
            "planType": "plus",
            "primary": { "usedPercent": 0, "windowDurationMins": 300, "resetsAt": RESET + 5 * HOUR }
        }
    });
    for port in [orch.port, builder.port] {
        fake_rpc(port, "test/rateLimits", free.clone())
            .await
            .unwrap();
    }
    rig.clock.advance_to(at(RESET + 1));

    builder.wait_turn_start(0).await;
    builder.settle_turn("builder-turn-2").await;
    fs::write(wt_path.join("app.txt"), "codex-resumed\n").unwrap();
    rig.call_crew_tool(
        &builder.thread_id,
        "ready",
        json!({ "summary": "Built after codex limit" }),
    )
    .await;
    builder.complete_turn("builder-turn-2").await;

    let reviewer = rig.wait_codex_role(CrewRole::Reviewer).await;
    reviewer.wait_turn_start(0).await;
    reviewer.settle_turn("reviewer-turn-1").await;
    rig.call_crew_tool(
        &reviewer.thread_id,
        "submit_review",
        json!({ "summary": "Clean", "findings": [] }),
    )
    .await;
    reviewer.complete_turn("reviewer-turn-1").await;

    orch.wait_turn_start(0).await;
    orch.settle_turn("orch-turn-2").await;
    rig.call_crew_tool(
        &orch.thread_id,
        "declare_done",
        json!({ "summary": "Done" }),
    )
    .await;
    orch.complete_turn("orch-turn-2").await;

    let result = tokio::time::timeout(Duration::from_secs(10), &mut run_task)
        .await
        .expect("codex crew should finish after limit")
        .unwrap()
        .unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));
    rig.stop().await;
}

#[tokio::test]
async fn an_awaiting_user_usage_limit_surfaces_on_crew_thread_and_resumes_when_scheduled() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config("Weekly limit test.", "weekly-limit");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let mut orch_seen = HashSet::new();
    let (run_id, orch_id) =
        write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, pass_command(), true).await;
    let mut crew_events = rig
        .ctx
        .hub
        .follow(orch_id.clone(), Seq::BEFORE_FIRST)
        .await
        .unwrap();

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let wt_path = find_builder_worktree(&rig.ctx.store, &builder_id).await;
    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    emit_init(&builder_launch).await;
    let session = builder_launch.session_id();
    let weekly_reset = RESET + 24 * HOUR;
    fake_rpc(
        builder_launch.port,
        "test/usage",
        json!({
            "fiveHour": { "utilization": 10, "resetsAt": measured(RESET) },
            "sevenDay": { "utilization": 100, "resetsAt": measured(weekly_reset) }
        }),
    )
    .await
    .unwrap();
    fake_rpc(
        builder_launch.port,
        "test/emit",
        json!({
            "message": {
                "type": "user",
                "isReplay": true,
                "uuid": b1,
                "session_id": session,
                "message": { "role": "user", "content": "" }
            }
        }),
    )
    .await
    .unwrap();
    fake_rpc(
        builder_launch.port,
        "test/emit",
        json!({
            "message": {
                "type": "rate_limit_event",
                "uuid": "00000000-0000-4000-8000-0000000000e2",
                "session_id": session,
                "rate_limit_info": {
                    "status": "rejected",
                    "rateLimitType": "seven_day",
                    "resetsAt": weekly_reset
                }
            }
        }),
    )
    .await
    .unwrap();
    fake_rpc(
        builder_launch.port,
        "test/emit",
        json!({
            "message": {
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": true,
                "errors": ["Weekly limit reached"],
                "user_message_uuids": [b1]
            }
        }),
    )
    .await
    .unwrap();

    let continuation_id = tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_crew_event(&mut crew_events, |body| match body {
            ThreadEventBody::CrewContinuationChanged {
                role,
                thread_id,
                continuation,
                ..
            } if *role == CrewRole::Builder
                && *thread_id == builder_id
                && matches!(continuation.state, ContinuationState::AwaitingUser { .. }) =>
            {
                Some(continuation.id.clone())
            }
            _ => None,
        }),
    )
    .await
    .expect("awaiting-user continuation must surface on the crew thread");

    wait_for_builder_usage_limit_needs_you(&rig.ctx.store, &run_id, &continuation_id).await;

    let status = {
        let client = rig.client.clone();
        let id = continuation_id.clone();
        tokio::task::spawn_blocking(move || {
            client
                .post(&routes::continuation_schedule(&id), &json!({}))
                .unwrap()
                .status
        })
        .await
        .unwrap()
    };
    assert_eq!(status, 200);

    rig.clock.wait_for_wake_up_at(at(weekly_reset)).await;
    fake_rpc(
        builder_launch.port,
        "test/usage",
        json!({
            "fiveHour": { "utilization": 0, "resetsAt": measured(weekly_reset + 5 * HOUR) },
            "sevenDay": { "utilization": 0, "resetsAt": measured(weekly_reset + 100 * HOUR) }
        }),
    )
    .await
    .unwrap();
    rig.clock.advance_to(at(weekly_reset + 1));

    let (b2, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    fs::write(wt_path.join("app.txt"), "weekly-resumed\n").unwrap();
    rig.call_crew_tool(
        &builder_id,
        "ready",
        json!({ "summary": "Done after weekly wait" }),
    )
    .await;
    emit_accept_and_finish(&builder_launch, &b2).await;

    let rev_launch = rig.wait_launch(2, &mut run_task).await;
    let rev_id = rev_launch.thread_id();
    let mut rev_seen = HashSet::new();
    let (r1, _) = next_user_message(&rev_launch, &mut rev_seen).await;
    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Clean", "findings": [] }),
    )
    .await;
    emit_init(&rev_launch).await;
    emit_accept_and_finish(&rev_launch, &r1).await;

    let (u2, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    rig.call_crew_tool(&orch_id, "declare_done", json!({ "summary": "Done" }))
        .await;
    emit_accept_and_finish(&orch_launch, &u2).await;

    let result = run_task.await.unwrap().unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));
    rig.stop().await;
}

async fn put_settings_http(rig: &TestRig, thread_id: &ThreadId, body: Value) -> u16 {
    let client = rig.client.clone();
    let target = thread_id.clone();
    tokio::task::spawn_blocking(move || {
        client
            .put(&routes::thread_settings(&target), &body)
            .unwrap()
            .status
    })
    .await
    .unwrap()
}

async fn handoff_http(rig: &TestRig, thread_id: &ThreadId, body: Value) -> (u16, Value) {
    let client = rig.client.clone();
    let target = thread_id.clone();
    tokio::task::spawn_blocking(move || {
        let reply = client
            .post(&routes::thread_handoff(&target), &body)
            .unwrap();
        (reply.status, reply.body)
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn crew_role_model_and_effort_change_via_settings_route_applies_next_turn_and_informs_orchestrator()
 {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config("Change builder model via settings.", "settings-switch");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let mut orch_seen = HashSet::new();
    let (_, orch_id) =
        write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, pass_command(), true).await;

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let wt_path = find_builder_worktree(&rig.ctx.store, &builder_id).await;
    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    let transcript = kratos_claude_client::transcript_path(
        &rig.root.path().join("home"),
        &wt_path,
        builder_launch
            .session_id()
            .parse::<kratos_claude_client::SessionId>()
            .unwrap(),
    );
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(
        &transcript,
        format!("{}\n", json!({ "type": "user", "uuid": b1 })),
    )
    .unwrap();
    fs::write(wt_path.join("app.txt"), "r1-buggy\n").unwrap();
    rig.call_crew_tool(&builder_id, "ready", json!({ "summary": "R1" }))
        .await;
    emit_init(&builder_launch).await;
    emit_accept_and_finish(&builder_launch, &b1).await;

    let rev_launch = rig.wait_launch(2, &mut run_task).await;
    let rev_id = rev_launch.thread_id();
    let mut rev_seen = HashSet::new();
    let (r1, _) = next_user_message(&rev_launch, &mut rev_seen).await;

    let refused = put_settings_http(
        &rig,
        &builder_id,
        json!({
            "model": "claude-opus-4-6",
            "permission": "askMe",
            "planMode": false,
            "contextLimitTokens": null,
            "effort": "high"
        }),
    )
    .await;
    assert_eq!(refused, 409);

    let updated = put_settings_http(
        &rig,
        &builder_id,
        json!({
            "model": "claude-opus-4-6",
            "permission": "fullAccess",
            "planMode": false,
            "contextLimitTokens": null,
            "effort": "high"
        }),
    )
    .await;
    assert_eq!(updated, 200);

    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Fix F1", "findings": [sample_finding("bug")] }),
    )
    .await;
    emit_init(&rev_launch).await;
    emit_accept_and_finish(&rev_launch, &r1).await;

    let (u2, u2_text) = next_user_message(&orch_launch, &mut orch_seen).await;
    assert!(u2_text.contains("claude-opus-4-6"), "{u2_text}");
    assert!(u2_text.contains("high"), "{u2_text}");
    rig.call_crew_tool(&orch_id, "send_back", json!({ "feedback": "Fix F1" }))
        .await;
    emit_accept_and_finish(&orch_launch, &u2).await;

    let builder_relaunch = rig.wait_launch(3, &mut run_task).await;
    assert_eq!(builder_relaunch.thread_id(), builder_id);
    assert!(
        builder_relaunch.has("--model=claude-opus-4-6"),
        "{:?}",
        builder_relaunch.arguments
    );
    assert!(
        builder_relaunch.has("--effort=high"),
        "{:?}",
        builder_relaunch.arguments
    );
    let mut builder_r2_seen = HashSet::new();
    let (b2, _) = next_user_message(&builder_relaunch, &mut builder_r2_seen).await;
    fs::write(wt_path.join("app.txt"), "r2-fixed\n").unwrap();
    rig.call_crew_tool(&builder_id, "ready", json!({ "summary": "R2" }))
        .await;
    emit_init(&builder_relaunch).await;
    emit_accept_and_finish(&builder_relaunch, &b2).await;

    let (r2, _) = next_user_message(&rev_launch, &mut rev_seen).await;
    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Resolved", "findings": [], "resolved_finding_ids": ["F1"] }),
    )
    .await;
    emit_accept_and_finish(&rev_launch, &r2).await;

    let (u3, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    rig.call_crew_tool(&orch_id, "declare_done", json!({ "summary": "Done" }))
        .await;
    emit_accept_and_finish(&orch_launch, &u3).await;

    let result = run_task.await.unwrap().unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));
    rig.stop().await;
}

#[tokio::test]
async fn crew_role_handoff_switches_provider_between_turns_and_informs_orchestrator() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config("Hand builder off to Codex.", "handoff-switch");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let mut orch_seen = HashSet::new();
    let (_, orch_id) =
        write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, pass_command(), true).await;

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let wt_path = find_builder_worktree(&rig.ctx.store, &builder_id).await;
    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    let transcript = kratos_claude_client::transcript_path(
        &rig.root.path().join("home"),
        &wt_path,
        builder_launch
            .session_id()
            .parse::<kratos_claude_client::SessionId>()
            .unwrap(),
    );
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(
        &transcript,
        format!("{}\n", json!({ "type": "user", "uuid": b1 })),
    )
    .unwrap();
    fs::write(wt_path.join("app.txt"), "r1-buggy\n").unwrap();
    rig.call_crew_tool(&builder_id, "ready", json!({ "summary": "R1" }))
        .await;
    emit_init(&builder_launch).await;
    emit_accept_and_finish(&builder_launch, &b1).await;

    let rev_launch = rig.wait_launch(2, &mut run_task).await;
    let rev_id = rev_launch.thread_id();
    let mut rev_seen = HashSet::new();
    let (r1, _) = next_user_message(&rev_launch, &mut rev_seen).await;

    let (status, body) = handoff_http(
        &rig,
        &builder_id,
        json!({ "provider": "codex", "model": "gpt-5.4" }),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Fix F1", "findings": [sample_finding("bug")] }),
    )
    .await;
    emit_init(&rev_launch).await;
    emit_accept_and_finish(&rev_launch, &r1).await;

    let (u2, u2_text) = next_user_message(&orch_launch, &mut orch_seen).await;
    assert!(u2_text.contains("codex"), "{u2_text}");
    assert!(u2_text.contains("gpt-5.4"), "{u2_text}");
    rig.call_crew_tool(&orch_id, "send_back", json!({ "feedback": "Fix F1" }))
        .await;
    emit_accept_and_finish(&orch_launch, &u2).await;

    let codex_builder = rig.wait_codex_role(CrewRole::Builder).await;
    assert_eq!(codex_builder.thread_id, builder_id);
    assert_eq!(codex_builder.thread_start["model"], json!("gpt-5.4"));
    codex_builder.wait_turn_start(0).await;
    codex_builder.settle_turn("codex-builder-r2").await;
    fs::write(wt_path.join("app.txt"), "r2-fixed\n").unwrap();
    rig.call_crew_tool(&builder_id, "ready", json!({ "summary": "R2 via Codex" }))
        .await;
    codex_builder.complete_turn("codex-builder-r2").await;

    let (r2, _) = next_user_message(&rev_launch, &mut rev_seen).await;
    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Resolved", "findings": [], "resolved_finding_ids": ["F1"] }),
    )
    .await;
    emit_accept_and_finish(&rev_launch, &r2).await;

    let (u3, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    rig.call_crew_tool(&orch_id, "declare_done", json!({ "summary": "Done" }))
        .await;
    emit_accept_and_finish(&orch_launch, &u3).await;

    let result = tokio::time::timeout(Duration::from_secs(10), &mut run_task)
        .await
        .expect("crew should finish after builder handoff")
        .unwrap()
        .unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));
    rig.stop().await;
}

#[tokio::test]
async fn crew_handoff_to_codex_is_undone_when_its_warning_cannot_be_saved() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config("Hand builder off to Codex.", "handoff-warning-fails");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let mut orch_seen = HashSet::new();
    write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, pass_command(), true).await;

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let wt_path = find_builder_worktree(&rig.ctx.store, &builder_id).await;
    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    fs::write(wt_path.join("app.txt"), "r1\n").unwrap();
    rig.call_crew_tool(&builder_id, "ready", json!({ "summary": "R1" }))
        .await;
    emit_init(&builder_launch).await;
    emit_accept_and_finish(&builder_launch, &b1).await;
    rig.wait_launch(2, &mut run_task).await;

    rusqlite::Connection::open(rig.kratos_home.join("kratos.db"))
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER fail_codex_warning BEFORE INSERT ON crew_feed
             WHEN NEW.kind = 'mcp_isolation_warning'
             BEGIN SELECT RAISE(ABORT, 'warning refused by test'); END",
        )
        .unwrap();
    let (status, body) = handoff_http(
        &rig,
        &builder_id,
        json!({ "provider": "codex", "model": "gpt-5.4" }),
    )
    .await;
    assert_ne!(status, 200, "{body}");

    let stored = rig
        .ctx
        .store
        .call(move |store| store.provider_thread(&builder_id))
        .await
        .unwrap();
    assert_eq!(stored.thread.provider, Provider::Claude);
    assert_eq!(stored.ended_sessions, 0);

    run_task.abort();
    let _ = run_task.await;
    rig.stop().await;
}

#[tokio::test]
async fn slash_branch_name_updates_stored_worktree_branch() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config("Use feat/greeting branch.", "feat/greeting");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let mut orch_seen = HashSet::new();
    let (_, orch_id) =
        write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, pass_command(), true).await;

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let wt_path = find_builder_worktree(&rig.ctx.store, &builder_id).await;
    assert_eq!(
        git(&wt_path, &["branch", "--show-current"]),
        "feat/greeting"
    );
    let lookup = builder_id.clone();
    let provider_thread = rig
        .ctx
        .store
        .call(move |store| store.provider_thread(&lookup))
        .await
        .unwrap();
    match provider_thread.place {
        kratos_protocol::Place::Worktree(worktree) => {
            assert_eq!(worktree.branch.as_deref(), Some("feat/greeting"));
        }
        other => panic!("expected worktree place, got {other:?}"),
    }

    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    rig.call_crew_tool(&builder_id, "ready", json!({ "summary": "Done" }))
        .await;
    emit_init(&builder_launch).await;
    emit_accept_and_finish(&builder_launch, &b1).await;

    let rev_launch = rig.wait_launch(2, &mut run_task).await;
    let rev_id = rev_launch.thread_id();
    let mut rev_seen = HashSet::new();
    let (r1, _) = next_user_message(&rev_launch, &mut rev_seen).await;
    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Clean", "findings": [] }),
    )
    .await;
    emit_init(&rev_launch).await;
    emit_accept_and_finish(&rev_launch, &r1).await;

    let (u2, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    rig.call_crew_tool(&orch_id, "declare_done", json!({ "summary": "Done" }))
        .await;
    emit_accept_and_finish(&orch_launch, &u2).await;

    let result = run_task.await.unwrap().unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));
    rig.stop().await;
}

fn replace_plan_with_link(plan_path: &Path, token_path: &Path) {
    let _ = fs::remove_file(plan_path);
    #[cfg(unix)]
    std::os::unix::fs::symlink(token_path, plan_path).unwrap();
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_file(token_path, plan_path).is_err() {
            let output = Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(plan_path)
                .arg(token_path.parent().unwrap())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "mklink /J failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

#[tokio::test]
async fn replacing_or_deleting_plan_does_not_leak_overwrite_or_crash_run() {
    for delete in [false, true] {
        let rig = TestRig::start(pass_command()).await;
        let token_path = rig.kratos_home.join("client-token");
        let secret_token = fs::read_to_string(&token_path).unwrap();
        let ctx = rig.ctx.clone();
        let branch = if delete { "plan-delete" } else { "plan-link" };
        let config = rig.launch_config("Keep plan safe.", branch);
        let mut run_task =
            tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

        let orch_launch = rig.wait_launch(0, &mut run_task).await;
        let mut orch_seen = HashSet::new();
        let (run_id, orch_id) =
            write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, pass_command(), true).await;
        let plan_path = rig
            .kratos_home
            .join("crews")
            .join(run_id.as_str())
            .join("plan.md");

        let builder_launch = rig.wait_launch(1, &mut run_task).await;
        let builder_id = builder_launch.thread_id();
        let wt_path = find_builder_worktree(&rig.ctx.store, &builder_id).await;
        let mut builder_seen = HashSet::new();
        let (b1, b1_text) = next_user_message(&builder_launch, &mut builder_seen).await;
        assert!(
            !b1_text.contains("Read the plan at"),
            "builder prompt must not point to plan.md: {b1_text}"
        );
        if delete {
            fs::remove_file(&plan_path).unwrap();
        } else {
            replace_plan_with_link(&plan_path, &token_path);
        }
        fs::write(wt_path.join("app.txt"), "done\n").unwrap();
        rig.call_crew_tool(&builder_id, "ready", json!({ "summary": "Done" }))
            .await;
        emit_init(&builder_launch).await;
        emit_accept_and_finish(&builder_launch, &b1).await;

        let rev_launch = rig.wait_launch(2, &mut run_task).await;
        let rev_id = rev_launch.thread_id();
        let mut rev_seen = HashSet::new();
        let (r1, r1_text) = next_user_message(&rev_launch, &mut rev_seen).await;
        assert!(!r1_text.contains(&secret_token), "{r1_text}");
        rig.call_crew_tool(
            &rev_id,
            "submit_review",
            json!({ "summary": "Clean", "findings": [] }),
        )
        .await;
        emit_init(&rev_launch).await;
        emit_accept_and_finish(&rev_launch, &r1).await;

        let (u2, _) = next_user_message(&orch_launch, &mut orch_seen).await;
        rig.call_crew_tool(&orch_id, "declare_done", json!({ "summary": "Done" }))
            .await;
        emit_accept_and_finish(&orch_launch, &u2).await;

        let result = run_task.await.unwrap().unwrap();
        assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));
        assert_eq!(fs::read_to_string(&token_path).unwrap(), secret_token);
        let versions = rig
            .ctx
            .store
            .call(move |store| store.plan_versions(&run_id))
            .await
            .unwrap();
        assert!(
            versions
                .iter()
                .all(|version| !version.markdown.contains(&secret_token))
        );
        rig.stop().await;
    }
}

#[tokio::test]
async fn crew_handoff_without_model_and_settings_without_effort_return_conflict() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config("Reject missing model or effort.", "missing-model-effort");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let mut orch_seen = HashSet::new();
    let (_, orch_id) =
        write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, pass_command(), true).await;

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    rig.call_crew_tool(&builder_id, "ready", json!({ "summary": "R1" }))
        .await;
    emit_init(&builder_launch).await;
    emit_accept_and_finish(&builder_launch, &b1).await;

    let rev_launch = rig.wait_launch(2, &mut run_task).await;
    let rev_id = rev_launch.thread_id();
    let mut rev_seen = HashSet::new();
    let (r1, _) = next_user_message(&rev_launch, &mut rev_seen).await;

    let effort_status = put_settings_http(
        &rig,
        &builder_id,
        json!({
            "model": "claude-sonnet-4-6",
            "permission": "fullAccess",
            "planMode": false,
            "contextLimitTokens": null,
            "effort": null
        }),
    )
    .await;
    assert_eq!(effort_status, 409);

    let (handoff_status, handoff_body) =
        handoff_http(&rig, &builder_id, json!({ "provider": "codex" })).await;
    assert_eq!(handoff_status, 409, "{handoff_body}");

    let (with_message, refusal) = handoff_http(
        &rig,
        &builder_id,
        json!({ "provider": "codex", "model": "gpt-6-luna",
                "input": [{ "type": "text", "text": "Also fix the docs." }] }),
    )
    .await;
    assert_eq!(with_message, 409, "{refusal}");
    assert!(
        refusal["error"].as_str().unwrap().contains("a model only"),
        "{refusal}"
    );

    let lookup = builder_id.clone();
    let stored = rig
        .ctx
        .store
        .call(move |store| store.provider_thread(&lookup))
        .await
        .unwrap();
    assert_eq!(stored.thread.provider, Provider::Claude);
    assert_eq!(
        stored.settings.model.as_ref().map(RequiredText::as_str),
        Some("claude-sonnet-4-6")
    );
    assert_eq!(stored.settings.effort, Some(Effort::Low));

    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Clean", "findings": [] }),
    )
    .await;
    emit_init(&rev_launch).await;
    emit_accept_and_finish(&rev_launch, &r1).await;

    let (u2, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    rig.call_crew_tool(&orch_id, "declare_done", json!({ "summary": "Done" }))
        .await;
    emit_accept_and_finish(&orch_launch, &u2).await;

    let result = run_task.await.unwrap().unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));
    rig.stop().await;
}

async fn wait_codex_turn_text(role: &CodexRoleHandle, index: usize) -> String {
    role.wait_turn_start(index).await;
    let held = fake_rpc(role.port, "test/heldNow", json!({}))
        .await
        .unwrap();
    let start = held
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["method"] == "turn/start")
        .nth(index)
        .unwrap();
    start["params"]["input"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn handoff_of_builder_paused_on_usage_limit_switches_to_codex_with_crew_prompt() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config("Hand off paused builder to Codex.", "paused-handoff");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let mut orch_seen = HashSet::new();
    let (run_id, orch_id) =
        write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, pass_command(), true).await;

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let wt_path = find_builder_worktree(&rig.ctx.store, &builder_id).await;
    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    emit_init(&builder_launch).await;
    fake_rpc(
        builder_launch.port,
        "test/usage",
        json!({
            "fiveHour": { "utilization": 100, "resetsAt": measured(RESET + 5 * HOUR) },
            "sevenDay": { "utilization": 7, "resetsAt": measured(RESET + 100 * HOUR) }
        }),
    )
    .await
    .unwrap();
    emit_limit_stop(&builder_launch, &b1).await;

    let waiting_run_id = run_id.clone();
    poll_until(|| async {
        let lookup = waiting_run_id.clone();
        let stored = rig
            .ctx
            .store
            .call(move |store| store.crew_run(&lookup))
            .await
            .map_err(|e| e.to_string())?;
        if matches!(
            stored.run.state,
            RunState::NoPrYet(CrewWork::InPhase(Phase::Building { ref parts, .. }))
                if matches!(
                    parts.head().state,
                    PartState::BuilderWorking(AgentState::PausedForUsageLimit { .. })
                )
        ) {
            Ok(())
        } else {
            Err(format!(
                "expected paused builder, got {:?}",
                stored.run.state
            ))
        }
    })
    .await;

    let (status, body) = handoff_http(
        &rig,
        &builder_id,
        json!({ "provider": "codex", "model": "gpt-5.4" }),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    let codex_builder = rig.wait_codex_role(CrewRole::Builder).await;
    assert_eq!(codex_builder.thread_id, builder_id);
    assert_eq!(codex_builder.thread_start["model"], json!("gpt-5.4"));
    let codex_prompt = wait_codex_turn_text(&codex_builder, 0).await;
    assert!(
        codex_prompt.contains("You are the Builder."),
        "{codex_prompt}"
    );
    assert!(
        codex_prompt.contains("## Builder Round 1"),
        "{codex_prompt}"
    );
    assert!(!codex_prompt.contains("read_thread"), "{codex_prompt}");
    assert!(!codex_prompt.contains("whoami"), "{codex_prompt}");
    assert!(
        !codex_prompt.contains("reply in two lines"),
        "{codex_prompt}"
    );

    codex_builder.settle_turn("codex-builder-r1").await;
    fs::write(wt_path.join("app.txt"), "handoff-done\n").unwrap();
    rig.call_crew_tool(&builder_id, "ready", json!({ "summary": "Built on Codex" }))
        .await;
    codex_builder.complete_turn("codex-builder-r1").await;

    let rev_launch = rig.wait_launch(2, &mut run_task).await;
    let rev_id = rev_launch.thread_id();
    let mut rev_seen = HashSet::new();
    let (r1, _) = next_user_message(&rev_launch, &mut rev_seen).await;
    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Clean", "findings": [] }),
    )
    .await;
    emit_init(&rev_launch).await;
    emit_accept_and_finish(&rev_launch, &r1).await;

    let (u2, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    rig.call_crew_tool(&orch_id, "declare_done", json!({ "summary": "Done" }))
        .await;
    emit_accept_and_finish(&orch_launch, &u2).await;

    let result = tokio::time::timeout(Duration::from_secs(10), &mut run_task)
        .await
        .expect("crew should finish after paused builder handoff")
        .unwrap()
        .unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));
    let feed = rig
        .ctx
        .store
        .call(move |store| store.crew_feed(&run_id))
        .await
        .unwrap();
    assert!(
        feed.iter().any(|entry| {
            entry.role == CrewRole::Builder && entry.kind == CrewFeedKind::McpIsolationWarning
        }),
        "expected McpIsolationWarning for handed-off Codex builder, got {feed:?}"
    );
    rig.stop().await;
}

#[tokio::test]
async fn manual_resume_of_usage_limit_does_not_emit_stale_awaiting_user_event() {
    let rig = TestRig::start(pass_command()).await;
    let ctx = rig.ctx.clone();
    let config = rig.launch_config("Manual resume after weekly limit.", "manual-resume");
    let mut run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });

    let orch_launch = rig.wait_launch(0, &mut run_task).await;
    let mut orch_seen = HashSet::new();
    let (run_id, orch_id) =
        write_plan_and_dispatch(&rig, &orch_launch, &mut orch_seen, pass_command(), true).await;
    let mut crew_events = rig
        .ctx
        .hub
        .follow(orch_id.clone(), Seq::BEFORE_FIRST)
        .await
        .unwrap();

    let builder_launch = rig.wait_launch(1, &mut run_task).await;
    let builder_id = builder_launch.thread_id();
    let wt_path = find_builder_worktree(&rig.ctx.store, &builder_id).await;
    let mut builder_seen = HashSet::new();
    let (b1, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    emit_init(&builder_launch).await;
    let session = builder_launch.session_id();
    let weekly_reset = RESET + 24 * HOUR;
    fake_rpc(
        builder_launch.port,
        "test/usage",
        json!({
            "fiveHour": { "utilization": 10, "resetsAt": measured(RESET) },
            "sevenDay": { "utilization": 100, "resetsAt": measured(weekly_reset) }
        }),
    )
    .await
    .unwrap();
    fake_rpc(
        builder_launch.port,
        "test/emit",
        json!({
            "message": {
                "type": "user",
                "isReplay": true,
                "uuid": b1,
                "session_id": session,
                "message": { "role": "user", "content": "" }
            }
        }),
    )
    .await
    .unwrap();
    fake_rpc(
        builder_launch.port,
        "test/emit",
        json!({
            "message": {
                "type": "rate_limit_event",
                "uuid": "00000000-0000-4000-8000-0000000000e9",
                "session_id": session,
                "rate_limit_info": {
                    "status": "rejected",
                    "rateLimitType": "seven_day",
                    "resetsAt": weekly_reset
                }
            }
        }),
    )
    .await
    .unwrap();
    fake_rpc(
        builder_launch.port,
        "test/emit",
        json!({
            "message": {
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": true,
                "errors": ["Weekly limit reached"],
                "user_message_uuids": [b1]
            }
        }),
    )
    .await
    .unwrap();

    let continuation_id = tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_crew_event(&mut crew_events, |body| match body {
            ThreadEventBody::CrewContinuationChanged {
                role,
                thread_id,
                continuation,
                ..
            } if *role == CrewRole::Builder
                && *thread_id == builder_id
                && matches!(continuation.state, ContinuationState::AwaitingUser { .. }) =>
            {
                Some(continuation.id.clone())
            }
            _ => None,
        }),
    )
    .await
    .expect("initial awaiting-user continuation must surface on crew thread");

    wait_for_builder_usage_limit_needs_you(&rig.ctx.store, &run_id, &continuation_id).await;

    let status = {
        let client = rig.client.clone();
        let target = builder_id.clone();
        tokio::task::spawn_blocking(move || {
            client
                .post(&routes::thread_resume(&target), &json!({}))
                .unwrap()
                .status
        })
        .await
        .unwrap()
    };
    assert_eq!(status, 200);

    let (b2, _) = next_user_message(&builder_launch, &mut builder_seen).await;
    fs::write(wt_path.join("app.txt"), "manual-resumed\n").unwrap();
    rig.call_crew_tool(
        &builder_id,
        "ready",
        json!({ "summary": "Done after manual resume" }),
    )
    .await;
    emit_accept_and_finish(&builder_launch, &b2).await;

    let rev_launch = rig.wait_launch(2, &mut run_task).await;
    let rev_id = rev_launch.thread_id();
    let mut rev_seen = HashSet::new();
    let (r1, _) = next_user_message(&rev_launch, &mut rev_seen).await;
    rig.call_crew_tool(
        &rev_id,
        "submit_review",
        json!({ "summary": "Clean", "findings": [] }),
    )
    .await;
    emit_init(&rev_launch).await;
    emit_accept_and_finish(&rev_launch, &r1).await;

    let (u2, _) = next_user_message(&orch_launch, &mut orch_seen).await;
    rig.call_crew_tool(&orch_id, "declare_done", json!({ "summary": "Done" }))
        .await;
    emit_accept_and_finish(&orch_launch, &u2).await;

    let result = run_task.await.unwrap().unwrap();
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));

    let lookup_orch = orch_id.clone();
    let events = rig
        .ctx
        .store
        .call(move |store| store.events_after(&lookup_orch, Seq::BEFORE_FIRST, usize::MAX))
        .await
        .unwrap();
    let awaiting_count = events
        .iter()
        .filter(|event| {
            matches!(
                &event.event,
                ThreadEventBody::CrewContinuationChanged {
                    continuation,
                    ..
                } if matches!(continuation.state, ContinuationState::AwaitingUser { .. })
            )
        })
        .count();
    assert_eq!(awaiting_count, 1, "{events:?}");

    let lookup_run = run_id.clone();
    let feed = rig
        .ctx
        .store
        .call(move |store| store.crew_feed(&lookup_run))
        .await
        .unwrap();
    let waiting_feed_count = feed
        .iter()
        .filter(|entry| entry.kind == CrewFeedKind::UsageLimitWaiting)
        .count();
    assert_eq!(waiting_feed_count, 1, "{feed:?}");
    rig.stop().await;
}
