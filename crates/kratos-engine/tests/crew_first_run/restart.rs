use kratos_protocol::crews::CrewRules;

use super::*;

pub(super) type RunTask = tokio::task::JoinHandle<Result<CrewRunResult, CrewRunnerError>>;

const RESTARTED: &str = "Kratos restarted while this step was in progress";

struct SavedDatabase(Vec<(PathBuf, Vec<u8>)>);

impl SavedDatabase {
    fn read(kratos_home: &Path) -> SavedDatabase {
        let files = ["kratos.db", "kratos.db-wal"];
        SavedDatabase(
            files
                .iter()
                .map(|name| kratos_home.join(name))
                .filter(|path| path.exists())
                .map(|path| (path.clone(), fs::read(&path).unwrap()))
                .collect(),
        )
    }

    fn put_back(self, kratos_home: &Path) {
        for name in ["kratos.db", "kratos.db-wal", "kratos.db-shm"] {
            let _ = fs::remove_file(kratos_home.join(name));
        }
        for (path, content) in self.0 {
            fs::write(path, content).unwrap();
        }
    }
}

impl TestRig {
    pub(super) async fn crash_and_reopen(self, run_task: &RunTask) -> TestRig {
        run_task.abort();
        poll_until(|| async {
            if run_task.is_finished() {
                Ok(())
            } else {
                Err("the crew's task is still running".to_owned())
            }
        })
        .await;
        self.crash_engine_and_reopen().await
    }

    async fn crash_engine_and_reopen(self) -> TestRig {
        self.crew_runs.stop().await;
        let at_crash = SavedDatabase::read(&self.kratos_home);
        let (root, clock) = self.close().await;
        at_crash.put_back(&root.path().join("kratos"));
        TestRig::open(root, clock).await
    }

    pub(super) async fn quit_and_reopen(self) -> TestRig {
        self.crew_runs.stop().await;
        let (root, clock) = self.close().await;
        TestRig::open(root, clock).await
    }

    async fn write_the_history_real_claude_keeps(&self) {
        for launch in self.launches() {
            let lookup = launch.thread_id();
            let thread = self
                .ctx
                .store
                .call(move |store| store.provider_thread(&lookup))
                .await
                .unwrap();
            let history = kratos_claude_client::transcript_path(
                &self.root.path().join("home"),
                Path::new(&thread.folder),
                launch.session_id().parse().unwrap(),
            );
            fs::create_dir_all(history.parent().unwrap()).unwrap();
            fs::write(history, "").unwrap();
        }
    }

    async fn close(self) -> (TempDir, Arc<ManualClock>) {
        self.write_the_history_real_claude_keeps().await;
        let TestRig {
            root,
            clock,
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
        poll_until(|| async {
            if store_worker.is_finished() {
                Ok(())
            } else {
                Err("the store is still open".to_owned())
            }
        })
        .await;
        (root, clock)
    }

    pub(super) async fn stored_run(&self, run_id: &CrewRunId) -> kratos_store::StoredCrewRun {
        let lookup = run_id.clone();
        self.ctx
            .store
            .call(move |store| store.crew_run(&lookup))
            .await
            .unwrap()
    }

    pub(super) async fn feed(&self, run_id: &CrewRunId) -> Vec<kratos_store::CrewFeedEntry> {
        let lookup = run_id.clone();
        self.ctx
            .store
            .call(move |store| store.crew_feed(&lookup))
            .await
            .unwrap()
    }

    pub(super) async fn paused_phase(&self, run_id: &CrewRunId) -> Phase {
        match self.stored_run(run_id).await.run.state {
            RunState::NoPrYet(CrewWork::PausedByRestart { phase }) => phase,
            other => panic!("expected a crew paused by the restart, got {other:?}"),
        }
    }

    pub(super) async fn resume_status(&self, run_id: &CrewRunId) -> u16 {
        self.resume_as(self.client.clone(), run_id).await
    }

    async fn resume_as(&self, client: Client, run_id: &CrewRunId) -> u16 {
        let route = routes::crew_resume(run_id);
        tokio::task::spawn_blocking(move || client.post(&route, &json!({})).unwrap().status)
            .await
            .unwrap()
    }

    async fn launch_at(&self, index: usize) -> Launch {
        poll_until(|| async {
            self.launches()
                .get(index)
                .cloned()
                .ok_or_else(|| format!("waiting for fake-claude launch {}", index + 1))
        })
        .await
    }

    pub(super) async fn assert_nothing_launches(&self, launched: usize) {
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(
            self.launches().len(),
            launched,
            "an agent started by itself"
        );
    }

    pub(super) async fn wait_for_state(
        &self,
        run_id: &CrewRunId,
        wanted: impl Fn(&RunState) -> bool,
    ) {
        poll_until(|| async {
            let state = self.stored_run(run_id).await.run.state;
            if wanted(&state) {
                Ok(())
            } else {
                Err(format!("still in {state:?}"))
            }
        })
        .await;
    }
}

pub(super) struct Agent {
    pub(super) launch: Launch,
    seen: HashSet<String>,
    pub(super) message: String,
    pub(super) text: String,
}

impl Agent {
    pub(super) async fn started(rig: &TestRig, index: usize, role: CrewRole) -> Agent {
        let launch = rig.launch_at(index).await;
        assert_eq!(rig.role_of(&launch.thread_id()).await.1, role);
        let mut seen = HashSet::new();
        let (message, text) = next_user_message(&launch, &mut seen).await;
        emit_init(&launch).await;
        Agent {
            launch,
            seen,
            message,
            text,
        }
    }

