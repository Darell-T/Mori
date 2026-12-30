use std::ffi::OsString;
use std::io;
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

use kratos_acp_client::locate_agy;
use kratos_api_client::{Client, ClientError};
use kratos_claude_client::locate_claude;
use kratos_codex_client::{LocateError, locate_codex};
use kratos_command_safety::DangerousCommandPlatform;
use kratos_process::search_path;
use kratos_store::{
    BackupId, InvalidBackupId, KratosWorktree, OpenError, RestoreError, Store, StoreError,
};

use kratos_engine::chat_changes::RunningTurns;
use kratos_engine::config::{
    ConfigError, agent_key_from_env, codex_home_from_env, home_from_env, mcp_thread_from_env,
    non_empty_var, port_from_env,
};
use kratos_engine::hub::Hub;
use kratos_engine::mcp::{self, McpServer};
use kratos_engine::providers::antigravity::AntigravitySettings;
use kratos_engine::providers::claude::ClaudeSettings;
use kratos_engine::providers::codex::{CodexSettings, ProtectedFolders};
use kratos_engine::providers::runaway::RunawayTracker;
use kratos_engine::providers::{AgentSearch, FindSettings, Providers};
use kratos_engine::scheduler;
use kratos_engine::server::{self, ClientToken, ServerState};
use kratos_engine::store_thread::{self, StoreThread};
use kratos_engine::test_runs::TestRuns;
use kratos_engine::usage::UsageTracker;
use kratos_engine::worktrees::Worktrees;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CLAUDE_STOP_TIMEOUT: Duration = Duration::from_secs(10);
const CODEX_INTERRUPT_GRACE: Duration = Duration::from_secs(4);
const AGY_STOP_TIMEOUT: Duration = Duration::from_secs(10);
const SESSION_IDLE_CLOSE: Duration = Duration::from_secs(5 * 60);
const REPORT_TURN_WAIT: Duration = Duration::from_secs(10);
const CLAUDE_RELEASES: &str = "https://downloads.claude.ai/claude-code-releases";
const RESTART_WAIT: Duration = Duration::from_secs(1);
const MAX_RESTARTS: u32 = 5;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), StartError> {
    let arguments: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    match &arguments[..] {
        [] => serve(),
        [command] if command == mcp::SUBCOMMAND => mcp(),
        [command, id] if command == "restore" => restore(&id.parse()?),
        _ => Err(StartError::Usage),
    }
}

fn mcp() -> Result<(), StartError> {
    let port = port_from_env()?;
    let thread_id = mcp_thread_from_env().ok_or(StartError::McpThread)?;
    let agent_key = agent_key_from_env().ok_or(StartError::McpAgentKey)?;
    let client = Client::new(&format!("http://127.0.0.1:{port}"))
        .expect("a loopback address is valid")
        .with_token(&agent_key);
    let caller = mcp::Caller::new(client, thread_id);
    mcp::serve(&caller, io::stdin().lock(), io::stdout())?;
    Ok(())
}

fn serve() -> Result<(), StartError> {
    #[cfg(windows)]
    kratos_process::contain_current_process().map_err(StartError::Contain)?;
    let (home, user_home) = home_from_env()?;
    let port = port_from_env()?;
    let (store, listener, token, worktrees) = prepare_engine(&home, port)?;
    let unfinished = store.unfinished_worktrees()?;
    println!(
        "Kratos engine listening on http://127.0.0.1:{} (data in {})",
        listener.local_addr()?.port(),
        home.display()
    );
    let (store_thread, store_jobs) = store_thread::channel();
    let store_handle = std::thread::spawn(move || store_jobs.run(store));
    let outcome = run_server(
        listener,
        store_thread,
        &home,
        user_home.as_deref(),
        token,
        worktrees,
        unfinished,
    );
    let _ = store_handle.join();
    outcome
}

