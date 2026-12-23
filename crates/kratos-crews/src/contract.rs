use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::paths::{RepoPath, ScopePattern};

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
    PassOrFail,
    CargoOutput,
    #[serde(alias = "pytest_junit")]
    JunitXml,
    JestJson,
    GoTestJson,
    DotnetTrx,
}

impl TestReportFormat {
    pub fn names_each_test(self) -> bool {
        match self {
            TestReportFormat::PassOrFail => false,
            TestReportFormat::CargoOutput
            | TestReportFormat::JunitXml
            | TestReportFormat::JestJson
            | TestReportFormat::GoTestJson
            | TestReportFormat::DotnetTrx => true,
        }
    }

    pub fn file_extension(self) -> &'static str {
        match self {
            TestReportFormat::PassOrFail | TestReportFormat::CargoOutput => "txt",
            TestReportFormat::JunitXml => "xml",
            TestReportFormat::JestJson | TestReportFormat::GoTestJson => "json",
            TestReportFormat::DotnetTrx => "trx",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TestReportFormat::PassOrFail => "pass_or_fail",
            TestReportFormat::CargoOutput => "cargo_output",
            TestReportFormat::JunitXml => "junit_xml",
            TestReportFormat::JestJson => "jest_json",
            TestReportFormat::GoTestJson => "go_test_json",
            TestReportFormat::DotnetTrx => "dotnet_trx",
        }
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_report_path: Option<RepoPath>,
    #[serde(default)]
    pub test_files: Vec<ScopePattern>,
    #[serde(default)]
    pub min_tests: u32,
    #[serde(default)]
    pub tests_allowed_to_change: BTreeSet<String>,
    #[serde(default)]
    pub finish_line_functions: Vec<FinishLineFunction>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ContractProblem {
    #[error(
        "`{}` is written to a file, so set `test_report_path` to where the Test command writes it",
        .0.as_str()
    )]
    ReportNeedsPath(TestReportFormat),
    #[error("`test_report_path` may not point into `.git`")]
    ReportInsideGit,
}

impl Contract {
    pub fn check(&self) -> Result<(), ContractProblem> {
        match &self.test_report_path {
            Some(path) if path.is_inside_git() => Err(ContractProblem::ReportInsideGit),
            Some(_) => Ok(()),
            None => match self.test_report {
                TestReportFormat::JunitXml | TestReportFormat::DotnetTrx => {
                    Err(ContractProblem::ReportNeedsPath(self.test_report))
                }
                TestReportFormat::PassOrFail
                | TestReportFormat::CargoOutput
                | TestReportFormat::JestJson
                | TestReportFormat::GoTestJson => Ok(()),
            },
        }
    }

    fn report_place(&self) -> &str {
        self.test_report_path
            .as_ref()
            .map_or("the command's output", RepoPath::as_str)
    }
}

