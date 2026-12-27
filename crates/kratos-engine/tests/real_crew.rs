use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use kratos_claude_client::locate_claude;
use kratos_codex_client::locate_codex;
use kratos_command_safety::DangerousCommandPlatform;
use kratos_engine::config::codex_home_from_env;
use kratos_engine::crews::CrewRuns;
use kratos_engine::crews::runner::{CrewLaunchConfig, CrewRunContext, CrewRunner, RoleAssignment};
use kratos_engine::crews::tools::CrewToolRouter;
use kratos_engine::hub::Hub;
use kratos_engine::mcp::McpServer;
use kratos_engine::providers::claude::ClaudeSettings;
use kratos_engine::providers::codex::CodexSettings;
use kratos_engine::providers::{ProtectedFolders, Providers};
use kratos_engine::scheduler;
use kratos_engine::server::{self, ClientToken, ServerState};
use kratos_engine::store_thread;
use kratos_engine::usage::UsageTracker;
use kratos_engine::worktrees::Worktrees;
use kratos_protocol::crews::{CrewFeedKind, CrewRole, CrewRunId, CrewWork, RosterSlotId, RunState};
use kratos_protocol::{CreateWorkspace, Effort, Permission, Provider, RequiredText};
use kratos_store::Store;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};

#[path = "real_crew/harder.rs"]
mod harder;
#[path = "real_crew/task.rs"]
mod task;

fn claude_model() -> String {
    std::env::var("KRATOS_REAL_CLAUDE_MODEL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "haiku".to_owned())
}

fn codex_model() -> String {
    std::env::var("KRATOS_REAL_CODEX_MODEL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "gpt-6-luna".to_owned())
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

fn init_tiny_crate(dir: &Path) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"tiny-crew-sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/lib.rs"),
        "pub fn greet(name: &str) -> String {\n    format!(\"hello, {name}\")\n}\n",
    )
    .unwrap();
    fs::write(
        dir.join("AGENTS.md"),
        "Keep changes minimal and run `cargo test`.\n",
    )
    .unwrap();
    fs::write(dir.join(".gitignore"), "/target\n").unwrap();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "initial tiny crate"]);
}

struct RealRig {
    root: TempDir,
    repo: PathBuf,
    workspace_id: kratos_protocol::WorkspaceId,
    ctx: CrewRunContext,
    shutdown: Option<oneshot::Sender<()>>,
    serving: tokio::task::JoinHandle<std::io::Result<()>>,
    store_worker: std::thread::JoinHandle<()>,
    crew_runs: Arc<CrewRuns>,
}

impl RealRig {
    async fn start(include_codex: bool) -> RealRig {
        #[cfg(windows)]
        kratos_process::contain_current_process().unwrap();
        let root = tempfile::Builder::new()
            .prefix("kratos-live-crew-")
            .tempdir_in(std::env::home_dir().unwrap())
            .unwrap();
        for folder in ["kratos", "repo", "server"] {
            fs::create_dir_all(root.path().join(folder)).unwrap();
        }
        init_tiny_crate(&root.path().join("repo"));
        RealRig::open(root, include_codex).await
    }