    pub(super) async fn next_message(&mut self) {
        let (message, text) = next_user_message(&self.launch, &mut self.seen).await;
        self.message = message;
        self.text = text;
    }

    pub(super) async fn call(&self, rig: &TestRig, tool: &str, arguments: Value) {
        rig.call_crew_tool(&self.launch.thread_id(), tool, arguments)
            .await;
    }

    pub(super) async fn finish(&self) {
        emit_accept_and_finish(&self.launch, &self.message).await;
    }

    async fn write_app(&self, rig: &TestRig, text: &str) {
        let folder = find_builder_worktree(&rig.ctx.store, &self.launch.thread_id()).await;
        fs::write(folder.join("app.txt"), text).unwrap();
    }

    pub(super) async fn ready(&self, rig: &TestRig) {
        self.call(rig, "ready", json!({ "summary": "Built it" }))
            .await;
        self.finish().await;
    }

    async fn dispatch(&self, rig: &TestRig, test_command: &str) {
        self.dispatch_with(rig, json!({ "test_command": test_command }))
            .await;
    }

    pub(super) async fn dispatch_with(&self, rig: &TestRig, contract: Value) {
        self.call(rig, "set_contract", contract).await;
        let instructions = json!({ "instructions": "Update app.txt." });
        self.call(rig, "dispatch_builder", instructions).await;
        self.finish().await;
    }
}

pub(super) async fn launch_crew(
    rig: &TestRig,
    permission: Permission,
) -> (RunTask, CrewRunId, Agent) {
    let config = rig.launch_config_with_permission("Greet people.", "greet", permission);
    launch_config(rig, config).await
}

async fn launch_config(rig: &TestRig, config: CrewLaunchConfig) -> (RunTask, CrewRunId, Agent) {
    let ctx = rig.ctx.clone();
    let run_task = tokio::spawn(async move { CrewRunner::start_and_run(&ctx, config).await });
    let orchestrator = Agent::started(rig, 0, CrewRole::Orchestrator).await;
    let (run_id, _) = rig.role_of(&orchestrator.launch.thread_id()).await;
    (run_task, run_id, orchestrator)
}

pub(super) async fn crew_with_builder(
    rig: &TestRig,
    test_command: &str,
    permission: Permission,
) -> (RunTask, CrewRunId, Agent, Agent) {
    crew_with_rules(rig, test_command, permission, CrewRules::default()).await
}

pub(super) async fn crew_with_rules(
    rig: &TestRig,
    test_command: &str,
    permission: Permission,
    rules: CrewRules,
) -> (RunTask, CrewRunId, Agent, Agent) {
    let config = rig.launch_config_with_permission("Greet people.", "greet", permission);
    let config = CrewLaunchConfig { rules, ..config };
    let (run_task, run_id, orchestrator) = launch_config(rig, config).await;
    orchestrator.dispatch(rig, test_command).await;
    let builder = Agent::started(rig, 1, CrewRole::Builder).await;
    (run_task, run_id, orchestrator, builder)
}

async fn review_and_finish(rig: &TestRig, run_id: &CrewRunId, reviewer_launch: usize) {
    let reviewer = Agent::started(rig, reviewer_launch, CrewRole::Reviewer).await;
    let clean = json!({ "summary": "Looks right", "findings": [] });
    reviewer.call(rig, "submit_review", clean).await;
    reviewer.finish().await;
    let orchestrator = Agent::started(rig, reviewer_launch + 1, CrewRole::Orchestrator).await;
    declare_done(rig, run_id, &orchestrator).await;
}

pub(super) async fn declare_done(rig: &TestRig, run_id: &CrewRunId, orchestrator: &Agent) {
    orchestrator
        .call(rig, "declare_done", json!({ "summary": "Done" }))
        .await;
    orchestrator.finish().await;
    rig.wait_for_state(run_id, |state| {
        *state == RunState::NoPrYet(CrewWork::Finished)
    })
    .await;
}

#[tokio::test]
async fn a_crew_writing_its_plan_waits_after_a_restart_and_finishes_once_resumed() {
    let rig = TestRig::start(pass_command()).await;
    let (run_task, run_id, orchestrator) = launch_crew(&rig, Permission::FullAccess).await;
    let plan_path = kratos_engine::crews::run_plan_path(&rig.kratos_home, &run_id);
    fs::write(&plan_path, "# Half a plan\n").unwrap();
    emit_accept(&orchestrator.launch, &orchestrator.message).await;

    let rig = rig.crash_and_reopen(&run_task).await;
    assert_eq!(
        rig.paused_phase(&run_id).await,
        Phase::WritingPlan(AgentState::Running)
    );
    rig.assert_nothing_launches(1).await;

    let as_agent = rig.agent(&orchestrator.launch.thread_id());
    assert_eq!(rig.resume_as(as_agent, &run_id).await, 403);
    assert_eq!(rig.resume_status(&run_id).await, 200);
    assert_eq!(rig.resume_status(&run_id).await, 409);
    let kinds: Vec<_> = rig.feed(&run_id).await.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [CrewFeedKind::PausedByRestart, CrewFeedKind::ResumedByUser]
    );