impl FinishLineFunction {
    fn has_same_name(&self, other: &FinishLineFunction) -> bool {
        self.path == other.path && self.name == other.name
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
    #[error("the way test results are read changes from `{}` to `{}`", old.as_str(), new.as_str())]
    TestReportChanged {
        old: TestReportFormat,
        new: TestReportFormat,
    },
    #[error("the test results are read from `{new}` and not from `{old}`")]
    TestReportMoved { old: String, new: String },
    #[error("the test files matching `{pattern}` may now be changed")]
    TestFilesUnlocked { pattern: String },
    #[error("the fewest tests that must run drops from {old} to {new}")]
    MinTestsLowered { old: u32, new: u32 },
    #[error("the existing test `{test}` may now be changed")]
    ExistingTestUnlocked { test: String },
    #[error("the Finish-line test `{name}` in {path} is removed")]
    FinishLineFunctionRemoved { path: String, name: String },
    #[error("the Finish-line test `{name}` in {path} is changed")]
    FinishLineFunctionChanged { path: String, name: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum OtherChange {
    #[error("the task changes from `{}` to `{}`", old.as_str(), new.as_str())]
    TaskRelabeled { old: TaskKind, new: TaskKind },
    #[error("the check `{command}` also runs")]
    PreCheckAdded { command: String },
    #[error("the checks run in another order")]
    PreChecksReordered,
    #[error("the fewest tests that must run rises from {old} to {new}")]
    MinTestsRaised { old: u32, new: u32 },
    #[error("the test files matching `{pattern}` may no longer be changed")]
    TestFilesLocked { pattern: String },
    #[error("the existing test `{test}` may no longer be changed")]
    ExistingTestLocked { test: String },
    #[error("the Finish-line test `{name}` in {path} is added")]
    FinishLineFunctionAdded { path: String, name: String },
}

pub fn other_changes(old: &Contract, new: &Contract) -> Vec<OtherChange> {
    let relabeled = (old.task_kind != new.task_kind
        && !old.task_kind.drops_a_proof_when_relabeled(new.task_kind))
    .then_some(OtherChange::TaskRelabeled {
        old: old.task_kind,
        new: new.task_kind,
    });
    let min_tests = (new.min_tests > old.min_tests).then_some(OtherChange::MinTestsRaised {
        old: old.min_tests,
        new: new.min_tests,
    });
    let locked = old
        .tests_allowed_to_change
        .difference(&new.tests_allowed_to_change)
        .map(|test| OtherChange::ExistingTestLocked { test: test.clone() });
    let added_functions = new
        .finish_line_functions
        .iter()
        .filter(|added| {
            !old.finish_line_functions
                .iter()
                .any(|function| function.has_same_name(added))
        })
        .map(|added| OtherChange::FinishLineFunctionAdded {
            path: added.path.clone(),
            name: added.name.clone(),
        });
    relabeled
        .into_iter()
        .chain(other_pre_check_changes(old, new))
        .chain(min_tests)
        .chain(dropped_patterns(new, old).map(|pattern| OtherChange::TestFilesLocked { pattern }))
        .chain(locked)
        .chain(added_functions)
        .collect()
}

fn dropped_patterns<'a>(
    before: &'a Contract,
    after: &'a Contract,
) -> impl Iterator<Item = String> + 'a {
    before
        .test_files
        .iter()
        .filter(|pattern| !after.test_files.contains(pattern))
        .map(|pattern| pattern.as_str().to_owned())
}

fn other_pre_check_changes<'a>(
    old: &'a Contract,
    new: &'a Contract,
) -> impl Iterator<Item = OtherChange> + 'a {
    let added = new
        .pre_checks
        .iter()
        .filter(|command| !old.pre_checks.contains(command))
        .map(|command| OtherChange::PreCheckAdded {
            command: command.clone(),
        });
    let kept_before = old
        .pre_checks
        .iter()
        .filter(|command| new.pre_checks.contains(command));
    let kept_after = new
        .pre_checks
        .iter()
        .filter(|command| old.pre_checks.contains(command));
    let reordered = (!kept_before.eq(kept_after)).then_some(OtherChange::PreChecksReordered);
    added.chain(reordered)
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
    let moved =
        (old.test_report_path != new.test_report_path).then(|| Weakening::TestReportMoved {
            old: old.report_place().to_owned(),
            new: new.report_place().to_owned(),
        });
    let unlocked_files =
        dropped_patterns(old, new).map(|pattern| Weakening::TestFilesUnlocked { pattern });
    let min_tests = (new.min_tests < old.min_tests).then_some(Weakening::MinTestsLowered {
        old: old.min_tests,
        new: new.min_tests,
    });
    let unlocked = new
        .tests_allowed_to_change
        .difference(&old.tests_allowed_to_change)
        .map(|test| Weakening::ExistingTestUnlocked { test: test.clone() });
    report
        .into_iter()
        .chain(moved)
        .chain(unlocked_files)
        .chain(min_tests)
        .chain(unlocked)
}

fn finish_line_weakenings<'a>(
    old: &'a Contract,
    new: &'a Contract,
) -> impl Iterator<Item = Weakening> + 'a {
    old.finish_line_functions.iter().filter_map(|function| {
        let (path, name) = (function.path.clone(), function.name.clone());
        let mut same_name = new
            .finish_line_functions
            .iter()
            .filter(|kept| kept.has_same_name(function))
            .peekable();
        if same_name.peek().is_none() {
            return Some(Weakening::FinishLineFunctionRemoved { path, name });
        }
        same_name
            .any(|kept| kept.code != function.code)
            .then_some(Weakening::FinishLineFunctionChanged { path, name })
    })
}
