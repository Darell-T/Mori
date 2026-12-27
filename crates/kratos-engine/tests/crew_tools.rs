use std::io::{BufRead, BufReader, Write};
use std::num::NonZeroU8;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;

use kratos_api_client::Client;
use kratos_engine::crews::tools::{CrewToolAction, CrewToolRouter};
use kratos_engine::crews::{CrewRunContext, CrewRuns};
use kratos_engine::hub::Hub;
use kratos_engine::providers::Providers;
use kratos_engine::server::{self, ClientToken, ServerState};
use kratos_engine::store_thread::{self, StoreThread};
use kratos_engine::usage::UsageTracker;
use kratos_engine::worktrees::Worktrees;
use kratos_protocol::crews::{
    CrewFeedKind, CrewMembers, CrewRole, CrewRun, CrewRunId, CrewToolRequest, FindingId,
    RosterSlotId,
};
use kratos_protocol::{
    CreateThread, CreateWorkspace, Provider, RequiredText, Thread, ThreadId, Workspace, routes,
};
use kratos_store::{NewCrewMember, NewCrewRun, NewPlace, Store};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

struct TestServer {
    _home: TempDir,
    home_path: std::path::PathBuf,
    port: u16,
    client: Client,
    store: StoreThread,
    crew_tools: Arc<CrewToolRouter>,
    shutdown: Option<oneshot::Sender<()>>,
    serving: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl TestServer {
    async fn start() -> TestServer {
        let home = tempfile::tempdir().unwrap();
        let home_path = home.path().to_path_buf();
        let raw_store = Store::open(&home_path).unwrap();
        let (store, jobs) = store_thread::channel();
        std::thread::spawn(move || jobs.run(raw_store));
        let token = ClientToken::issue(&home_path).unwrap();
        let worktrees = Arc::new(Worktrees::open(&home_path, "gh".into()).unwrap());
        let crew_tools = Arc::new(CrewToolRouter::new());
        let ctx = CrewRunContext {
            kratos_home: home_path.clone(),
            store: store.clone(),
            hub: Hub::new(store.clone()),
            providers: Providers::new(
                Err("codex not started in crew_tools test".to_owned()),
                Err("claude not started in crew_tools test".to_owned()),
                Err("Antigravity is not running in this test".to_owned()),
            ),
            worktrees,
            crew_tools: crew_tools.clone(),
        };
        let state = ServerState {
            test_runs: kratos_engine::test_runs::TestRuns::new(
                ctx.hub.clone(),
                store.clone(),
                ctx.worktrees.clone(),
            ),
            store: store.clone(),
            hub: ctx.hub.clone(),
            providers: ctx.providers.clone(),
            scheduler: None,
            usage: UsageTracker::default(),
            token,
            worktrees: ctx.worktrees.clone(),
            crew_tools: crew_tools.clone(),
            crew_runs: Arc::new(CrewRuns::new(ctx)),
            chat_stops: kratos_engine::server::ChatStops::default(),
        };
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (shutdown, stopped) = oneshot::channel();
        let serving = tokio::spawn(server::serve(listener, state, async {
            let _ = stopped.await;
        }));
        let client = Client::new(&format!("http://127.0.0.1:{port}"))
            .unwrap()
            .with_token_from(&home_path);
        TestServer {
            _home: home,
            home_path,
            port,
            client,
            store,
            crew_tools,
            shutdown: Some(shutdown),
            serving,
        }
    }

    async fn seed_fixture(&self) -> Fixture {
        let workspace_path = self.home_path.join("repo").to_string_lossy().into_owned();
        let workspace_req = CreateWorkspace {
            name: RequiredText::new("repo").unwrap(),
            path: RequiredText::new(&workspace_path).unwrap(),
        };
        self.store
            .call(move |store| {
                let workspace = store.create_workspace(&workspace_req)?;
                let orchestrator = make_thread(store, &workspace, "orchestrator", Provider::Claude);
                let builder = make_thread(store, &workspace, "builder", Provider::Claude);
                let reviewer = make_thread(store, &workspace, "reviewer", Provider::Codex);
                let normal = make_thread(store, &workspace, "normal", Provider::Claude);
                let run = store.create_crew_run(&NewCrewRun {
                    id: CrewRunId::new("crew-tools-run".to_owned()),
                    workspace_id: workspace.id.clone(),
                    title: "Crew tools test".to_owned(),
                    prompt: "Implement the feature.".to_owned(),
                    crew_branch: "crew-tools-test".to_owned(),
                    base_commit: "0000000000000000000000000000000000000000".to_owned(),
                    run_dir: workspace_path.clone(),
                    run: CrewRun::start(
                        CrewMembers::OrchestratorBuilderAndReviewer,
                        NonZeroU8::MIN,
                    ),
                })?;
                add_member(
                    store,
                    &run.id,
                    "orchestrator",
                    CrewRole::Orchestrator,
                    &orchestrator,
                );
                add_member(store, &run.id, "builder", CrewRole::Builder, &builder);
                add_member(store, &run.id, "reviewer", CrewRole::Reviewer, &reviewer);
                Ok::<_, kratos_store::StoreError>(Fixture {
                    workspace,
                    run_id: run.id,
                    orchestrator,
                    builder,
                    reviewer,
                    normal,
                })
            })
            .await
            .unwrap()
    }

    fn acting_client(&self, thread_id: &ThreadId) -> Client {
        self.client
            .clone()
            .with_token(&agent_key(&self.home_path, thread_id))
    }

    async fn stop(mut self) {
        if let Some(sender) = self.shutdown.take() {
            let _ = sender.send(());
        }
        let _ = self.serving.await;
    }
}

fn agent_key(home: &Path, thread_id: &ThreadId) -> String {
    ClientToken::read(home).unwrap().agent_key(thread_id)
}

struct Fixture {
    workspace: Workspace,
    run_id: CrewRunId,
    orchestrator: Thread,
    builder: Thread,
    reviewer: Thread,
    normal: Thread,
}

fn make_thread(
    store: &mut Store,
    workspace: &Workspace,
    title: &str,
    provider: Provider,
) -> Thread {
    let request = CreateThread {
        workspace_id: workspace.id.clone(),
        title: RequiredText::new(title).unwrap(),
        provider,
        settings: None,
        place: None,
    };
    store
        .create_thread(
            &request,
            &NewPlace::ProjectFolder {
                folder: workspace.path.clone(),
            },
        )
        .unwrap()
}

fn add_member(store: &mut Store, run_id: &CrewRunId, slot: &str, role: CrewRole, thread: &Thread) {
    store
        .add_crew_member(
            run_id,
            &NewCrewMember {
                slot_id: RosterSlotId::new(slot.to_owned()),
                role,
                thread_id: thread.id.clone(),
            },
        )
        .unwrap();
}

struct McpClient {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next_id: u64,
    instructions: String,
}

impl McpClient {
    fn start(home: &Path, port: u16, thread_id: &ThreadId) -> McpClient {
        let mut child = Command::new(env!("CARGO_BIN_EXE_kratos-engine"))
            .arg("mcp")
            .env("KRATOS_PORT", port.to_string())
            .env("KRATOS_THREAD_ID", thread_id.as_str())
            .env("KRATOS_AGENT_KEY", agent_key(home, thread_id))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut client = McpClient {
            child,
            input,
            output,
            next_id: 0,
            instructions: String::new(),
        };
        let init = client.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "crew-tools-test", "version": "0" }
            }),
        );
        assert_eq!(init["serverInfo"]["name"], "kratos");
        client.instructions = init["instructions"].as_str().unwrap_or_default().to_owned();
        client.write(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        client
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = json!(self.next_id);
        self.write(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        self.answer_to(&id)["result"].clone()
    }

    fn write(&mut self, message: Value) {
        writeln!(self.input, "{message}").unwrap();
        self.input.flush().unwrap();
    }

    fn answer_to(&mut self, id: &Value) -> Value {
        let mut line = String::new();
        loop {
            line.clear();
            assert!(
                self.output.read_line(&mut line).unwrap() > 0,
                "MCP server closed before answering"
            );
            let message: Value = serde_json::from_str(&line).unwrap();
            if message["id"] == *id {
                return message;
            }
        }
    }

    fn tool_names(&mut self) -> Vec<String> {
        let result = self.request("tools/list", json!({}));
        result["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    }

    fn call_tool(&mut self, name: &str, arguments: Value) -> (Value, bool) {
        let result = self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        let text = result["content"][0]["text"].as_str().unwrap();
        let body = serde_json::from_str(text).unwrap_or_else(|_| json!(text));
        (body, result["isError"] == true)
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn sample_finding(problem: &str) -> Value {
    json!({
        "severity": "blocker",
        "impact": "people see the wrong text",
        "kind": "bug",
        "class": "logic",
        "location": { "path": "src/lib.rs", "line": 12 },
        "problem": problem,
        "evidence": "test output shows wrong value",
        "fixed_when": "returns expected value",
        "probes": ["cargo test"]
    })
}

fn run_mcp<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> tokio::task::JoinHandle<T> {
    tokio::task::spawn_blocking(work)
}

#[tokio::test]
async fn each_role_lists_only_its_own_tools() {
    let server = TestServer::start().await;
    let fixture = server.seed_fixture().await;

    let (home, port) = (server.home_path.clone(), server.port);
    let ids = (
        fixture.orchestrator.id.clone(),
        fixture.builder.id.clone(),
        fixture.reviewer.id.clone(),
        fixture.normal.id.clone(),
    );
    let listed = run_mcp(move || {
        let mut orch = McpClient::start(&home, port, &ids.0);
        let mut builder = McpClient::start(&home, port, &ids.1);
        let mut reviewer = McpClient::start(&home, port, &ids.2);
        let mut normal = McpClient::start(&home, port, &ids.3);
        let names = (
            orch.tool_names(),
            builder.tool_names(),
            reviewer.tool_names(),
            normal.tool_names(),
        );
        let instructions = (
            orch.instructions.clone(),
            builder.instructions.clone(),
            reviewer.instructions.clone(),
            normal.instructions.clone(),
        );
        let cross_calls = (
            builder.call_tool("declare_done", json!({ "summary": "done" })),
            reviewer.call_tool("ready", json!({ "summary": "ready" })),
            normal.call_tool("ready", json!({ "summary": "ready" })),
        );
        (names, cross_calls, instructions)
    })
    .await
    .unwrap();

    for crew_instructions in [&listed.2.0, &listed.2.1, &listed.2.2] {
        assert!(
            !crew_instructions.contains("wait_for_turn")
                && !crew_instructions.contains("read_thread"),
            "crew initialize instructions must not advertise hidden cross-thread tools: {crew_instructions}"
        );
        assert!(
            crew_instructions.contains("crew run"),
            "crew initialize instructions should describe crew tools: {crew_instructions}"
        );
    }
    assert!(
        listed.2.3.contains("wait_for_turn"),
        "normal thread initialize instructions should describe cross-thread tools: {}",
        listed.2.3
    );

    assert_eq!(
        listed.0.0,
        [
            "declare_done",
            "dispatch_builder",
            "dispute_finding",
            "propose_contract_change",
            "send_back",
            "set_contract"
        ]
    );
    assert_eq!(listed.0.1, ["dispute_finding", "ready"]);
    assert_eq!(listed.0.2, ["submit_review"]);
    assert_eq!(
        listed.0.3,
        [
            "whoami",
            "list_workspaces",
            "list_threads",
            "get_thread",
            "read_thread",
            "create_thread",
            "start_helper",
            "request_review",
            "list_models",
            "send_message",
            "wait_for_turn",
            "stop_thread",
            "answer_question",
            "decide_approval",
        ]
    );
    assert!(listed.1.0.1, "builder declare_done: {:?}", listed.1.0.0);
    assert!(listed.1.1.1, "reviewer ready: {:?}", listed.1.1.0);
    assert!(listed.1.2.1, "normal ready: {:?}", listed.1.2.0);

    let builder_client = server.acting_client(&fixture.builder.id);
    let reviewer_client = server.acting_client(&fixture.reviewer.id);
    let normal_client = server.acting_client(&fixture.normal.id);
    let statuses = run_mcp(move || {
        let builder_http = builder_client
            .post(
                routes::CREW_MCP_CALL,
                &CrewToolRequest {
                    name: "declare_done".to_owned(),
                    arguments: json!({ "summary": "done" }),
                },
            )
            .unwrap();
        let reviewer_http = reviewer_client
            .post(
                routes::CREW_MCP_CALL,
                &CrewToolRequest {
                    name: "ready".to_owned(),
                    arguments: json!({ "summary": "ready" }),
                },
            )
            .unwrap();
        let normal_http = normal_client
            .post(
                routes::CREW_MCP_CALL,
                &CrewToolRequest {
                    name: "ready".to_owned(),
                    arguments: json!({ "summary": "ready" }),
                },
            )
            .unwrap();
        (
            builder_http.status,
            reviewer_http.status,
            normal_http.status,
        )
    })
    .await
    .unwrap();
    assert_eq!(statuses, (403, 403, 403));

    server.stop().await;
}

#[tokio::test]
async fn a_builder_calling_send_message_directly_is_refused() {
    let server = TestServer::start().await;
    let fixture = server.seed_fixture().await;

    let (home, port) = (server.home_path.clone(), server.port);
    let ids = (
        fixture.builder.id.clone(),
        fixture.orchestrator.id.clone(),
        fixture.reviewer.id.clone(),
        fixture.normal.id.clone(),
    );
    let mcp_results = run_mcp(move || {
        let mut builder = McpClient::start(&home, port, &ids.0);
        let mut orch = McpClient::start(&home, port, &ids.1);
        let mut reviewer = McpClient::start(&home, port, &ids.2);
        (
            builder.call_tool(
                "send_message",
                json!({ "threadId": ids.3, "text": "bypass" }),
            ),
            orch.call_tool("whoami", json!({})),
            reviewer.call_tool("list_workspaces", json!({})),
        )
    })
    .await
    .unwrap();

    for (label, (body, is_error)) in [
        ("builder send_message", mcp_results.0),
        ("orchestrator whoami", mcp_results.1),
        ("reviewer list_workspaces", mcp_results.2),
    ] {
        assert!(is_error, "{label} should be refused: {body}");
        assert!(
            body.to_string().contains("403"),
            "{label} should mention 403: {body}"
        );
    }

    let client = server.acting_client(&fixture.builder.id);
    let other_id = fixture.normal.id.clone();
    let workspace_id = fixture.workspace.id.clone();
    let statuses = run_mcp(move || {
        let post_message = client
            .post(
                &routes::thread_messages(&other_id),
                &json!({ "input": [{ "type": "text", "text": "hi" }] }),
            )
            .unwrap();
        let workspaces = client.get(routes::WORKSPACES).unwrap();
        let threads = client.get(&routes::threads_in(&workspace_id)).unwrap();
        let thread = client.get(&routes::thread(&other_id)).unwrap();
        let events = client
            .get(&routes::thread_events_after(
                &other_id,
                kratos_protocol::Seq::BEFORE_FIRST,
            ))
            .unwrap();
        (
            post_message.status,
            workspaces.status,
            threads.status,
            thread.status,
            events.status,
        )
    })
    .await
    .unwrap();
    assert_eq!(
        statuses,
        (403, 403, 403, 403, 403),
        "direct HTTP checks with the agent's key"
    );

    server.stop().await;
}

#[tokio::test]
async fn a_malformed_submit_review_gets_one_retry_then_fails() {
    let server = TestServer::start().await;
    let fixture = server.seed_fixture().await;
    set_run_state(
        &server.store,
        &fixture.run_id,
        phase_state(sample_reviewing_phase()),
    )
    .await;
    let mut events = server.crew_tools.register_run(fixture.run_id.clone());

    let (home, port) = (server.home_path.clone(), server.port);
    let reviewer_id = fixture.reviewer.id.clone();
    let (first, second) = run_mcp(move || {
        let mut reviewer = McpClient::start(&home, port, &reviewer_id);
        let first = reviewer.call_tool("submit_review", json!({ "summary": "missing findings" }));
        let second = reviewer.call_tool(
            "submit_review",
            json!({ "summary": "bad", "findings": [], "extra": true }),
        );
        (first, second)
    })
    .await
    .unwrap();

    assert!(first.1);
    assert_eq!(first.0["status"], "retry_malformed", "{}", first.0);
    assert_eq!(first.0["retriesRemaining"], 1);

    assert!(second.1);
    assert_eq!(second.0["status"], "failed_malformed", "{}", second.0);
    assert_eq!(second.0["retriesRemaining"], 0);

    let event = events.recv().await.unwrap();
    assert_eq!(event.member.role, CrewRole::Reviewer);
    assert!(matches!(
        event.action,
        CrewToolAction::MalformedFailed { ref tool, .. } if tool == "submit_review"
    ));

    let run_id = fixture.run_id.clone();
    let feed = server
        .store
        .call(move |store| store.crew_feed(&run_id))
        .await
        .unwrap();
    assert_eq!(feed.len(), 1);
    assert_eq!(feed[0].kind, CrewFeedKind::ToolFailed);

    let second_reviewer = server
        .store
        .call({
            let workspace = fixture.workspace.clone();
            let run_id = fixture.run_id.clone();
            move |store| {
                let thread = make_thread(store, &workspace, "reviewer-2", Provider::Codex);
                add_member(store, &run_id, "reviewer-2", CrewRole::Reviewer, &thread);
                Ok::<_, kratos_store::StoreError>(thread)
            }
        })
        .await
        .unwrap();

    let (home, port) = (server.home_path.clone(), server.port);
    let rev2_id = second_reviewer.id.clone();
    let (retry, recovered) = run_mcp(move || {
        let mut reviewer = McpClient::start(&home, port, &rev2_id);
        let retry = reviewer.call_tool("submit_review", json!({ "summary": "missing findings" }));
        let recovered = reviewer.call_tool(
            "submit_review",
            json!({ "summary": "found one", "findings": [sample_finding("bad return value")] }),
        );
        (retry, recovered)
    })
    .await
    .unwrap();

    assert!(retry.1);
    assert_eq!(retry.0["status"], "retry_malformed");
    assert!(!recovered.1, "{}", recovered.0);
    assert_eq!(recovered.0["status"], "accepted");

    server.stop().await;
}

#[tokio::test]
async fn crew_tools_persist_contracts_findings_and_emit_events() {
    let server = TestServer::start().await;
    let fixture = server.seed_fixture().await;
    let mut events = server.crew_tools.register_run(fixture.run_id.clone());

    let (home, port) = (server.home_path.clone(), server.port);
    let ids = (
        fixture.orchestrator.id.clone(),
        fixture.builder.id.clone(),
        fixture.reviewer.id.clone(),
    );
    let results = [
        call_as(
            &home,
            port,
            &ids.0,
            "set_contract",
            json!({ "test_command": "cargo test" }),
        )
        .await,
        call_as(
            &home,
            port,
            &ids.0,
            "dispatch_builder",
            json!({ "instructions": "Implement add()" }),
        )
        .await,
        call_in_phase(
            &server,
            &fixture.run_id,
            sample_building_phase(),
            &ids.1,
            "ready",
            json!({ "summary": "Implemented add()" }),
        )
        .await,
        call_in_phase(
            &server,
            &fixture.run_id,
            sample_reviewing_phase(),
            &ids.2,
            "submit_review",
            json!({ "summary": "One blocker", "findings": [sample_finding("off by one")] }),
        )
        .await,
        call_in_phase(
            &server,
            &fixture.run_id,
            sample_deciding_phase(),
            &ids.0,
            "send_back",
            json!({ "feedback": "Fix F1" }),
        )
        .await,
        call_in_phase(
            &server,
            &fixture.run_id,
            sample_reviewing_phase_in(kratos_protocol::crews::Round::new(2).unwrap()),
            &ids.2,
            "submit_review",
            json!({ "summary": "All clear", "findings": [], "resolved_finding_ids": ["F1"] }),
        )
        .await,
        call_in_phase(
            &server,
            &fixture.run_id,
            sample_deciding_phase(),
            &ids.0,
            "declare_done",
            json!({ "summary": "Ready for user" }),
        )
        .await,
    ];

    for (index, (body, is_error)) in results.iter().enumerate() {
        assert!(!is_error, "call {index} failed: {body}");
    }

    let run_id = fixture.run_id.clone();
    let (contracts, findings, feed) = server
        .store
        .call(move |store| {
            Ok::<_, kratos_store::StoreError>((
                store.contract_versions(&run_id)?,
                store.crew_findings(&run_id)?,
                store.crew_feed(&run_id)?,
            ))
        })
        .await
        .unwrap();

    assert_eq!(contracts.len(), 1);
    assert_eq!(contracts[0].contract["test_command"], "cargo test");

    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].finding_id, FindingId::new(1).unwrap());
    assert_eq!(findings[0].round, kratos_protocol::crews::Round::FIRST);
    assert_eq!(
        findings[0].payload["status"],
        json!({ "kind": "closed", "data": { "round": 2, "because": "fixed" } })
    );

    let feed_kinds: Vec<CrewFeedKind> = feed.iter().map(|entry| entry.kind).collect();
    assert_eq!(
        feed_kinds,
        [
            CrewFeedKind::SetContract,
            CrewFeedKind::DispatchBuilder,
            CrewFeedKind::Ready,
            CrewFeedKind::SubmitReview,
            CrewFeedKind::SendBack,
            CrewFeedKind::SubmitReview,
            CrewFeedKind::DeclareDone,
        ]
    );

    let mut action_names = Vec::new();
    for _ in 0..7 {
        let event = events.recv().await.unwrap();
        action_names.push(action_kind(&event.action));
    }
    assert_eq!(
        action_names,
        [
            "set_contract",
            "dispatch_builder",
            "ready",
            "submit_review",
            "send_back",
            "submit_review",
            "declare_done",
        ]
    );

    server.stop().await;
}

async fn call_as(
    home: &Path,
    port: u16,
    thread_id: &ThreadId,
    name: &'static str,
    arguments: Value,
) -> (Value, bool) {
    let home = home.to_path_buf();
    let thread_id = thread_id.clone();
    run_mcp(move || {
        let mut client = McpClient::start(&home, port, &thread_id);
        client.call_tool(name, arguments)
    })
    .await
    .unwrap()
}

async fn call_in_phase(
    server: &TestServer,
    run_id: &CrewRunId,
    phase: kratos_protocol::crews::Phase,
    thread_id: &ThreadId,
    name: &'static str,
    arguments: Value,
) -> (Value, bool) {
    set_run_state(&server.store, run_id, phase_state(phase)).await;
    call_as(&server.home_path, server.port, thread_id, name, arguments).await
}

async fn set_run_state(
    store: &StoreThread,
    run_id: &CrewRunId,
    state: kratos_protocol::crews::RunState,
) {
    let run_id = run_id.clone();
    store
        .call(move |store| {
            store
                .transition_crew_run::<&'static str>(&run_id, |run| {
                    Ok(CrewRun {
                        state: state.clone(),
                        ..run.clone()
                    })
                })
                .map(drop)
        })
        .await
        .unwrap();
}

