use std::cell::Cell;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use fake_agents::codex_control;
use kratos_api_client::Client;
use kratos_protocol::{
    Permission, PlaceRequest, ProjectTests, RequiredText, RunTests, RunTestsWhen, RunningTests,
    ServerMessage, SetProjectTests, TestCommand, TestProof, TestRunner, Thread, ThreadEventBody,
    ThreadSettings, UnclearResult, WorkProof, Workspace, routes,
};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::running_engine::{RunningEngine, WAIT, next_text, post, subscribed, wait_for_turn};
use super::thread_places::{git, new_repository, request, workspace_at};

const SNAPSHOT_TIME: Duration = Duration::from_millis(1500);
#[cfg(windows)]
const PASSES: &str = "type passed.txt && echo ran> ..\\ran.log";
#[cfg(not(windows))]
const PASSES: &str = "cat passed.txt && echo ran > ../ran.log";
#[cfg(windows)]
const FAILS: &str = "type failed.txt && exit 1";
#[cfg(not(windows))]
const FAILS: &str = "cat failed.txt && exit 1";
const RESULTS: [(&str, &str); 2] = [
    (
        "passed.txt",
        "test result: ok. 3 passed; 0 failed; 0 ignored;\n",
    ),
    (
        "failed.txt",
        "test result: FAILED. 2 passed; 1 failed; 0 ignored;\n",
    ),
];

pub(crate) struct Chat {
    pub engine: RunningEngine,
    pub client: Client,
    pub workspace: Workspace,
    pub repository: PathBuf,
    pub thread: Thread,
    turns_begun: Cell<u32>,
    _root: TempDir,
}

pub(crate) fn chat(permission: Permission) -> Chat {
    chat_with(ThreadSettings {
        permission,
        ..ThreadSettings::default()
    })
}

pub(crate) fn chat_with(settings: ThreadSettings) -> Chat {
    let root = TempDir::new().unwrap();
    let repository = new_repository(&root);
    for (file, result) in RESULTS {
        std::fs::write(repository.join(file), result).unwrap();
    }
    let engine = RunningEngine::start(&root.path().join("kratos"));
    let workspace = workspace_at(&engine, &repository);
    let client = engine.client();
    let mut request = request(&workspace, "work", PlaceRequest::default());
    request.settings = Some(settings);
    let thread = client.create_thread(&request).unwrap();
    Chat {
        engine,
        client,
        workspace,
        repository,
        thread,
        turns_begun: Cell::new(0),
        _root: root,
    }
}

impl Chat {
    pub(crate) fn start_turn(&self) {
        self.ask("do the work");
    }

    pub(crate) fn ask(&self, text: &str) {
        post(&self.client, &self.thread, text);
        self.begin_waiting_turn();
    }

    pub(crate) fn begin_waiting_turn(&self) {
        self.turns_begun.set(self.turns_begun.get() + 1);
        self.engine.start_turn_named(&self.turn());
        wait_for_turn(&self.client, &self.thread, true);
        std::thread::sleep(SNAPSHOT_TIME);
    }

    fn turn(&self) -> String {
        format!("turn-{}", self.turns_begun.get())
    }

    pub(crate) fn write(&self, file: &str, text: &str) {
        std::fs::write(self.repository.join(file), text).unwrap();
    }

    pub(crate) fn ran(&self, id: &str, command: &str, exit_code: i32, output: &str) {
        self.report(json!({
            "type": "commandExecution", "id": id, "command": command, "commandActions": [],
            "cwd": self.repository, "status": "completed", "exitCode": exit_code,
            "aggregatedOutput": output
        }));
        std::thread::sleep(SNAPSHOT_TIME);
    }

    fn report(&self, item: Value) {
        self.engine.fake_codex_request(codex_control::emit(
            "item/completed",
            json!({ "threadId": "thread-A", "turnId": self.turn(), "completedAtMs": 0, "item": item }),
        ));
    }

    pub(crate) fn finish_turn(&self) {
        self.engine.fake_codex_request(codex_control::complete(
            "thread-A",
            &self.turn(),
            "completed",
        ));
    }