    async fn open(root: TempDir, include_codex: bool) -> RealRig {
        let kratos_home = root.path().join("kratos");
        let repo = root.path().join("repo");
        let server_dir = root.path().join("server");

        let user_home = std::env::home_dir();
        let codex_home = codex_home_from_env(user_home.as_deref());
        let protected = ProtectedFolders::new(kratos_home.clone(), codex_home, user_home.clone());

        let raw_store = Store::open(&kratos_home).unwrap();
        let (store, jobs) = store_thread::channel();
        let store_worker = std::thread::spawn(move || jobs.run(raw_store));
        let hub = Hub::new(store.clone());
        let usage = UsageTracker::default();
        let token = ClientToken::issue(&kratos_home).unwrap();
        let worktrees = Arc::new(Worktrees::open(&kratos_home, "gh".into()).unwrap());
        let crew_tools = Arc::new(CrewToolRouter::new());

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mcp = McpServer {
            program: PathBuf::from(env!("CARGO_BIN_EXE_kratos-engine")),
            port,
            token: token.clone(),
        };
        let path_env = std::env::var_os("PATH");
        let claude_exe = locate_claude(
            std::env::var_os("KRATOS_REAL_CLAUDE_EXE").as_deref(),
            path_env.as_deref(),
        )
        .unwrap();
        let claude_settings = ClaudeSettings {
            protected: protected.clone(),
            program: claude_exe,
            release_feed: "https://downloads.claude.ai/claude-code-releases".to_owned(),
            claude_home: user_home.expect("user home required"),
            env_set: Vec::new(),
            stop_timeout: Duration::from_secs(10),
            idle_close: Duration::from_secs(30 * 60),
            report_turn_wait: Duration::from_secs(10),
            control_timeout: Duration::from_secs(30),
            max_line_bytes: kratos_claude_client::MAX_LINE_BYTES,
            restart_wait: Duration::from_secs(1),
            max_restarts: 2,
            mcp: Some(mcp.clone()),
        };
        let codex_settings = if include_codex {
            let codex_exe = locate_codex(
                std::env::var_os("KRATOS_REAL_CODEX_EXE").as_deref(),
                path_env.as_deref(),
            )
            .unwrap();
            Ok(CodexSettings {
                program: codex_exe,
                extra_args: Vec::new(),
                env_set: Vec::new(),
                codex_home: kratos_engine::config::codex_home_from_env(
                    std::env::home_dir().as_deref(),
                )
                .unwrap_or_default(),
                server_folder: server_dir,
                protected,
                stop_timeout: Duration::from_secs(10),
                request_timeout: Duration::from_secs(30),
                platform: DangerousCommandPlatform::host(),
                mcp: Some(mcp),
            })
        } else {
            Err("codex lane disabled".to_owned())
        };
        let (limit_stops, stops) = mpsc::unbounded_channel();
        let providers = Providers::start_all(
            codex_settings,
            Ok(claude_settings),
            Err("Antigravity is not running in this test".to_owned()),
            &hub,
            &store,
            &usage,
            limit_stops,
        )
        .await
        .unwrap();
        let crew_runs = Arc::new(CrewRuns::new(CrewRunContext {
            kratos_home: kratos_home.clone(),
            store: store.clone(),
            hub: hub.clone(),
            providers: providers.clone(),
            worktrees: worktrees.clone(),
            crew_tools: crew_tools.clone(),
        }));
        crew_runs.pause_after_restart().await.unwrap();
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
            worktrees: worktrees.clone(),
            crew_tools: crew_tools.clone(),
            crew_runs: crew_runs.clone(),
            chat_stops: kratos_engine::server::ChatStops::default(),
        };
        let (shutdown, stopped) = oneshot::channel();
        let serving = tokio::spawn(server::serve(listener, state, async {
            let _ = stopped.await;
        }));
        let ws_path = repo.to_string_lossy().into_owned();
        let workspace = store
            .call(move |store| {
                if let Some(opened_before) = store.list_workspaces()?.into_iter().next() {
                    return Ok(opened_before);
                }
                store.create_workspace(&CreateWorkspace {
                    name: RequiredText::new("tiny-crew-sample").unwrap(),
                    path: RequiredText::new(&ws_path).unwrap(),
                })
            })
            .await
            .unwrap();
        RealRig {
            root,
            repo,
            workspace_id: workspace.id,
            ctx: CrewRunContext {
                kratos_home,
                store,
                hub,
                providers,
                worktrees,
                crew_tools,
            },
            shutdown: Some(shutdown),
            serving,
            store_worker,
            crew_runs,
        }
    }

    async fn restart(self, include_codex: bool) -> RealRig {
        RealRig::open(self.close().await, include_codex).await
    }

    async fn stop(self) {
        self.close().await.close().unwrap();
    }

    async fn close(self) -> TempDir {
        self.crew_runs.stop().await;
        let RealRig {
            root,
            ctx,
            shutdown,
            serving,
            store_worker,
            crew_runs,
            ..
        } = self;
        ctx.providers.shutdown().await;
        let _ = shutdown.unwrap().send(());
        serving.await.unwrap().unwrap();
        drop((ctx, crew_runs));
        until("the store to close", || async {
            store_worker.is_finished()
        })
        .await;
        root
    }

    async fn runs(&self, workspace_id: &kratos_protocol::WorkspaceId) -> Vec<CrewRunId> {
        let workspace_id = workspace_id.clone();
        self.ctx
            .store
            .call(move |store| store.list_crew_runs(&workspace_id))
            .await
            .unwrap()
            .into_iter()
            .map(|stored| stored.id)
            .collect()
    }

    async fn state(&self, run_id: &CrewRunId) -> RunState {
        let run_id = run_id.clone();
        self.ctx
            .store
            .call(move |store| store.crew_run(&run_id))
            .await
            .unwrap()
            .run
            .state
    }

    async fn working_roles(&self, run_id: &CrewRunId) -> Vec<CrewRole> {
        let run_id = run_id.clone();
        self.ctx
            .store
            .call(move |store| {
                let mut working = Vec::new();
                for member in store.crew_members(&run_id)? {
                    let thread = store.provider_thread(&member.thread_id)?;
                    if thread.lifecycle.running_turn().is_some() {
                        working.push(member.role);
                    }
                }
                Ok::<_, kratos_store::StoreError>(working)
            })
            .await
            .unwrap()
    }

    async fn wait_until_working(&self, run_id: &CrewRunId, role: CrewRole) {
        until(role.as_str(), || async {
            let state = self.state(run_id).await;
            assert!(
                matches!(state, RunState::NoPrYet(CrewWork::InPhase(_))),
                "the crew stopped before the {} worked: {state:?}",
                role.as_str()
            );
            self.working_roles(run_id).await == [role]
        })
        .await;
        tokio::time::sleep(Duration::from_secs(2)).await;
    }

    async fn assert_paused_and_quiet(&self, run_id: &CrewRunId) {
        for _ in 0..5 {
            let state = self.state(run_id).await;
            assert!(
                matches!(state, RunState::NoPrYet(CrewWork::PausedByRestart { .. })),
                "{state:?}"
            );
            assert_eq!(self.working_roles(run_id).await, []);
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    async fn print_feed(&self, run_id: &CrewRunId) {
        let run_id = run_id.clone();
        let feed = self
            .ctx
            .store
            .call(move |store| store.crew_feed(&run_id))
            .await
            .unwrap();
        for entry in feed {
            println!(
                "{} {} {}: {}",
                entry.created_at.as_str(),
                entry.role.as_str(),
                entry.kind.as_str(),
                entry.summary
            );
        }
    }
}

async fn until<Fut: Future<Output = bool>>(what: &str, mut check: impl FnMut() -> Fut) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
    while !check().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "waited too long for {what}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn crew_effort() -> Effort {
    std::env::var("KRATOS_REAL_CREW_EFFORT").map_or(Effort::Low, |name| {
        Effort::ALL
            .into_iter()
            .find(|effort| effort.as_str() == name)
            .unwrap()
    })
}

