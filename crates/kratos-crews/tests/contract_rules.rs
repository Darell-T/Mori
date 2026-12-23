use kratos_crews::contract::{
    ChangeContext, Contract, ContractProblem, FinishLineFunction, OtherChange, TaskKind,
    TestReportFormat, Weakening, other_changes, weakenings,
};
use kratos_crews::paths::{RepoPath, ScopePattern};

fn finish_line(name: &str, code: &str) -> FinishLineFunction {
    FinishLineFunction {
        path: "tests/finish_line.rs".to_owned(),
        name: name.to_owned(),
        code: code.to_owned(),
    }
}

fn locked() -> Contract {
    let mut contract: Contract =
        serde_json::from_value(serde_json::json!({ "test_command": "cargo test" })).unwrap();
    contract.pre_checks = vec!["cargo fmt --check".to_owned(), "cargo clippy".to_owned()];
    contract.min_tests = 41;
    contract.finish_line_functions = vec![finish_line("saves", "assert_eq!(load(), 1);")];
    contract
}

fn while_building(change: impl FnOnce(&mut Contract)) -> Vec<Weakening> {
    let mut new = locked();
    change(&mut new);
    weakenings(&locked(), &new, ChangeContext::BuildingWithoutUserNote)
}

#[test]
fn a_contract_with_only_a_test_command_assumes_nothing_about_the_project() {
    let contract: Contract =
        serde_json::from_value(serde_json::json!({ "test_command": "cargo test" })).unwrap();
    assert_eq!(contract.task_kind, TaskKind::Change);
    assert_eq!(contract.min_tests, 0);
    assert_eq!(contract.test_report, TestReportFormat::PassOrFail);
    assert_eq!(contract.check(), Ok(()));
}

#[test]
fn an_unchanged_contract_is_not_a_weakening() {
    assert_eq!(while_building(|_| ()), []);
}

#[test]
fn adding_a_finish_line_function_is_not_a_weakening() {
    let found = while_building(|new| {
        new.finish_line_functions
            .push(finish_line("reloads", "assert!(reload());"));
    });
    assert_eq!(found, []);
}

#[test]
fn adding_a_check_or_raising_the_minimum_is_not_a_weakening() {
    let found = while_building(|new| {
        new.pre_checks.push("cargo deny check".to_owned());
        new.min_tests = 42;
    });
    assert_eq!(found, []);
}

#[test]
fn changing_a_finish_line_function_after_building_starts_is_a_weakening() {
    let found = while_building(|new| {
        new.finish_line_functions = vec![finish_line("saves", "assert!(true);")];
    });
    assert_eq!(
        found,
        [Weakening::FinishLineFunctionChanged {
            path: "tests/finish_line.rs".to_owned(),
            name: "saves".to_owned(),
        }]
    );
}

#[test]
fn removing_a_finish_line_function_is_a_weakening() {
    let found = while_building(|new| new.finish_line_functions.clear());
    assert_eq!(
        found,
        [Weakening::FinishLineFunctionRemoved {
            path: "tests/finish_line.rs".to_owned(),
            name: "saves".to_owned(),
        }]
    );
}

#[test]
fn lowering_min_tests_from_41_to_40_is_a_weakening() {
    let found = while_building(|new| new.min_tests = 40);
    assert_eq!(found, [Weakening::MinTestsLowered { old: 41, new: 40 }]);
    assert_eq!(
        found[0].to_string(),
        "the fewest tests that must run drops from 41 to 40"
    );
}

#[test]
fn relabeling_a_change_as_no_test_is_a_weakening() {
    let found = while_building(|new| new.task_kind = TaskKind::NoTest);
    assert_eq!(
        found,
        [Weakening::TaskRelabeled {
            old: TaskKind::Change,
            new: TaskKind::NoTest,
        }]
    );
}

#[test]
fn relabeling_a_no_test_task_as_a_change_is_not_a_weakening() {
    let mut old = locked();
    old.task_kind = TaskKind::NoTest;
    let found = weakenings(&old, &locked(), ChangeContext::BuildingWithoutUserNote);
    assert_eq!(found, []);
}

#[test]
fn dropping_a_pre_check_is_a_weakening() {
    let found = while_building(|new| new.pre_checks.retain(|command| command != "cargo clippy"));
    assert_eq!(
        found,
        [Weakening::PreCheckDropped {
            command: "cargo clippy".to_owned(),
        }]
    );
}

#[test]
fn changing_the_test_command_is_a_weakening() {
    let found = while_building(|new| new.test_command = "true".to_owned());
    assert_eq!(
        found,
        [Weakening::TestCommandChanged {
            old: "cargo test".to_owned(),
            new: "true".to_owned(),
        }]
    );
}

#[test]
fn letting_the_builder_change_an_existing_test_is_a_weakening() {
    let found = while_building(|new| {
        new.tests_allowed_to_change
            .insert("store::saves_a_run".to_owned());
    });
    assert_eq!(
        found,
        [Weakening::ExistingTestUnlocked {
            test: "store::saves_a_run".to_owned(),
        }]
    );
}