fn phase_state(phase: kratos_protocol::crews::Phase) -> kratos_protocol::crews::RunState {
    kratos_protocol::crews::RunState::NoPrYet(kratos_protocol::crews::CrewWork::InPhase(phase))
}

fn sample_building_phase() -> kratos_protocol::crews::Phase {
    kratos_protocol::crews::Phase::Building {
        round: kratos_protocol::crews::Round::FIRST,
        parts: kratos_protocol::crews::NonEmpty::singleton(kratos_protocol::crews::PartRun {
            part_id: kratos_protocol::crews::PartId::new("part-1".to_owned()),
            builder: RosterSlotId::new("builder".to_owned()),
            state: kratos_protocol::crews::PartState::BuilderWorking(
                kratos_protocol::crews::AgentState::Running,
            ),
        }),
    }
}

fn sample_reviewing_phase() -> kratos_protocol::crews::Phase {
    sample_reviewing_phase_in(kratos_protocol::crews::Round::FIRST)
}

fn sample_reviewing_phase_in(
    round: kratos_protocol::crews::Round,
) -> kratos_protocol::crews::Phase {
    kratos_protocol::crews::Phase::Reviewing {
        round,
        reviewer: kratos_protocol::crews::AgentState::Running,
    }
}

fn sample_deciding_phase() -> kratos_protocol::crews::Phase {
    kratos_protocol::crews::Phase::DecidingAfterReview {
        round: kratos_protocol::crews::Round::FIRST,
        decider: kratos_protocol::crews::AgentState::Running,
    }
}