fn prepare_engine(
    home: &Path,
    port: u16,
) -> Result<(Store, TcpListener, ClientToken, Worktrees), StartError> {
    let store = Store::open(home)?;
    if let Some(backup) = store.backup_taken() {
        println!(
            "Backed up the version {} database to {} before migrating it",
            backup.source_version,
            backup.path.display()
        );
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .map_err(|source| StartError::Listen { port, source })?;
    listener.set_nonblocking(true)?;
    let token = ClientToken::issue(home).map_err(StartError::Token)?;
    let gh_exe = non_empty_var("GH_EXE").unwrap_or_else(|| "gh".into());
    let worktrees = Worktrees::open(home, gh_exe).map_err(StartError::Hooks)?;
    Ok((store, listener, token, worktrees))
}

fn run_server(
    listener: TcpListener,
    store: StoreThread,
    home: &Path,
    user_home: Option<&Path>,
    token: ClientToken,
    worktrees: Worktrees,
    unfinished: Vec<KratosWorktree>,
) -> Result<(), StartError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let hub = Hub::new(store.clone());
        let usage = UsageTracker::default();
        let port = listener.local_addr()?.port();
        let (limit_stops, stops) = mpsc::unbounded_channel();
        let protected = protected_folders(home, user_home);
        let runaway = RunawayTracker::default();
        let search = AgentSearch {
            codex: {
                let (home, user_home) = (home.to_path_buf(), user_home.map(Path::to_path_buf));
                let (token, protected) = (token.clone(), protected.clone());
                let runaway = runaway.clone();
                Box::new(move || {
                    let (token, protected) = (token.clone(), protected.clone());
                    let runaway = runaway.clone();
                    codex_settings(&home, port, token, user_home.as_deref(), protected, runaway)
                        .map_err(|error| error.to_string())
                })
            },
            claude: {
                let (user_home, token) = (user_home.map(Path::to_path_buf), token.clone());
                let runaway = runaway.clone();
                Box::new(move || {
                    let (token, protected) = (token.clone(), protected.clone());
                    claude_settings(
                        port,
                        token,
                        user_home.as_deref(),
                        protected,
                        runaway.clone(),
                    )
                    .map_err(|error| error.to_string())
                })
            },
            antigravity: find_antigravity(port, token.clone(), runaway.clone()),
            hub: hub.clone(),
            store: store.clone(),
            usage: usage.clone(),
            limit_stops: limit_stops.clone(),
        };
        let providers = Providers::start_all(
            (search.codex)(),
            (search.claude)(),
            (search.antigravity)(),
            &hub,
            &store,
            &usage,
            limit_stops,
        )
        .await?;
        providers.search_later_with(search).await;
        let worktrees = Arc::new(worktrees);
        let scheduler = scheduler::start(
            hub.clone(),
            store.clone(),
            usage.clone(),
            providers.clone(),
            worktrees.clone(),
            stops,
        )
        .await?;
        let test_runs = TestRuns::new(hub.clone(), store.clone(), worktrees.clone());
        let state = ServerState {
            home: home.into(),
            test_runs,
            hub,
            store,
            providers,
            scheduler: Some(scheduler),
            usage,
            token,
            worktrees,
            chat_stops: server::ChatStops::default(),
            running_turns: RunningTurns::default(),
            runaway,
        };
        let (sweep_worktrees, sweep_store) = (state.worktrees.clone(), state.store.clone());
        tokio::spawn(async move { sweep_worktrees.sweep(&sweep_store, unfinished).await });
        server::serve(listener, state.clone(), shutdown_signal()).await?;
        state.providers.shutdown().await;
        Ok(())
    })
}

fn protected_folders(home: &Path, user_home: Option<&Path>) -> ProtectedFolders {
    ProtectedFolders::new(
        home.to_path_buf(),
        codex_home_from_env(user_home),
        user_home.map(Path::to_path_buf),
    )
}

fn claude_settings(
    port: u16,
    token: ClientToken,
    user_home: Option<&Path>,
    protected: ProtectedFolders,
    runaway: RunawayTracker,
) -> Result<ClaudeSettings, ClaudeMissing> {
    let claude_exe = std::env::var_os("CLAUDE_EXE");
    let program = locate_claude(claude_exe.as_deref(), Some(&search_path()))?;
    let claude_home = user_home.ok_or(ClaudeMissing::NoHomeFolder)?.to_path_buf();
    Ok(ClaudeSettings {
        runaway,
        protected,
        program,
        release_feed: CLAUDE_RELEASES.to_owned(),
        claude_home,
        env_set: Vec::new(),
        stop_timeout: CLAUDE_STOP_TIMEOUT,
        idle_close: SESSION_IDLE_CLOSE,
        report_turn_wait: REPORT_TURN_WAIT,
        control_timeout: REQUEST_TIMEOUT,
        max_line_bytes: kratos_claude_client::MAX_LINE_BYTES,
        restart_wait: RESTART_WAIT,
        max_restarts: MAX_RESTARTS,
        mcp: Some(McpServer {
            program: std::env::current_exe().map_err(ClaudeMissing::Engine)?,
            port,
            token,
        }),
    })
}

fn find_antigravity(
    port: u16,
    token: ClientToken,
    runaway: RunawayTracker,
) -> FindSettings<AntigravitySettings> {
    Box::new(move || antigravity_settings(port, token.clone(), runaway.clone()))
}

fn antigravity_settings(
    port: u16,
    token: ClientToken,
    runaway: RunawayTracker,
) -> Result<AntigravitySettings, String> {
    let agy_exe = std::env::var_os("AGY_EXE");
    let program =
        locate_agy(agy_exe.as_deref(), Some(&search_path())).map_err(|error| error.to_string())?;
    let engine = std::env::current_exe()
        .map_err(|error| format!("Kratos could not locate its own executable: {error}"))?;
    Ok(AntigravitySettings {
        runaway,
        program,
        args: vec!["acp".into()],
        usage_args: vec!["usage".into(), "--json".into()],
        models_args: vec!["models".into()],
        env_set: Vec::new(),
        request_timeout: REQUEST_TIMEOUT,
        stop_timeout: AGY_STOP_TIMEOUT,
        idle_close: SESSION_IDLE_CLOSE,
        mcp: Some(McpServer {
            program: engine,
            port,
            token,
        }),
    })
}