    let orchestrator = Agent::started(&rig, 1, CrewRole::Orchestrator).await;
    assert!(
        orchestrator.text.contains(RESTARTED),
        "{}",
        orchestrator.text
    );
    assert!(orchestrator.text.contains("Greet people."));
    assert_eq!(fs::read_to_string(&plan_path).unwrap(), "# Half a plan\n");
    orchestrator.dispatch(&rig, pass_command()).await;
    let builder = Agent::started(&rig, 2, CrewRole::Builder).await;
    assert!(!builder.text.contains(RESTARTED), "{}", builder.text);
    builder.write_app(&rig, "hello\n").await;
    builder.ready(&rig).await;
    let reviewer = Agent::started(&rig, 3, CrewRole::Reviewer).await;
    let clean = json!({ "summary": "Looks right", "findings": [] });
    reviewer.call(&rig, "submit_review", clean).await;
    reviewer.finish().await;
    let mut orchestrator = orchestrator;
    orchestrator.next_message().await;
    declare_done(&rig, &run_id, &orchestrator).await;
    rig.stop().await;
}

#[tokio::test]
async fn a_usage_limit_that_resets_after_a_restart_wakes_nobody_until_resume() {
    let rig = TestRig::start(pass_command()).await;
    let (run_task, run_id, _, builder) =
        crew_with_builder(&rig, pass_command(), Permission::FullAccess).await;
    fake_rpc(
        builder.launch.port,
        "test/usage",
        json!({
            "fiveHour": { "utilization": 0, "resetsAt": measured(RESET + 5 * HOUR) },
            "sevenDay": { "utilization": 7, "resetsAt": measured(RESET + 100 * HOUR) }
        }),
    )
    .await
    .unwrap();
    emit_limit_stop(&builder.launch, &builder.message).await;
    rig.clock.wait_for_wake_up_at(at(RESET)).await;
    rig.wait_for_state(&run_id, |state| {
        matches!(
            state,
            RunState::NoPrYet(CrewWork::InPhase(Phase::Building { parts, .. }))
                if matches!(
                    parts.head().state,
                    PartState::BuilderWorking(AgentState::PausedForUsageLimit { .. })
                )
        )
    })
    .await;

    let rig = rig.crash_and_reopen(&run_task).await;
    let Phase::Building { parts, .. } = rig.paused_phase(&run_id).await else {
        panic!("the crew was building");
    };
    assert_eq!(
        parts.head().state,
        PartState::BuilderWorking(AgentState::Running)
    );
    let open = rig
        .ctx
        .store
        .call(|store| store.open_continuations())
        .await
        .unwrap();
    assert_eq!(open, []);
    rig.clock.advance_to(at(RESET + 1));
    rig.assert_nothing_launches(2).await;

    assert_eq!(rig.resume_status(&run_id).await, 200);
    let builder = Agent::started(&rig, 2, CrewRole::Builder).await;
    assert!(builder.text.contains(RESTARTED), "{}", builder.text);
    assert!(builder.text.contains("Update app.txt."), "{}", builder.text);
    builder.write_app(&rig, "hello\n").await;
    builder.ready(&rig).await;
    review_and_finish(&rig, &run_id, 3).await;
    rig.stop().await;
}