    pub(crate) fn proofs(&self, count: usize) -> Vec<WorkProof> {
        let mut socket = subscribed(&self.engine, &self.thread.id, 0);
        let mut proofs = Vec::new();
        while proofs.len() < count {
            let message: ServerMessage = serde_json::from_str(&next_text(&mut socket)).unwrap();
            if let ServerMessage::Event { event } = message
                && let ThreadEventBody::WorkProven { proof } = event.event
            {
                proofs.push(proof);
            }
        }
        proofs
    }

    fn set_tests(&self, command: &str, run_when: RunTestsWhen) {
        let chosen = SetProjectTests {
            test_command: RequiredText::new(command),
            run_when,
        };
        let reply = self
            .client
            .put(&routes::workspace_tests(&self.workspace.id), &chosen)
            .unwrap();
        assert_eq!(reply.status, 200, "{}", reply.body);
    }

    fn run_tests(&self) -> (u16, Value) {
        let reply = self
            .client
            .post(
                &routes::thread_tests(&self.thread.id),
                &RunTests { command: None },
            )
            .unwrap();
        (reply.status, reply.body)
    }

    fn running(&self) -> Option<RunningTests> {
        self.client
            .get(&routes::thread_tests(&self.thread.id))
            .unwrap()
            .parse()
            .unwrap()
    }
}

#[test]
fn a_turn_that_tests_its_last_change_ends_with_a_pass() {
    let chat = chat(Permission::AskMe);
    chat.write("README.md", "staged\n");
    git(&chat.repository, &["add", "README.md"]);
    chat.write("README.md", "edited later\n");
    let staged = git(&chat.repository, &["ls-files", "--stage"]);
    chat.start_turn();
    chat.write("a.rs", "fn a() {}\n");
    chat.ran(
        "c-1",
        "cargo test",
        0,
        "test result: ok. 3 passed; 0 failed; 0 ignored;",
    );
    chat.finish_turn();

    let proof = chat.proofs(1).remove(0);

    assert_eq!(proof.files, ["a.rs"]);
    let TestProof::Passed { run } = proof.tests else {
        panic!("{:?}", proof.tests);
    };
    assert_eq!(run.runner, TestRunner::Agent);
    assert_eq!(run.report.unwrap().passed, 3);
    assert_eq!(git(&chat.repository, &["ls-files", "--stage"]), staged);
}

#[test]
fn a_file_changed_after_the_test_is_named() {
    let chat = chat(Permission::AskMe);
    chat.start_turn();
    chat.write("a.rs", "fn a() {}\n");
    chat.ran("c-1", "cargo test", 0, "");
    chat.write("b.rs", "fn b() {}\n");
    chat.finish_turn();

    let proof = chat.proofs(1).remove(0);

    assert!(matches!(proof.tests, TestProof::ChangedAfterwards { .. }));
    assert_eq!(proof.files, ["a.rs", "b.rs"]);
    assert_eq!(proof.changed_since_test, ["b.rs"]);
}

#[test]
fn changed_code_without_a_test_says_so() {
    let chat = chat(Permission::AskMe);
    chat.set_tests(PASSES, RunTestsWhen::Asked);
    chat.start_turn();
    chat.write("a.rs", "fn a() {}\n");
    chat.finish_turn();

    let proof = chat.proofs(1).remove(0);

    assert_eq!(
        proof.tests,
        TestProof::NotRun {
            command: PASSES.to_owned()
        }
    );
}

#[test]
fn the_users_own_run_replaces_the_line_and_the_agent_hears_about_it_once() {
    let chat = chat(Permission::AskMe);
    chat.set_tests(FAILS, RunTestsWhen::Asked);
    assert_eq!(chat.run_tests().0, 409);
    chat.start_turn();
    chat.write("a.rs", "fn a() {}\n");
    chat.finish_turn();
    chat.proofs(1);

    let (status, body) = chat.run_tests();
    assert_eq!(status, 201, "{body}");
    let proof = chat.proofs(2).remove(1);

    assert_eq!(proof.files, ["a.rs"]);
    let TestProof::Failed { run } = &proof.tests else {
        panic!("{:?}", proof.tests);
    };
    assert_eq!(run.runner, TestRunner::Kratos);
    assert_eq!(run.report.as_ref().unwrap().failed, 1);

    let told = |text: &str| {
        let message = post(&chat.client, &chat.thread, text);
        serde_json::to_string(&message).unwrap()
    };
    let first = told("carry on");
    assert!(first.contains("It failed: 2 passed, 1 failed"), "{first}");
    assert!(!told("and then").contains("Kratos ran"));
}

