use serde::{Deserialize, Serialize};

use crate::{CappedText, RequiredText, ThreadId, Timestamp, TurnId, WorkspaceId};

string_id! {
    #[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
    TestRunId
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestReport {
    pub passed: u32,
    pub failed: u32,
    pub skipped: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_tests: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub says_no_tests: bool,
}

impl TestReport {
    pub fn ran(&self) -> u32 {
        self.passed + self.failed
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TestRunner {
    Agent,
    Kratos,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestRun {
    pub command: String,
    pub runner: TestRunner,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<TestReport>,
    pub output: CappedText,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UnclearResult {
    MayNotBeATest,
    LaterStepHidesResult,
    NoResultYet,
    LaterChangesUnknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "result",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum TestProof {
    Passed { run: TestRun },
    ChangedAfterwards { run: TestRun },
    Failed { run: TestRun },
    FoundNoTests { run: TestRun },
    CannotTell { run: TestRun, why: UnclearResult },
    NotRun { command: String },
    NoneInProject,
}

impl TestProof {
    pub fn run(&self) -> Option<&TestRun> {
        match self {
            TestProof::Passed { run }
            | TestProof::ChangedAfterwards { run }
            | TestProof::Failed { run }
            | TestProof::FoundNoTests { run }
            | TestProof::CannotTell { run, .. } => Some(run),
            TestProof::NotRun { .. } | TestProof::NoneInProject => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VanishedTests {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub switched_off: Vec<String>,
}

impl VanishedTests {
    pub fn is_empty(&self) -> bool {
        self.removed.is_empty() && self.switched_off.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkProof {
    pub turn_id: TurnId,
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_since_test: Vec<String>,
    pub tests: TestProof,
    #[serde(default, skip_serializing_if = "VanishedTests::is_empty")]
    pub vanished: VanishedTests,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunTestsWhen {
    #[default]
    Asked,
    FilesChanged,
}

impl RunTestsWhen {
    pub const ALL: [RunTestsWhen; 2] = [RunTestsWhen::Asked, RunTestsWhen::FilesChanged];

    pub fn as_str(self) -> &'static str {
        match self {
            RunTestsWhen::Asked => "asked",
            RunTestsWhen::FilesChanged => "filesChanged",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "camelCase")]
pub enum TestCommand {
    User { command: RequiredText },
    Project { command: RequiredText },
    Unknown,
}

impl TestCommand {
    pub fn command(&self) -> Option<&str> {
        match self {
            TestCommand::User { command } | TestCommand::Project { command } => {
                Some(command.as_str())
            }
            TestCommand::Unknown => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectTests {
    pub workspace_id: WorkspaceId,
    pub test_command: TestCommand,
    pub run_when: RunTestsWhen,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetProjectTests {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_command: Option<RequiredText>,
    pub run_when: RunTestsWhen,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunTests {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<RequiredText>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningTests {
    pub id: TestRunId,
    pub thread_id: ThreadId,
    pub command: String,
    pub started_at: Timestamp,
    pub output: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "end", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum TestRunEnd {
    Finished,
    Stopped,
    TimedOut,
    CouldNotRun { error: String },
}