#[tokio::test]
async fn a_restart_closes_the_decision_a_role_was_waiting_for() {
    let rig = TestRig::start(pass_command()).await;
    let (run_task, run_id, orchestrator, builder) =
        crew_with_builder(&rig, pass_command(), Permission::AskMe).await;
    emit_accept(&builder.launch, &builder.message).await;
    fake_rpc(
        builder.launch.port,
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
    let asked = wait_for_approval_id(&rig, &run_id).await;

    let rig = rig.crash_and_reopen(&run_task).await;
    rig.paused_phase(&run_id).await;
    let crew_thread = orchestrator.launch.thread_id();
    let events = rig
        .ctx
        .store
        .call(move |store| store.events_after(&crew_thread, Seq::BEFORE_FIRST, usize::MAX))
        .await
        .unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.event,
        ThreadEventBody::CrewApprovalResolved { approval_id, .. } if *approval_id == asked
    )));

    assert_eq!(rig.resume_status(&run_id).await, 200);
    let builder = Agent::started(&rig, 2, CrewRole::Builder).await;
    builder.write_app(&rig, "hello\n").await;
    builder.ready(&rig).await;
    review_and_finish(&rig, &run_id, 3).await;
    rig.stop().await;
}

#[tokio::test]
async fn a_builder_that_had_reported_ready_is_not_asked_again() {
    let rig = TestRig::start(pass_command()).await;
    let (run_task, run_id, _, builder) =
        crew_with_builder(&rig, pass_command(), Permission::FullAccess).await;
    builder.write_app(&rig, "hello\n").await;
    emit_accept(&builder.launch, &builder.message).await;
    let summary = json!({ "summary": "Built it" });
    builder.call(&rig, "ready", summary).await;

    let rig = rig.crash_and_reopen(&run_task).await;
    assert_eq!(rig.resume_status(&run_id).await, 200);
    review_and_finish(&rig, &run_id, 2).await;
    let lookup = run_id.clone();
    let commits = rig
        .ctx
        .store
        .call(move |store| store.crew_commits(&lookup))
        .await
        .unwrap();
    assert_eq!(commits.len(), 1);
    let committed = format!("{}:app.txt", commits[0].commit_sha);
    assert_eq!(git(&rig.repo, &["show", &committed]), "hello");
    rig.stop().await;
}