#[tokio::test]
async fn malformed_retry_resets_after_failure() {
    let server = TestServer::start().await;
    let fixture = server.seed_fixture().await;
    set_run_state(
        &server.store,
        &fixture.run_id,
        phase_state(sample_reviewing_phase()),
    )
    .await;

    let (home, port) = (server.home_path.clone(), server.port);
    let reviewer_id = fixture.reviewer.id.clone();
    let (first, second, third) = run_mcp(move || {
        let mut reviewer = McpClient::start(&home, port, &reviewer_id);
        let first = reviewer.call_tool("submit_review", json!({ "summary": "missing findings" }));
        let second = reviewer.call_tool("submit_review", json!({ "summary": "still bad" }));
        let third = reviewer.call_tool("submit_review", json!({ "summary": "next attempt bad" }));
        (first, second, third)
    })
    .await
    .unwrap();

    assert_eq!(first.0["status"], "retry_malformed", "{}", first.0);
    assert_eq!(second.0["status"], "failed_malformed", "{}", second.0);
    assert_eq!(third.0["status"], "retry_malformed", "{}", third.0);
    assert_eq!(third.0["retriesRemaining"], 1);
    server.stop().await;
}

#[tokio::test]
async fn submit_review_refuses_unknown_or_self_resolved_ids_and_corrupt_findings_fail_closed() {
    let server = TestServer::start().await;
    let fixture = server.seed_fixture().await;
    let (home, port) = (server.home_path.clone(), server.port);
    let rev_id = fixture.reviewer.id.clone();
    let orch_id = fixture.orchestrator.id.clone();

    let (body, is_error) = call_in_phase(
        &server,
        &fixture.run_id,
        sample_reviewing_phase(),
        &rev_id,
        "submit_review",
        json!({
            "summary": "Self-resolving typo",
            "findings": [sample_finding("brand new bug")],
            "resolved_finding_ids": ["F1"]
        }),
    )
    .await;
    assert!(
        is_error,
        "resolving newly added F1 in same call must fail: {body}"
    );

    let run_id = fixture.run_id.clone();
    let findings = server
        .store
        .call(move |store| store.crew_findings(&run_id))
        .await
        .unwrap();
    assert!(
        findings.is_empty(),
        "refused submit_review must not write partial findings: {findings:?}"
    );

    let run_id = fixture.run_id.clone();
    server
        .store
        .call(move |store| {
            store.upsert_crew_finding(
                &run_id,
                &kratos_store::NewCrewFinding {
                    finding_id: FindingId::new(1).unwrap(),
                    round: kratos_protocol::crews::Round::FIRST,
                    payload: json!({ "corrupt": true }),
                },
            )
        })
        .await
        .unwrap();

    set_run_state(
        &server.store,
        &fixture.run_id,
        phase_state(sample_deciding_phase()),
    )
    .await;
    let (body, is_error) = call_as(
        &home,
        port,
        &orch_id,
        "declare_done",
        json!({ "summary": "Should fail closed" }),
    )
    .await;
    assert!(
        is_error,
        "corrupt finding JSON must not fail open as 0 blockers: {body}"
    );
    server.stop().await;
}