#[test]
fn a_change_before_building_or_after_your_builder_note_this_round_needs_no_ok() {
    let mut new = locked();
    new.min_tests = 0;
    new.finish_line_functions.clear();
    for context in [
        ChangeContext::BeforeBuilding,
        ChangeContext::BuildingAfterUserNote,
    ] {
        assert_eq!(weakenings(&locked(), &new, context), []);
    }
}

#[test]
fn a_finish_line_function_added_again_with_other_code_is_a_weakening() {
    let found = while_building(|new| {
        new.finish_line_functions
            .push(finish_line("saves", "assert!(true);"));
    });
    assert_eq!(
        found,
        [Weakening::FinishLineFunctionChanged {
            path: "tests/finish_line.rs".to_owned(),
            name: "saves".to_owned(),
        }]
    );
}

#[test]
fn reading_test_results_another_way_is_a_weakening_that_names_both_ways() {
    let found = while_building(|new| new.test_report = TestReportFormat::GoTestJson);
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].to_string(),
        "the way test results are read changes from `pass_or_fail` to `go_test_json`"
    );
}

#[test]
fn relabeling_a_refactor_is_a_weakening() {
    let mut refactor = locked();
    refactor.task_kind = TaskKind::Refactor;
    for new_kind in [TaskKind::Change, TaskKind::NoTest] {
        let mut new = refactor.clone();
        new.task_kind = new_kind;
        assert_eq!(
            weakenings(&refactor, &new, ChangeContext::BuildingWithoutUserNote),
            [Weakening::TaskRelabeled {
                old: TaskKind::Refactor,
                new: new_kind,
            }]
        );
    }
}

#[test]
fn every_change_that_loosens_nothing_is_still_named() {
    let mut old = locked();
    old.task_kind = TaskKind::NoTest;
    old.tests_allowed_to_change.insert("old_total".to_owned());
    let mut new = old.clone();
    new.task_kind = TaskKind::Change;
    new.pre_checks.reverse();
    new.pre_checks.push("cargo deny check".to_owned());
    new.min_tests = 42;
    new.test_files = patterns(&["spec/**"]);
    new.tests_allowed_to_change.clear();
    new.finish_line_functions
        .push(finish_line("reloads", "assert!(reload());"));
    assert_eq!(
        weakenings(&old, &new, ChangeContext::BuildingWithoutUserNote),
        []
    );
    assert_eq!(
        other_changes(&old, &new),
        [
            OtherChange::TaskRelabeled {
                old: TaskKind::NoTest,
                new: TaskKind::Change,
            },
            OtherChange::PreCheckAdded {
                command: "cargo deny check".to_owned(),
            },
            OtherChange::PreChecksReordered,
            OtherChange::MinTestsRaised { old: 41, new: 42 },
            OtherChange::TestFilesLocked {
                pattern: "spec/**".to_owned(),
            },
            OtherChange::ExistingTestLocked {
                test: "old_total".to_owned(),
            },
            OtherChange::FinishLineFunctionAdded {
                path: "tests/finish_line.rs".to_owned(),
                name: "reloads".to_owned(),
            },
        ]
    );
    assert_eq!(other_changes(&old, &old), []);
}

fn patterns(globs: &[&str]) -> Vec<ScopePattern> {
    globs
        .iter()
        .map(|glob| ScopePattern::new(glob).unwrap())
        .collect()
}

#[test]
fn unlocking_test_files_is_a_weakening() {
    let mut old = locked();
    old.test_files = patterns(&["spec/**", "tests/**"]);
    let mut new = old.clone();
    new.test_files = patterns(&["tests/**"]);
    assert_eq!(
        weakenings(&old, &new, ChangeContext::BuildingWithoutUserNote),
        [Weakening::TestFilesUnlocked {
            pattern: "spec/**".to_owned(),
        }]
    );
}

#[test]
fn reading_the_report_from_another_place_is_a_weakening() {
    let found = while_building(|new| {
        new.test_report_path = Some(RepoPath::new("build/report.xml").unwrap());
    });
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].to_string(),
        "the test results are read from `build/report.xml` and not from `the command's output`"
    );
}

#[test]
fn a_runner_that_writes_a_file_needs_its_path_outside_git() {
    let mut contract = locked();
    for format in [TestReportFormat::JunitXml, TestReportFormat::DotnetTrx] {
        contract.test_report = format;
        contract.test_report_path = None;
        assert_eq!(
            contract.check(),
            Err(ContractProblem::ReportNeedsPath(format))
        );
        contract.test_report_path = Some(RepoPath::new("build/results").unwrap());
        assert_eq!(contract.check(), Ok(()));
    }
    contract.test_report_path = Some(RepoPath::new("web/.GIT/report.xml").unwrap());
    assert_eq!(contract.check(), Err(ContractProblem::ReportInsideGit));
}