#[tokio::test]
async fn failed_checks_before_a_restart_still_count_towards_the_limit() {
    let rig = TestRig::start(fail_command()).await;
    let (run_task, run_id, _, mut builder) =
        crew_with_builder(&rig, fail_command(), Permission::FullAccess).await;
    builder.ready(&rig).await;
    builder.next_message().await;
    builder.ready(&rig).await;
    builder.next_message().await;

    let rig = rig.crash_and_reopen(&run_task).await;
    assert_eq!(rig.resume_status(&run_id).await, 200);
    let builder = Agent::started(&rig, 2, CrewRole::Builder).await;
    builder.ready(&rig).await;
    let tripped = RunState::NoPrYet(CrewWork::PausedByBreaker {
        paused_in: PhaseSnapshot::AutoCheck(Round::FIRST),
        trip: BreakerTrip::TooManyCheckFailures,
    });
    rig.wait_for_state(&run_id, |state| *state == tripped).await;

    let rig = rig.crash_engine_and_reopen().await;
    assert_eq!(rig.stored_run(&run_id).await.run.state, tripped);
    assert_eq!(rig.resume_status(&run_id).await, 409);
    rig.stop().await;
}

pub(super) fn check_that_hangs_until(marker: &Path) -> String {
    let marker = marker.display();
    if cfg!(windows) {
        format!("if not exist {marker} ping -n 60 127.0.0.1")
    } else {
        format!("test -e {marker} || sleep 60")
    }
}

#[tokio::test]
async fn tests_that_were_running_run_again_after_resume() {
    let rig = TestRig::start(pass_command()).await;
    let marker = rig.root.path().join("go");
    let command = check_that_hangs_until(&marker);
    let (run_task, run_id, _, builder) =
        crew_with_builder(&rig, &command, Permission::FullAccess).await;
    builder.ready(&rig).await;
    rig.wait_for_state(&run_id, |state| {
        matches!(
            state,
            RunState::NoPrYet(CrewWork::InPhase(Phase::AutoCheck { .. }))
        )
    })
    .await;

    let rig = rig.crash_and_reopen(&run_task).await;
    assert_eq!(
        rig.paused_phase(&run_id).await,
        Phase::AutoCheck {
            round: Round::FIRST
        }
    );
    fs::write(&marker, "").unwrap();
    assert_eq!(rig.resume_status(&run_id).await, 200);
    review_and_finish(&rig, &run_id, 2).await;
    rig.stop().await;
}

#[tokio::test]
async fn restarts_in_review_and_after_the_decision_keep_findings_rounds_and_commits() {
    let rig = TestRig::start(pass_command()).await;
    let (run_task, run_id, _, builder) =
        crew_with_builder(&rig, pass_command(), Permission::FullAccess).await;
    builder.write_app(&rig, "r1-buggy\n").await;
    builder.ready(&rig).await;
    let reviewer = Agent::started(&rig, 2, CrewRole::Reviewer).await;
    let found = json!({ "summary": "Found F1", "findings": [sample_finding("buggy")] });
    reviewer.call(&rig, "submit_review", found).await;

    let rig = rig.crash_and_reopen(&run_task).await;
    assert_eq!(rig.resume_status(&run_id).await, 200);
    let orchestrator = Agent::started(&rig, 3, CrewRole::Orchestrator).await;
    assert!(
        orchestrator.text.contains("Found F1"),
        "{}",
        orchestrator.text
    );
    let fix = json!({ "feedback": "Fix F1 properly" });
    orchestrator.call(&rig, "send_back", fix).await;

    let rig = rig.crash_engine_and_reopen().await;
    assert_eq!(rig.resume_status(&run_id).await, 200);
    let builder = Agent::started(&rig, 4, CrewRole::Builder).await;
    assert!(builder.text.contains("Fix F1 properly"), "{}", builder.text);
    builder.write_app(&rig, "r2-fixed\n").await;
    builder.ready(&rig).await;
    Agent::started(&rig, 5, CrewRole::Reviewer).await;

    let rig = rig.crash_engine_and_reopen().await;
    let round_two = Round::new(2).unwrap();
    assert_eq!(
        rig.paused_phase(&run_id).await,
        Phase::Reviewing {
            round: round_two,
            reviewer: AgentState::Running
        }
    );
    assert_eq!(rig.resume_status(&run_id).await, 200);
    let reviewer = Agent::started(&rig, 6, CrewRole::Reviewer).await;
    assert!(reviewer.text.contains("-r1-buggy"), "{}", reviewer.text);
    assert!(reviewer.text.contains("+r2-fixed"), "{}", reviewer.text);
    let resolved = json!({ "summary": "Fixed", "findings": [], "resolved_finding_ids": ["F1"] });
    reviewer.call(&rig, "submit_review", resolved).await;
    reviewer.finish().await;
    let orchestrator = Agent::started(&rig, 7, CrewRole::Orchestrator).await;
    declare_done(&rig, &run_id, &orchestrator).await;

    let lookup = run_id.clone();
    let findings = rig
        .ctx
        .store
        .call(move |store| store.crew_findings(&lookup))
        .await
        .unwrap();
    assert_eq!(findings.len(), 1);
    let rig = rig.quit_and_reopen().await;
    assert_eq!(
        rig.stored_run(&run_id).await.run.state,
        RunState::NoPrYet(CrewWork::Finished)
    );
    rig.stop().await;
}

