use kratos_protocol::crews::{BaseBranchCheck, ContractAnswer, CrewFeedKind};

use super::contract_change::{answer, assert_refused, feed_texts, open_question, propose};
use super::restart::{Agent, check_that_hangs_until, declare_done, launch_crew};
use super::*;

const TWO_PASSING: &str = "test saves ... ok\ntest loads ... ok\n";
const TWO_PASSING_XML: &str =
    r#"<testsuite><testcase name="saves"/><testcase name="loads"/></testsuite>"#;

fn show(file: &str) -> String {
    if cfg!(windows) {
        format!("type {file}")
    } else {
        format!("cat {file}")
    }
}

fn copy_if_there(from: &str, to: &str) -> String {
    if cfg!(windows) {
        format!("if exist {from} copy /Y {from} {to}")
    } else {
        format!("test ! -e {from} || cp {from} {to}")
    }
}

async fn rig_with_files(files: &[(&str, &str)]) -> TestRig {
    let rig = TestRig::start(pass_command()).await;
    for (path, text) in files {
        let path = rig.repo.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    git(&rig.repo, &["add", "."]);
    git(&rig.repo, &["commit", "-m", "old tests"]);
    rig
}

struct BuildingCrew {
    run_id: CrewRunId,
    orchestrator: Agent,
    builder: Agent,
    folder: PathBuf,
}

async fn building_crew(rig: &TestRig, contract: Value) -> BuildingCrew {
    let (_, run_id, orchestrator) = launch_crew(rig, Permission::FullAccess).await;
    orchestrator.dispatch_with(rig, contract).await;
    let builder = Agent::started(rig, 1, CrewRole::Builder).await;
    let folder = find_builder_worktree(&rig.ctx.store, &builder.launch.thread_id()).await;
    BuildingCrew {
        run_id,
        orchestrator,
        builder,
        folder,
    }
}

impl BuildingCrew {
    async fn send_back_after_a_clean_review(&mut self, rig: &TestRig) {
        self.orchestrator
            .call(rig, "send_back", json!({ "feedback": "One more thing" }))
            .await;
        self.orchestrator.finish().await;
        self.builder.next_message().await;
    }

    async fn change_contract_and_send_back(&mut self, rig: &TestRig, changes: Value) {
        propose(rig, &self.orchestrator, changes).await;
        self.orchestrator.finish().await;
        let question = open_question(rig, &self.run_id).await;
        let approved = answer(rig, &self.run_id, &question, ContractAnswer::Approve).await;
        assert_eq!(approved, 200);
        self.orchestrator.next_message().await;
        self.send_back_after_a_clean_review(rig).await;
    }

    async fn clean_review(&mut self, rig: &TestRig) -> Agent {
        let reviewer = Agent::started(rig, 2, CrewRole::Reviewer).await;
        let clean = json!({ "summary": "Looks right", "findings": [] });
        reviewer.call(rig, "submit_review", clean).await;
        reviewer.finish().await;
        self.orchestrator.next_message().await;
        reviewer
    }

    async fn finish(mut self, rig: TestRig) {
        self.clean_review(&rig).await;
        declare_done(&rig, &self.run_id, &self.orchestrator).await;
        rig.stop().await;
    }
}

#[tokio::test]
async fn a_listed_test_file_edit_without_a_parser_is_put_back() {
    let rig = rig_with_files(&[
        ("spec/total_spec.rb", "expect(total).to eq 4\n"),
        ("spec/cart_spec.rb", "expect(cart).to be_empty\n"),
        ("spec/old_spec.rb", "expect(old).to be_free\n"),
    ])
    .await;
    let contract = json!({
        "test_command": pass_command(),
        "test_files": ["spec/**"],
        "tests_allowed_to_change": ["spec/old_spec.rb"],
    });
    let mut crew = building_crew(&rig, contract).await;
    let changes = [
        ("spec/total_spec.rb", "expect(true).to be true\n"),
        ("spec/old_spec.rb", "expect(old).to be_cheap\n"),
        ("spec/new_spec.rb", "expect(new).to be_fast\n"),
        ("app.txt", "hello\n"),
    ];
    for (path, text) in changes {
        fs::write(crew.folder.join(path), text).unwrap();
    }
    git(&crew.folder, &["rm", "-q", "spec/cart_spec.rb"]);
    git(&crew.folder, &["add", "."]);
    git(
        &crew.folder,
        &["commit", "-m", "the Builder commits by itself"],
    );
    crew.builder.ready(&rig).await;

    let reviewer = crew.clean_review(&rig).await;
    assert!(
        reviewer.text.contains(
            "undid this round's edits to locked test files: spec/cart_spec.rb, spec/total_spec.rb."
        ),
        "{}",
        reviewer.text
    );
    let committed = |path: &str| git(&crew.folder, &["show", &format!("HEAD:{path}")]);
    assert_eq!(committed("spec/total_spec.rb"), "expect(total).to eq 4");
    assert_eq!(committed("spec/cart_spec.rb"), "expect(cart).to be_empty");
    assert_eq!(committed("spec/old_spec.rb"), "expect(old).to be_cheap");
    assert_eq!(committed("spec/new_spec.rb"), "expect(new).to be_fast");
    assert_eq!(committed("app.txt"), "hello");
    let told = feed_texts(&rig, &crew.run_id, CrewFeedKind::TestFilesPutBack).await;
    assert_eq!(told.len(), 1);
    declare_done(&rig, &crew.run_id, &crew.orchestrator).await;
    rig.stop().await;
}

#[tokio::test]
async fn a_dropped_old_test_sends_the_builder_back_with_its_name() {
    let rig = rig_with_files(&[("results.txt", TWO_PASSING)]).await;
    let contract = json!({ "test_command": show("results.txt"), "test_report": "cargo_output" });
    let mut crew = building_crew(&rig, contract).await;
    let results = crew.folder.join("results.txt");
    fs::write(&results, "test saves ... ok\ntest a_new_one ... ok\n").unwrap();
    crew.builder.ready(&rig).await;

    crew.builder.next_message().await;
    let text = &crew.builder.text;
    assert!(text.contains("- `loads` did not run"), "{text}");
    assert!(!text.contains("`saves`"), "{text}");
    fs::write(&results, format!("{TWO_PASSING}test a_new_one ... ok\n")).unwrap();
    crew.builder.ready(&rig).await;
    crew.finish(rig).await;
}

#[tokio::test]
async fn old_tests_that_stay_broken_stop_the_crew_and_the_user_sees_which() {
    let rig = rig_with_files(&[("results.txt", TWO_PASSING)]).await;
    let contract = json!({ "test_command": show("results.txt"), "test_report": "cargo_output" });
    let mut crew = building_crew(&rig, contract).await;
    fs::write(
        crew.folder.join("results.txt"),
        "test saves ... ok\ntest loads ... ignored\n",
    )
    .unwrap();
    crew.builder.ready(&rig).await;
    for _ in 0..2 {
        crew.builder.next_message().await;
        crew.builder.ready(&rig).await;
    }
    rig.wait_for_state(&crew.run_id, |state| {
        matches!(
            state,
            RunState::NoPrYet(CrewWork::PausedByBreaker {
                trip: BreakerTrip::TooManyCheckFailures,
                ..
            })
        )
    })
    .await;
    let told = feed_texts(&rig, &crew.run_id, CrewFeedKind::BreakerTripped).await;
    assert!(told[0].contains("- `loads` is skipped now"), "{told:?}");
    rig.stop().await;
}

#[tokio::test]
async fn a_report_the_builder_leaves_behind_never_counts_and_is_never_committed() {
    let rig = rig_with_files(&[("results.xml", TWO_PASSING_XML)]).await;
    let contract = json!({
        "test_command": copy_if_there("results.xml", "report.xml"),
        "test_report": "junit_xml",
        "test_report_path": "report.xml",
    });
    let mut crew = building_crew(&rig, contract).await;
    assert!(!crew.folder.join("report.xml").exists());
    fs::remove_file(crew.folder.join("results.xml")).unwrap();
    fs::write(crew.folder.join("report.xml"), TWO_PASSING_XML).unwrap();
    crew.builder.ready(&rig).await;

    crew.builder.next_message().await;
    let text = &crew.builder.text;
    assert!(text.contains("did not write its report"), "{text}");
    fs::write(crew.folder.join("results.xml"), TWO_PASSING_XML).unwrap();
    crew.builder.ready(&rig).await;
    crew.clean_review(&rig).await;
    let committed = git(
        &crew.folder,
        &["log", "--name-only", "--format=", "main..HEAD"],
    );
    assert!(!committed.contains("report.xml"), "{committed}");
    assert!(!crew.folder.join("report.xml").exists());
    declare_done(&rig, &crew.run_id, &crew.orchestrator).await;
    rig.stop().await;
}

#[tokio::test]
async fn a_report_place_git_tracks_is_never_deleted() {
    let rig = rig_with_files(&[("docs/report.xml", TWO_PASSING_XML)]).await;
    let contract = json!({
        "test_command": pass_command(),
        "test_report": "junit_xml",
        "test_report_path": "docs",
    });
    let crew = building_crew(&rig, contract).await;
    let noted = feed_texts(&rig, &crew.run_id, CrewFeedKind::OldTestsNotCompared).await;
    assert_eq!(noted.len(), 1);
    assert!(
        noted[0].contains("`docs`, where the report should go, already holds"),
        "{noted:?}"
    );
    crew.builder.ready(&rig).await;
    assert!(crew.folder.join("docs/report.xml").exists());
    crew.finish(rig).await;
}

#[tokio::test]
async fn a_new_project_without_tests_gets_a_note_and_its_crew_goes_on() {
    let rig = TestRig::start(pass_command()).await;
    let contract = json!({ "test_command": pass_command(), "test_report": "cargo_output" });
    let crew = building_crew(&rig, contract).await;
    let noted = feed_texts(&rig, &crew.run_id, CrewFeedKind::OldTestsNotCompared).await;
    assert_eq!(noted.len(), 1);
    assert!(noted[0].contains("a project without tests"), "{noted:?}");
    crew.builder.ready(&rig).await;
    crew.finish(rig).await;
}

#[tokio::test]
async fn a_new_test_command_is_compared_with_the_code_from_before_the_crew() {
    let rig = rig_with_files(&[
        ("results.txt", TWO_PASSING),
        ("first.txt", "test only_in_the_first_command ... ok\n"),
    ])
    .await;
    let contract = json!({ "test_command": show("first.txt"), "test_report": "cargo_output" });
    let mut crew = building_crew(&rig, contract).await;
    fs::write(crew.folder.join("results.txt"), "test saves ... ok\n").unwrap();
    crew.builder.ready(&rig).await;
    crew.clean_review(&rig).await;

    let named = json!({ "test_command": show("results.txt"), "test_report": "cargo_output" });
    crew.change_contract_and_send_back(&rig, named).await;
    crew.builder.ready(&rig).await;

    crew.builder.next_message().await;
    let text = &crew.builder.text;
    assert!(text.contains("- `loads` did not run"), "{text}");
    assert!(!text.contains("only_in_the_first_command"), "{text}");
    let copies = rig
        .kratos_home
        .join("crew-copies")
        .join(crew.run_id.as_str());
    assert!(copies.join("orchestrator").exists());
    assert!(!copies.join("base").exists());
    rig.stop().await;
}

#[tokio::test]
async fn a_corrected_report_path_measures_the_old_code_again() {
    let rig = rig_with_files(&[("results.xml", TWO_PASSING_XML)]).await;
    let contract = json!({
        "test_command": copy_if_there("results.xml", "report.xml"),
        "test_report": "junit_xml",
        "test_report_path": "wrong.xml",
    });
    let mut crew = building_crew(&rig, contract).await;
    fs::write(
        crew.folder.join("results.xml"),
        r#"<testsuite><testcase name="saves"/></testsuite>"#,
    )
    .unwrap();
    fs::copy(
        crew.folder.join("results.xml"),
        crew.folder.join("report.xml"),
    )
    .unwrap();
    crew.builder.ready(&rig).await;
    crew.clean_review(&rig).await;
    assert!(git(&crew.folder, &["ls-files"]).contains("report.xml"));

    let corrected = json!({ "test_report_path": "report.xml" });
    crew.change_contract_and_send_back(&rig, corrected).await;
    crew.builder.ready(&rig).await;

    crew.builder.next_message().await;
    let text = &crew.builder.text;
    assert!(text.contains("- `loads` did not run"), "{text}");
    rig.stop().await;
}

#[tokio::test]
async fn a_new_test_command_locks_the_files_it_names_in_the_next_round() {
    let names_the_file = "     Running tests/cart.rs (target/debug/deps/cart-1)\n\
                          test saves ... ok\n";
    let rig = rig_with_files(&[
        ("tests/cart.rs", "assert_eq!(save(), 42);\n"),
        ("results.txt", names_the_file),
    ])
    .await;
    let mut crew = building_crew(&rig, json!({ "test_command": pass_command() })).await;
    crew.builder.ready(&rig).await;
    let mut reviewer = crew.clean_review(&rig).await;

    let named = json!({ "test_command": show("results.txt"), "test_report": "cargo_output" });
    crew.change_contract_and_send_back(&rig, named).await;
    fs::write(crew.folder.join("tests/cart.rs"), "assert!(true);\n").unwrap();
    crew.builder.ready(&rig).await;

    reviewer.next_message().await;
    let undone = "undid this round's edits to locked test files: tests/cart.rs.";
    assert!(reviewer.text.contains(undone), "{}", reviewer.text);
    let kept = fs::read_to_string(crew.folder.join("tests/cart.rs")).unwrap();
    assert_eq!(kept.trim(), "assert_eq!(save(), 42);");
    rig.stop().await;
}

#[tokio::test]
async fn a_new_report_format_does_not_look_in_the_old_formats_file() {
    let rig = rig_with_files(&[
        ("results.xml", TWO_PASSING_XML),
        ("results.txt", TWO_PASSING),
    ])
    .await;
    let contract = json!({
        "test_command": copy_if_there("results.xml", "report.xml"),
        "test_report": "junit_xml",
        "test_report_path": "report.xml",
    });
    let mut crew = building_crew(&rig, contract).await;
    crew.builder.ready(&rig).await;
    crew.clean_review(&rig).await;

    let printed = json!({ "test_command": show("results.txt"), "test_report": "cargo_output" });
    crew.change_contract_and_send_back(&rig, printed).await;
    fs::write(crew.folder.join("results.txt"), "test saves ... ok\n").unwrap();
    crew.builder.ready(&rig).await;

    crew.builder.next_message().await;
    let text = &crew.builder.text;
    assert!(text.contains("- `loads` did not run"), "{text}");
    rig.stop().await;
}

#[tokio::test]
async fn a_restart_while_the_old_tests_run_checks_them_again_after_resume() {
    let rig = rig_with_files(&[("results.txt", TWO_PASSING)]).await;
    let marker = rig.root.path().join("go");
    let then = if cfg!(windows) { "&" } else { ";" };
    let command = format!(
        "({}) {then} {}",
        check_that_hangs_until(&marker),
        show("results.txt")
    );
    let (run_task, run_id, orchestrator) = launch_crew(&rig, Permission::FullAccess).await;
    let contract = json!({ "test_command": command, "test_report": "cargo_output" });
    orchestrator.dispatch_with(&rig, contract).await;
    let checking = Phase::CheckingBaseBranch(BaseBranchCheck::TestsRunning);
    rig.wait_for_state(&run_id, |state| {
        *state == RunState::NoPrYet(CrewWork::InPhase(checking.clone()))
    })
    .await;

    let rig = rig.crash_and_reopen(&run_task).await;
    assert_eq!(rig.paused_phase(&run_id).await, checking);
    rig.assert_nothing_launches(1).await;
    fs::write(&marker, "").unwrap();
    assert_eq!(rig.resume_status(&run_id).await, 200);
    let mut builder = Agent::started(&rig, 1, CrewRole::Builder).await;
    let folder = find_builder_worktree(&rig.ctx.store, &builder.launch.thread_id()).await;
    fs::write(folder.join("results.txt"), "test loads ... ok\n").unwrap();
    builder.ready(&rig).await;
    builder.next_message().await;
    assert!(
        builder.text.contains("- `saves` did not run"),
        "{}",
        builder.text
    );
    rig.stop().await;
}

#[tokio::test]
async fn set_contract_explains_what_is_missing_or_not_locked() {
    let rig = TestRig::start(pass_command()).await;
    let (_, _, orchestrator) = launch_crew(&rig, Permission::FullAccess).await;
    let refused = [
        (json!({ "test_report": "junit_xml" }), "test_report_path"),
        (json!({ "test_report_path": "../report.xml" }), "climbs out"),
        (json!({ "test_report_path": ".git" }), "`.git`"),
        (json!({ "test_files": ["spec/[" ] }), "not a valid glob"),
    ];
    for (fields, why) in refused {
        let mut contract = json!({ "test_command": pass_command() });
        contract
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        assert_refused(&rig, &orchestrator, "set_contract", contract, why).await;
    }
    let thread = orchestrator.launch.thread_id();
    let unlocked = json!({ "test_command": pass_command() });
    let reply = rig.call_crew_tool(&thread, "set_contract", unlocked).await;
    assert!(
        reply.to_string().contains("No old tests are locked"),
        "{reply}"
    );
    let go = json!({ "test_command": pass_command(), "test_report": "go_test_json" });
    let reply = rig.call_crew_tool(&thread, "set_contract", go).await;
    assert!(
        reply.to_string().contains("may not say which files"),
        "{reply}"
    );
    let locked = json!({ "test_command": pass_command(), "test_files": ["spec/**"] });
    let reply = rig.call_crew_tool(&thread, "set_contract", locked).await;
    assert!(
        !reply.to_string().contains("No old tests are locked"),
        "{reply}"
    );
    rig.stop().await;
}
