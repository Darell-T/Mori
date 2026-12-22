use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    #[default]
    Change,
    Refactor,
    NoTest,
}

impl TaskKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskKind::Change => "change",
            TaskKind::Refactor => "refactor",
            TaskKind::NoTest => "no_test",
        }
    }

    fn drops_a_proof_when_relabeled(self, new: TaskKind) -> bool {
        match self {
            TaskKind::NoTest => false,
            TaskKind::Change | TaskKind::Refactor => self != new,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestReportFormat {
    #[default]
    CargoOutput,
    PytestJunit,
    JestJson,
    GoTestJson,
    DotnetTrx,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinishLineFunction {
    pub path: String,
    pub name: String,
    pub code: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contract {
    pub test_command: String,
    #[serde(default)]
    pub task_kind: TaskKind,
    #[serde(default)]
    pub pre_checks: Vec<String>,
    #[serde(default)]
    pub test_report: TestReportFormat,
    #[serde(default)]
    pub min_tests: u32,
    #[serde(default)]
    pub tests_allowed_to_change: BTreeSet<String>,
    #[serde(default)]
    pub finish_line_functions: Vec<FinishLineFunction>,
}

impl Contract {
    fn finish_line_function(&self, wanted: &FinishLineFunction) -> Option<&FinishLineFunction> {
        self.finish_line_functions
            .iter()
            .find(|function| function.path == wanted.path && function.name == wanted.name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeContext {
    BeforeBuilding,
    BuildingWithoutUserNote,
    BuildingAfterUserNote,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Weakening {
    #[error("the task changes from `{}` to `{}`, which drops a check", old.as_str(), new.as_str())]
    TaskRelabeled { old: TaskKind, new: TaskKind },
    #[error("the check `{command}` no longer runs")]
    PreCheckDropped { command: String },
    #[error("the Test command changes from `{old}` to `{new}`")]
    TestCommandChanged { old: String, new: String },
    #[error("the way test results are read changes")]
    TestReportChanged {
        old: TestReportFormat,
        new: TestReportFormat,
    },
    #[error("the fewest tests that must run drops from {old} to {new}")]
    MinTestsLowered { old: u32, new: u32 },
    #[error("the existing test `{test}` may now be changed")]
    ExistingTestUnlocked { test: String },
    #[error("the Finish-line test `{name}` in {path} is removed")]
    FinishLineFunctionRemoved { path: String, name: String },
    #[error("the Finish-line test `{name}` in {path} is changed")]
    FinishLineFunctionChanged { path: String, name: String },
}

pub fn weakenings(old: &Contract, new: &Contract, context: ChangeContext) -> Vec<Weakening> {
    match context {
        ChangeContext::BeforeBuilding | ChangeContext::BuildingAfterUserNote => Vec::new(),
        ChangeContext::BuildingWithoutUserNote => command_weakenings(old, new)
            .chain(test_weakenings(old, new))
            .chain(finish_line_weakenings(old, new))
            .collect(),
    }
}

fn command_weakenings<'a>(
    old: &'a Contract,
    new: &'a Contract,
) -> impl Iterator<Item = Weakening> + 'a {
    let relabeled = old
        .task_kind
        .drops_a_proof_when_relabeled(new.task_kind)
        .then_some(Weakening::TaskRelabeled {
            old: old.task_kind,
            new: new.task_kind,
        });
    let test_command =
        (old.test_command != new.test_command).then(|| Weakening::TestCommandChanged {
            old: old.test_command.clone(),
            new: new.test_command.clone(),
        });
    let dropped_pre_checks = old
        .pre_checks
        .iter()
        .filter(|command| !new.pre_checks.contains(command))
        .map(|command| Weakening::PreCheckDropped {
            command: command.clone(),
        });
    relabeled
        .into_iter()
        .chain(test_command)
        .chain(dropped_pre_checks)
}

fn test_weakenings<'a>(
    old: &'a Contract,
    new: &'a Contract,
) -> impl Iterator<Item = Weakening> + 'a {
    let report = (old.test_report != new.test_report).then_some(Weakening::TestReportChanged {
        old: old.test_report,
        new: new.test_report,
    });
    let min_tests = (new.min_tests < old.min_tests).then_some(Weakening::MinTestsLowered {
        old: old.min_tests,
        new: new.min_tests,
    });
    let unlocked = new
        .tests_allowed_to_change
        .difference(&old.tests_allowed_to_change)
        .map(|test| Weakening::ExistingTestUnlocked { test: test.clone() });
    report.into_iter().chain(min_tests).chain(unlocked)
}

fn finish_line_weakenings<'a>(
    old: &'a Contract,
    new: &'a Contract,
) -> impl Iterator<Item = Weakening> + 'a {
    old.finish_line_functions.iter().filter_map(|function| {
        let (path, name) = (function.path.clone(), function.name.clone());
        match new.finish_line_function(function) {
            None => Some(Weakening::FinishLineFunctionRemoved { path, name }),
            Some(kept) if kept.code != function.code => {
                Some(Weakening::FinishLineFunctionChanged { path, name })
            }
            Some(_) => None,
        }
    })
}