fn role(slot: &str, role: CrewRole, provider: Provider, model: String) -> RoleAssignment {
    RoleAssignment {
        slot_id: RosterSlotId::new(slot.to_owned()),
        role,
        provider,
        model,
        effort: crew_effort(),
    }
}

fn assert_clean_branch_and_commits(
    result: &kratos_engine::crews::runner::CrewRunResult,
    branch: &str,
) {
    assert_eq!(result.run.run.state, RunState::NoPrYet(CrewWork::Finished));
    assert_eq!(result.builder_worktree.branch, branch);
    assert_eq!(
        git(&result.builder_worktree.path, &["branch", "--show-current"]),
        branch
    );
    let log = git(
        &result.builder_worktree.path,
        &["log", "-n", "5", "--format=%B"],
    );
    assert!(!log.contains("Kratos-Agent:"), "{log}");
    assert!(!log.contains("Kratos-Thread:"), "{log}");
    let status = Command::new("cargo")
        .arg("test")
        .current_dir(&result.builder_worktree.path)
        .env("CARGO_TARGET_DIR", &result.builder_worktree.build_dir)
        .status()
        .unwrap();
    assert!(status.success(), "cargo test failed in builder worktree");
}

#[tokio::test]
#[ignore = "costs real Claude/Codex usage; run via scripts/run-real-crew-lane.ps1"]
async fn real_crew_all_claude_adds_a_function_and_reaches_ready() {
    let rig = RealRig::start(false).await;
    let model = claude_model();
    let config = CrewLaunchConfig {
        workspace_id: rig.workspace_id.clone(),
        project: rig.repo.clone(),
        title: "Add farewell function".to_owned(),
        prompt: "Add `pub fn farewell(name: &str) -> String` returning `bye, {name}` with a unit test, and run `cargo test`.".to_owned(),
        crew_branch: "add-farewell".to_owned(),
        permission: Permission::FullAccess,
        rules: kratos_protocol::crews::CrewRules::default(),
        orchestrator: role("orchestrator", CrewRole::Orchestrator, Provider::Claude, model.clone()),
        builder: role("builder", CrewRole::Builder, Provider::Claude, model.clone()),
        reviewer: role("reviewer", CrewRole::Reviewer, Provider::Claude, model),
    };
    let result = CrewRunner::start_and_run(&rig.ctx, config).await.unwrap();
    rig.print_feed(&result.run.id).await;
    assert_clean_branch_and_commits(&result, "add-farewell");
    let run_id = result.run.id;
    let commits = rig
        .ctx
        .store
        .call(move |store| store.crew_commits(&run_id))
        .await
        .unwrap();
    assert!(!commits.is_empty());
    rig.stop().await;
}