async fn assert_resume_leaves_the_crew_paused(rig: &TestRig, run_id: &CrewRunId, why: &str) {
    assert_eq!(rig.resume_status(run_id).await, 200);
    poll_until(|| async {
        let feed = rig.feed(run_id).await;
        let last = feed.last().unwrap();
        if last.kind == CrewFeedKind::PausedByRestart && last.summary.contains(why) {
            Ok(())
        } else {
            Err(format!("the feed ends with {last:?}"))
        }
    })
    .await;
    rig.paused_phase(run_id).await;
    rig.assert_nothing_launches(2).await;
}

#[tokio::test]
async fn a_missing_builder_folder_keeps_the_crew_paused_and_says_why() {
    let rig = TestRig::start(pass_command()).await;
    let (run_task, run_id, _, builder) =
        crew_with_builder(&rig, pass_command(), Permission::FullAccess).await;
    let folder = find_builder_worktree(&rig.ctx.store, &builder.launch.thread_id()).await;
    let rig = rig.crash_and_reopen(&run_task).await;
    fs::remove_dir_all(&folder).unwrap();
    let name = folder.file_name().unwrap().to_string_lossy().into_owned();
    assert_resume_leaves_the_crew_paused(&rig, &run_id, &name).await;
    rig.stop().await;
}

#[tokio::test]
async fn a_builder_folder_on_another_branch_keeps_the_crew_paused_until_it_is_switched_back() {
    let rig = TestRig::start(pass_command()).await;
    let (run_task, run_id, _, builder) =
        crew_with_builder(&rig, pass_command(), Permission::FullAccess).await;
    let folder = find_builder_worktree(&rig.ctx.store, &builder.launch.thread_id()).await;
    let rig = rig.crash_and_reopen(&run_task).await;
    git(&folder, &["checkout", "-b", "elsewhere"]);
    let why = "on branch elsewhere, not greet";
    assert_resume_leaves_the_crew_paused(&rig, &run_id, why).await;

    git(&folder, &["checkout", "greet"]);
    assert_eq!(rig.resume_status(&run_id).await, 200);
    let builder = Agent::started(&rig, 2, CrewRole::Builder).await;
    builder.write_app(&rig, "hello\n").await;
    builder.ready(&rig).await;
    review_and_finish(&rig, &run_id, 3).await;
    rig.stop().await;
}