#[test]
fn a_run_whose_result_is_hidden_is_never_a_pass() {
    let chat = chat(Permission::AskMe);
    let hides_a_failure = if cfg!(windows) {
        "cmd /c exit 3 || echo fine"
    } else {
        "sh -c 'exit 3' || echo fine"
    };
    chat.set_tests(hides_a_failure, RunTestsWhen::Asked);
    chat.start_turn();
    chat.write("a.rs", "fn a() {}\n");
    chat.finish_turn();
    chat.proofs(1);

    assert_eq!(chat.run_tests().0, 201);

    let hidden = chat.proofs(2).remove(1).tests;
    let TestProof::CannotTell { run, why } = hidden else {
        panic!("{hidden:?}");
    };
    assert_eq!(run.exit_code, Some(0));
    assert_eq!(why, UnclearResult::LaterStepHidesResult);
}

#[test]
fn a_running_test_can_be_watched_and_stopped() {
    let chat = chat(Permission::AskMe);
    let slow = if cfg!(windows) {
        "echo started && ping -n 60 127.0.0.1"
    } else {
        "echo started && sleep 60"
    };
    chat.set_tests(slow, RunTestsWhen::Asked);
    chat.start_turn();
    chat.finish_turn();
    wait_for_turn(&chat.client, &chat.thread, false);

    assert_eq!(chat.run_tests().0, 201);
    assert_eq!(chat.run_tests().0, 409);
    let deadline = Instant::now() + WAIT;
    while !chat
        .running()
        .is_some_and(|run| run.output.contains("started"))
    {
        assert!(Instant::now() < deadline, "no output arrived");
        std::thread::sleep(Duration::from_millis(20));
    }
    let stopped = chat
        .client
        .delete(&routes::thread_tests(&chat.thread.id))
        .unwrap();

    assert_eq!(stopped.status, 200);
    assert_eq!(chat.running(), None);
}

#[test]
fn tests_run_by_themselves_only_in_a_chat_with_full_access() {
    for (permission, plan_mode, proofs) in [
        (Permission::FullAccess, false, 2),
        (Permission::FullAccess, true, 1),
        (Permission::AskMe, false, 1),
    ] {
        let chat = chat_with(ThreadSettings {
            permission,
            plan_mode,
            ..ThreadSettings::default()
        });
        chat.set_tests(PASSES, RunTestsWhen::FilesChanged);
        chat.start_turn();
        chat.write("a.rs", "fn a() {}\n");
        chat.finish_turn();

        let last = chat.proofs(proofs).pop().unwrap();

        match proofs {
            2 => {
                assert!(matches!(last.tests, TestProof::Passed { .. }));
                assert!(chat.repository.with_file_name("ran.log").exists());
            }
            _ => {
                assert!(matches!(last.tests, TestProof::NotRun { .. }));
                std::thread::sleep(SNAPSHOT_TIME);
                assert!(!chat.repository.with_file_name("ran.log").exists());
            }
        }
    }
}

#[test]
fn a_project_shows_the_command_kratos_found_until_the_user_sets_one() {
    let chat = chat(Permission::AskMe);
    let command = || {
        let projects: Vec<ProjectTests> = chat
            .client
            .get(routes::PROJECT_TESTS)
            .unwrap()
            .parse()
            .unwrap();
        projects
            .into_iter()
            .find(|project| project.workspace_id == chat.workspace.id)
            .unwrap()
            .test_command
    };
    assert_eq!(command(), TestCommand::Unknown);
    chat.write("Cargo.toml", "[package]\nname = \"a\"\n");
    assert!(matches!(command(), TestCommand::Project { .. }));
    chat.set_tests("make test", RunTestsWhen::Asked);
    assert!(matches!(command(), TestCommand::User { .. }));
}