#[tokio::test]
#[ignore = "costs real Claude/Codex usage; run via scripts/run-real-crew-lane.ps1"]
async fn real_crew_mixed_claude_builder_and_codex_reviewer_reaches_ready() {
    let rig = RealRig::start(true).await;
    let claude = claude_model();
    let codex = codex_model();
    let config = CrewLaunchConfig {
        workspace_id: rig.workspace_id.clone(),
        project: rig.repo.clone(),
        title: "Add add helper".to_owned(),
        prompt: "Add `pub fn add(a: i32, b: i32) -> i32` with a unit test, and run `cargo test`."
            .to_owned(),
        crew_branch: "add-helper".to_owned(),
        permission: Permission::FullAccess,
        rules: kratos_protocol::crews::CrewRules::default(),
        orchestrator: role(
            "orchestrator",
            CrewRole::Orchestrator,
            Provider::Claude,
            claude.clone(),
        ),
        builder: role("builder", CrewRole::Builder, Provider::Claude, claude),
        reviewer: role("reviewer", CrewRole::Reviewer, Provider::Codex, codex),
    };
    let result = CrewRunner::start_and_run(&rig.ctx, config).await.unwrap();
    rig.print_feed(&result.run.id).await;
    assert_clean_branch_and_commits(&result, "add-helper");
    let run_id = result.run.id;
    let feed = rig
        .ctx
        .store
        .call(move |store| store.crew_feed(&run_id))
        .await
        .unwrap();
    assert!(
        feed.iter()
            .any(|entry| entry.kind == CrewFeedKind::McpIsolationWarning),
        "mixed lane must record Codex MCP isolation warning"
    );
    rig.stop().await;
}

#[tokio::test]
#[ignore = "costs real Claude/Codex usage; run via scripts/run-real-crew-lane.ps1"]
async fn real_crew_restarted_during_the_build_and_the_review_finishes_after_resume() {
    let rig = RealRig::start(true).await;
    let claude = claude_model();
    let config = CrewLaunchConfig {
        workspace_id: rig.workspace_id.clone(),
        project: rig.repo.clone(),
        title: "Add double helper".to_owned(),
        prompt: "Add `pub fn double(n: i32) -> i32` with a unit test, and run `cargo test`."
            .to_owned(),
        crew_branch: "add-double".to_owned(),
        permission: Permission::FullAccess,
        rules: kratos_protocol::crews::CrewRules::default(),
        orchestrator: role(
            "orchestrator",
            CrewRole::Orchestrator,
            Provider::Claude,
            claude.clone(),
        ),
        builder: role("builder", CrewRole::Builder, Provider::Claude, claude),
        reviewer: role(
            "reviewer",
            CrewRole::Reviewer,
            Provider::Codex,
            codex_model(),
        ),
    };
    let ctx = rig.ctx.clone();
    let workspace_id = rig.workspace_id.clone();
    let run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });
    until("the crew to be saved", || async {
        !rig.runs(&workspace_id).await.is_empty()
    })
    .await;
    let run_id = rig.runs(&workspace_id).await.remove(0);

    rig.wait_until_working(&run_id, CrewRole::Orchestrator)
        .await;
    rig.wait_until_working(&run_id, CrewRole::Builder).await;
    run_task.abort();
    until("the crew task to stop", || async { run_task.is_finished() }).await;
    let rig = rig.restart(true).await;
    rig.assert_paused_and_quiet(&run_id).await;
    rig.crew_runs.resume(run_id.clone()).await.unwrap();

    rig.wait_until_working(&run_id, CrewRole::Reviewer).await;
    let rig = rig.restart(true).await;
    rig.assert_paused_and_quiet(&run_id).await;
    rig.crew_runs.resume(run_id.clone()).await.unwrap();

    until("the crew to stop working", || async {
        !matches!(
            rig.state(&run_id).await,
            RunState::NoPrYet(CrewWork::InPhase(_))
        )
    })
    .await;
    rig.print_feed(&run_id).await;
    assert_eq!(
        rig.state(&run_id).await,
        RunState::NoPrYet(CrewWork::Finished)
    );
    let added = git(&rig.repo, &["show", "add-double:src/lib.rs"]);
    println!("{added}");
    assert!(added.contains("pub fn double"), "{added}");
    rig.stop().await;
}