#[tokio::test]
async fn changes_made_while_paused_in_the_tests_are_committed_before_the_tests_run_again() {
    let rig = TestRig::start(pass_command()).await;
    let marker = rig.root.path().join("go");
    let command = check_that_hangs_until(&marker);
    let (run_task, run_id, _, builder) =
        crew_with_builder(&rig, &command, Permission::FullAccess).await;
    builder.write_app(&rig, "broken\n").await;
    builder.ready(&rig).await;
    rig.wait_for_state(&run_id, |state| {
        matches!(
            state,
            RunState::NoPrYet(CrewWork::InPhase(Phase::AutoCheck { .. }))
        )
    })
    .await;

    let rig = rig.crash_and_reopen(&run_task).await;
    fs::write(&marker, "").unwrap();
    builder.write_app(&rig, "fixed\n").await;
    assert_eq!(rig.resume_status(&run_id).await, 200);
    let reviewer = Agent::started(&rig, 2, CrewRole::Reviewer).await;
    assert!(reviewer.text.contains("+fixed"), "{}", reviewer.text);
    assert_eq!(git(&rig.repo, &["show", "greet:app.txt"]), "fixed");
    rig.stop().await;
}

#[tokio::test]
async fn a_message_still_queued_at_the_restart_becomes_a_draft_and_the_feed_says_so() {
    let rig = TestRig::start(pass_command()).await;
    let (run_task, run_id, _, builder) =
        crew_with_builder(&rig, pass_command(), Permission::FullAccess).await;
    emit_accept(&builder.launch, &builder.message).await;
    let builder_id = builder.launch.thread_id();
    let sent = send_to(&rig, &builder_id, "Use British spelling").await;
    assert!(sent < 300);

    let rig = rig.crash_and_reopen(&run_task).await;
    let drafts = rig
        .ctx
        .store
        .call(move |store| store.drafts(&builder_id))
        .await
        .unwrap();
    assert_eq!(drafts.len(), 1);
    let feed = rig.feed(&run_id).await;
    let paused = &feed.last().unwrap().summary;
    assert!(paused.contains("are now drafts"), "{paused}");
    rig.stop().await;
}

#[tokio::test]
async fn a_plan_deleted_while_paused_is_written_back_from_the_saved_copy() {
    let rig = TestRig::start(pass_command()).await;
    let (run_task, run_id, orchestrator) = launch_crew(&rig, Permission::FullAccess).await;
    let plan_path = kratos_engine::crews::run_plan_path(&rig.kratos_home, &run_id);
    fs::write(&plan_path, "# Greet people\n").unwrap();
    orchestrator.dispatch(&rig, pass_command()).await;
    Agent::started(&rig, 1, CrewRole::Builder).await;

    let rig = rig.crash_and_reopen(&run_task).await;
    fs::remove_file(&plan_path).unwrap();
    assert_eq!(rig.resume_status(&run_id).await, 200);
    let builder = Agent::started(&rig, 2, CrewRole::Builder).await;
    assert!(builder.text.contains("# Greet people"), "{}", builder.text);
    assert_eq!(fs::read_to_string(&plan_path).unwrap(), "# Greet people\n");
    rig.stop().await;
}

#[tokio::test]
async fn resume_waits_for_a_missing_provider_instead_of_ending_the_crew() {
    let rig = TestRig::start(pass_command()).await;
    let (run_task, run_id, _, _) =
        crew_with_builder(&rig, pass_command(), Permission::FullAccess).await;
    let rig = rig.crash_and_reopen(&run_task).await;
    let mut without_claude = rig.ctx.clone();
    without_claude.providers.claude = Err("Claude is not installed".to_owned()).into();
    let refused = CrewRuns::new(without_claude).resume(run_id.clone()).await;
    assert!(
        matches!(refused, Err(CrewRunnerError::Unavailable(_))),
        "{refused:?}"
    );
    rig.paused_phase(&run_id).await;
    assert_eq!(rig.resume_status(&run_id).await, 200);
    Agent::started(&rig, 2, CrewRole::Builder).await;
    rig.stop().await;
}

pub(super) async fn send_to(rig: &TestRig, thread_id: &ThreadId, text: &str) -> u16 {
    let (client, route) = (rig.client.clone(), routes::thread_messages(thread_id));
    let message = json!({ "input": [{ "type": "text", "text": text }] });
    tokio::task::spawn_blocking(move || client.post(&route, &message).unwrap().status)
        .await
        .unwrap()
}