fn codex_settings(
    home: &Path,
    port: u16,
    token: ClientToken,
    user_home: Option<&Path>,
    protected: ProtectedFolders,
    runaway: RunawayTracker,
) -> Result<CodexSettings, CodexMissing> {
    let codex_exe = std::env::var_os("CODEX_EXE");
    let program = locate_codex(codex_exe.as_deref(), Some(&search_path()))?;
    let server_folder = home.join("codex-server");
    std::fs::create_dir_all(&server_folder).map_err(CodexMissing::ServerFolder)?;
    Ok(CodexSettings {
        runaway,
        program,
        extra_args: Vec::<OsString>::new(),
        env_set: Vec::new(),
        codex_home: codex_home_from_env(user_home).unwrap_or_default(),
        server_folder,
        protected,
        stop_timeout: CODEX_INTERRUPT_GRACE,
        request_timeout: REQUEST_TIMEOUT,
        platform: DangerousCommandPlatform::host(),
        mcp: Some(McpServer {
            program: std::env::current_exe().map_err(CodexMissing::Engine)?,
            port,
            token,
        }),
    })
}

#[derive(Debug, thiserror::Error)]
enum ClaudeMissing {
    #[error(transparent)]
    Locate(#[from] kratos_claude_client::LocateError),
    #[error("cannot find the user's home folder, where Claude keeps its history")]
    NoHomeFolder,
    #[error("Kratos could not locate its own executable: {0}")]
    Engine(#[source] io::Error),
}

#[derive(Debug, thiserror::Error)]
enum CodexMissing {
    #[error(transparent)]
    Locate(#[from] LocateError),
    #[error("cannot create Codex's working folder: {0}")]
    ServerFolder(#[source] io::Error),
    #[error("cannot find the engine's own binary for the MCP server: {0}")]
    Engine(#[source] io::Error),
}

#[cfg(not(windows))]
async fn shutdown_signal() {
    if let Err(error) = tokio::signal::ctrl_c().await {
        eprintln!("cannot listen for Ctrl+C: {error}");
        std::future::pending::<()>().await;
    }
}

#[cfg(windows)]
async fn shutdown_signal() {
    let signals = (
        tokio::signal::windows::ctrl_c(),
        tokio::signal::windows::ctrl_break(),
    );
    let (mut ctrl_c, mut ctrl_break) = match signals {
        (Ok(ctrl_c), Ok(ctrl_break)) => (ctrl_c, ctrl_break),
        (Err(error), _) | (_, Err(error)) => {
            eprintln!("cannot listen for console shutdown signals: {error}");
            return std::future::pending().await;
        }
    };
    tokio::select! {
        _ = ctrl_c.recv() => {},
        _ = ctrl_break.recv() => {},
    }
}

fn restore(id: &BackupId) -> Result<(), StartError> {
    let (home, _) = home_from_env()?;
    let restored = kratos_store::restore(&home, id)?;
    println!(
        "Restored backup {} (version {}) as the database in {}",
        restored.restored.id,
        restored.restored.source_version,
        home.display()
    );
    if let Some(replaced) = restored.replaced {
        println!(
            "The database it replaced is saved as backup {} (version {})",
            replaced.id, replaced.source_version
        );
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
enum StartError {
    #[cfg(windows)]
    #[error(
        "cannot put the engine in a Windows job object; refusing to start because agent processes could outlive it: {0}"
    )]
    Contain(#[source] io::Error),
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Open(#[from] OpenError),
    #[error(transparent)]
    Restore(#[from] RestoreError),
    #[error(transparent)]
    BackupId(#[from] InvalidBackupId),
    #[error("cannot listen on 127.0.0.1:{port}: {source}")]
    Listen {
        port: u16,
        #[source]
        source: io::Error,
    },
    #[error("cannot run the server: {0}")]
    Server(#[from] io::Error),
    #[error("cannot make the folders Kratos's git commands use: {0}")]
    Hooks(#[source] io::Error),
    #[error("cannot write the client token: {0}")]
    Token(#[source] io::Error),
    #[error("cannot read what the last engine left unfinished: {0}")]
    Records(#[from] StoreError),
    #[error("usage: kratos-engine [restore <backup-id> | mcp]")]
    Usage,
    #[error("kratos-engine mcp needs KRATOS_THREAD_ID, the thread whose agent it serves")]
    McpThread,
    #[error("kratos-engine mcp needs KRATOS_AGENT_KEY, the key the engine gave that agent")]
    McpAgentKey,
}