#[tokio::test]
async fn tools_are_refused_in_the_wrong_step_or_after_run_ended() {
    let server = TestServer::start().await;
    let fixture = server.seed_fixture().await;

    let (home, port) = (server.home_path.clone(), server.port);
    let ids = (
        fixture.orchestrator.id.clone(),
        fixture.builder.id.clone(),
        fixture.reviewer.id.clone(),
    );
    let wrong_step = run_mcp({
        let ids = ids.clone();
        move || {
            let mut orch = McpClient::start(&home, port, &ids.0);
            let mut builder = McpClient::start(&home, port, &ids.1);
            let mut reviewer = McpClient::start(&home, port, &ids.2);
            (
                builder.call_tool("ready", json!({ "summary": "too early" })),
                reviewer.call_tool("submit_review", json!({ "summary": "ok", "findings": [] })),
                orch.call_tool("send_back", json!({ "feedback": "no review yet" })),
                orch.call_tool("declare_done", json!({ "summary": "not reviewed" })),
            )
        }
    })
    .await
    .unwrap();
    for (label, (body, is_error)) in [
        ("ready in WritingPlan", wrong_step.0),
        ("submit_review in WritingPlan", wrong_step.1),
        ("send_back in WritingPlan", wrong_step.2),
        ("declare_done in WritingPlan", wrong_step.3),
    ] {
        assert!(is_error, "{label} should be refused: {body}");
    }

    set_run_state(
        &server.store,
        &fixture.run_id,
        kratos_protocol::crews::RunState::NoPrYet(kratos_protocol::crews::CrewWork::Finished),
    )
    .await;
    let (home, port) = (server.home_path.clone(), server.port);
    let ids_finished = ids.clone();
    let finished_done = run_mcp(move || {
        let mut orch = McpClient::start(&home, port, &ids_finished.0);
        orch.call_tool("declare_done", json!({ "summary": "already finished" }))
    })
    .await
    .unwrap();
    assert!(
        finished_done.1,
        "declare_done when Finished should be refused: {}",
        finished_done.0
    );

    set_run_state(
        &server.store,
        &fixture.run_id,
        kratos_protocol::crews::RunState::Ended {
            ended_in: kratos_protocol::crews::PhaseSnapshot::WritingPlan,
            reason: kratos_protocol::crews::EndReason::StoppedByYou,
        },
    )
    .await;
    let (home, port) = (server.home_path.clone(), server.port);
    let after_end = run_mcp(move || {
        let mut orch = McpClient::start(&home, port, &ids.0);
        let mut builder = McpClient::start(&home, port, &ids.1);
        let mut reviewer = McpClient::start(&home, port, &ids.2);
        (
            orch.call_tool("set_contract", json!({ "test_command": "cargo test" })),
            orch.call_tool("dispatch_builder", json!({ "instructions": "go" })),
            builder.call_tool("ready", json!({ "summary": "done" })),
            reviewer.call_tool("submit_review", json!({ "summary": "ok", "findings": [] })),
            orch.call_tool("send_back", json!({ "feedback": "fix" })),
            orch.call_tool("declare_done", json!({ "summary": "done" })),
        )
    })
    .await
    .unwrap();
    for (label, (body, is_error)) in [
        ("set_contract after end", after_end.0),
        ("dispatch_builder after end", after_end.1),
        ("ready after end", after_end.2),
        ("submit_review after end", after_end.3),
        ("send_back after end", after_end.4),
        ("declare_done after end", after_end.5),
    ] {
        assert!(is_error, "{label} should be refused: {body}");
    }
    server.stop().await;
}

fn action_kind(action: &CrewToolAction) -> &'static str {
    match action {
        CrewToolAction::SetContract { .. } => "set_contract",
        CrewToolAction::AskContractChange => "propose_contract_change",
        CrewToolAction::DispatchBuilder { .. } => "dispatch_builder",
        CrewToolAction::DisputeFinding { .. } => "dispute_finding",
        CrewToolAction::Ready { .. } => "ready",
        CrewToolAction::SubmitReview { .. } => "submit_review",
        CrewToolAction::SendBack { .. } => "send_back",
        CrewToolAction::DeclareDone { .. } => "declare_done",
        CrewToolAction::MalformedFailed { .. } => "malformed_failed",
    }
}