#[tokio::test]
async fn quitting_normally_pauses_a_resumed_crew_instead_of_ending_it() {
    let rig = TestRig::start(pass_command()).await;
    let (run_task, run_id, _, _) =
        crew_with_builder(&rig, pass_command(), Permission::FullAccess).await;
    let rig = rig.crash_and_reopen(&run_task).await;
    assert_eq!(rig.resume_status(&run_id).await, 200);
    let builder = Agent::started(&rig, 2, CrewRole::Builder).await;
    emit_accept(&builder.launch, &builder.message).await;

    let rig = rig.quit_and_reopen().await;
    rig.paused_phase(&run_id).await;
    rig.assert_nothing_launches(3).await;
    assert_eq!(rig.resume_status(&run_id).await, 200);
    let builder = Agent::started(&rig, 3, CrewRole::Builder).await;
    builder.write_app(&rig, "hello\n").await;
    builder.ready(&rig).await;
    review_and_finish(&rig, &run_id, 4).await;
    rig.stop().await;
}

#[tokio::test]
async fn resume_is_refused_while_a_crew_agent_answers_the_user() {
    let rig = TestRig::start(pass_command()).await;
    let (run_task, run_id, _, builder) =
        crew_with_builder(&rig, pass_command(), Permission::FullAccess).await;
    let rig = rig.crash_and_reopen(&run_task).await;
    let builder_id = builder.launch.thread_id();
    assert!(send_to(&rig, &builder_id, "How far did you get?").await < 300);
    let answering = Agent::started(&rig, 2, CrewRole::Builder).await;
    emit_accept(&answering.launch, &answering.message).await;
    poll_until(|| async {
        let lookup = builder_id.clone();
        let thread = rig
            .ctx
            .store
            .call(move |store| store.provider_thread(&lookup))
            .await
            .unwrap();
        thread
            .lifecycle
            .running_turn()
            .map(drop)
            .ok_or_else(|| "the Builder's turn has not started".to_owned())
    })
    .await;
    assert_eq!(rig.resume_status(&run_id).await, 409);
    rig.paused_phase(&run_id).await;
    rig.stop().await;
}

#[tokio::test]
async fn an_unreadable_crew_is_left_alone_and_the_others_are_still_paused() {
    let rig = TestRig::start(pass_command()).await;
    let new_run = |id: &str| kratos_store::NewCrewRun {
        id: CrewRunId::new(id.to_owned()),
        workspace_id: rig.workspace_id.clone(),
        title: "Add greeting".to_owned(),
        prompt: "Add a greeting.".to_owned(),
        crew_branch: id.to_owned(),
        base_commit: "abc123".to_owned(),
        run_dir: rig.root.path().join(id).to_string_lossy().into_owned(),
        run: CrewRun::start(
            CrewMembers::OrchestratorBuilderAndReviewer,
            std::num::NonZeroU8::MIN,
        ),
    };
    let (unreadable, readable) = (new_run("unreadable"), new_run("readable"));
    let (unreadable_id, readable_id) = (unreadable.id.clone(), readable.id.clone());
    rig.ctx
        .store
        .call(move |store| {
            store.create_crew_run(&unreadable)?;
            store.create_crew_run(&readable)
        })
        .await
        .unwrap();
    let database = rig.kratos_home.join("kratos.db");
    let stored_row = || {
        rusqlite::Connection::open(&database)
            .unwrap()
            .query_row(
                "SELECT run_state, updated_at FROM crew_runs WHERE id = 'unreadable'",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .unwrap()
    };
    rusqlite::Connection::open(&database)
        .unwrap()
        .execute(
            "UPDATE crew_runs SET run_state = '{\"from\":\"a later version\"}' \
             WHERE id = 'unreadable'",
            [],
        )
        .unwrap();
    let before = stored_row();

    let rig = rig.quit_and_reopen().await;

    rig.paused_phase(&readable_id).await;
    assert_eq!(stored_row(), before);
    assert!(rig.feed(&unreadable_id).await.is_empty());
    rig.stop().await;
}
