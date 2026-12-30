use kratos_protocol::{
    AgentItem, CappedText, ItemStatus, TestProof, TestReport, TestRun, TestRunner, UnclearResult,
};
use kratos_test_runs::{
    CommandKind, read_chosen_command, read_command, read_report, same_command, test_part,
};

const SHOWN_OUTPUT_BYTES: usize = 8 * 1024;
const POWERSHELL_CALLED_ERROR_OUTPUT_A_FAILURE: &str = "NativeCommandError";
const NO_TESTS_EXITS: [i32; 2] = [0, 5];
const NOT_TESTED: [&str; 12] = [
    ".md", ".mdx", ".txt", ".rst", ".adoc", ".png", ".jpg", ".jpeg", ".gif", ".svg", ".webp",
    ".pdf",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunResult {
    Passed,
    Failed,
    FoundNoTests,
    Unclear(UnclearResult),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ObservedRun {
    pub run: TestRun,
    pub result: RunResult,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Freshness {
    Unchanged,
    Changed(Vec<String>),
    Unknown,
}

impl Freshness {
    pub(crate) fn new(changed: Option<Vec<String>>) -> Freshness {
        match changed {
            None => Freshness::Unknown,
            Some(files) if files.is_empty() => Freshness::Unchanged,
            Some(files) => Freshness::Changed(files),
        }
    }

    pub(crate) fn into_changed_files(self) -> Vec<String> {
        match self {
            Freshness::Changed(files) => files,
            Freshness::Unchanged | Freshness::Unknown => Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct JudgedRun {
    pub observed: ObservedRun,
    pub freshness: Freshness,
}

pub(crate) fn observe(item: &AgentItem, chosen: Option<&str>) -> Option<ObservedRun> {
    let AgentItem::Command {
        command,
        status,
        exit_code,
        output,
        tests,
        ..
    } = item
    else {
        return None;
    };
    if *status == ItemStatus::Declined || *status == ItemStatus::InProgress {
        return None;
    }
    let is_chosen = chosen.is_some_and(|chosen| same_command(command, chosen));
    let report = tests.clone().or_else(|| {
        (is_chosen && output.omitted_bytes == 0)
            .then(|| read_report(&output.text))
            .flatten()
    });
    let read = if is_chosen {
        read_chosen_command
    } else {
        read_command
    };
    let kind = kind_seen_in(read(command), &output.text, report.as_ref());
    Some(ObservedRun {
        result: result_of(kind, *exit_code, report.as_ref())?,
        run: TestRun {
            command: if is_chosen {
                command.clone()
            } else {
                test_part(command)
            },
            runner: TestRunner::Agent,
            exit_code: *exit_code,
            report,
            output: shown_output(&output.text),
        },
    })
}

fn kind_seen_in(kind: CommandKind, output: &str, report: Option<&TestReport>) -> CommandKind {
    let is_a_test = matches!(kind, CommandKind::RunsTests | CommandKind::MayRunTests);
    let exit_code_says_nothing = output.contains(POWERSHELL_CALLED_ERROR_OUTPUT_A_FAILURE)
        && report.is_some_and(|report| report.ran() > 0);
    if is_a_test && exit_code_says_nothing {
        CommandKind::ShowsResultOnlyInOutput
    } else {
        kind
    }
}

pub(crate) fn shown_output(output: &str) -> CappedText {
    CappedText::keeping_both_ends(output, SHOWN_OUTPUT_BYTES)
}

pub(crate) fn result_of(
    kind: CommandKind,
    exit_code: Option<i32>,
    report: Option<&TestReport>,
) -> Option<RunResult> {
    let shows_a_test_runner = report.is_some_and(|report| report.ran() > 0 || report.says_no_tests);
    match kind {
        CommandKind::NotATest => None,
        CommandKind::ShowsResultOnlyInOutput | CommandKind::HidesTestResult
            if report.is_some_and(|report| report.failed > 0) =>
        {
            Some(RunResult::Failed)
        }
        CommandKind::ShowsResultOnlyInOutput if report.is_some_and(|report| report.ran() > 0) => {
            Some(RunResult::Passed)
        }
        CommandKind::ShowsResultOnlyInOutput | CommandKind::HidesTestResult => {
            Some(RunResult::Unclear(UnclearResult::LaterStepHidesResult))
        }
        CommandKind::MayRunTests if !shows_a_test_runner => {
            Some(RunResult::Unclear(UnclearResult::MayNotBeATest))
        }
        CommandKind::MayRunTests | CommandKind::RunsTests => Some(finished(exit_code, report)),
    }
}

fn finished(exit_code: Option<i32>, report: Option<&TestReport>) -> RunResult {
    match (exit_code, report) {
        (_, Some(report)) if report.failed > 0 => RunResult::Failed,
        (None, _) => RunResult::Unclear(UnclearResult::NoResultYet),
        (Some(1), Some(report)) if report.says_no_tests => RunResult::FoundNoTests,
        (Some(code), Some(report)) if report.ran() == 0 && NO_TESTS_EXITS.contains(&code) => {
            RunResult::FoundNoTests
        }
        (Some(0), _) => RunResult::Passed,
        (Some(_), _) => RunResult::Failed,
    }
}

pub(crate) fn deciding_run(runs: Vec<JudgedRun>) -> Option<JudgedRun> {
    let latest_of_each: Vec<JudgedRun> = runs
        .iter()
        .enumerate()
        .filter(|(at, run)| {
            !runs[at + 1..]
                .iter()
                .any(|later| same_command(&later.observed.run.command, &run.observed.run.command))
        })
        .map(|(_, run)| run.clone())
        .collect();
    latest_of_each
        .into_iter()
        .enumerate()
        .max_by_key(|(at, run)| (weight(run), *at))
        .map(|(_, run)| run)
}

fn weight(run: &JudgedRun) -> u8 {
    match (run.observed.result, &run.freshness) {
        (RunResult::Failed | RunResult::Passed, Freshness::Changed(_)) => 2,
        (RunResult::Failed, _) => 4,
        (RunResult::Passed, Freshness::Unchanged) => 3,
        (RunResult::FoundNoTests, _) => 1,
        (RunResult::Passed, Freshness::Unknown) | (RunResult::Unclear(_), _) => 0,
    }
}

pub(crate) fn proof_of(run: &JudgedRun) -> TestProof {
    let ObservedRun { run: test, result } = run.observed.clone();
    match (result, &run.freshness) {
        (RunResult::Failed, _) => TestProof::Failed { run: test },
        (RunResult::FoundNoTests, _) => TestProof::FoundNoTests { run: test },
        (RunResult::Unclear(why), _) => TestProof::CannotTell { run: test, why },
        (RunResult::Passed, Freshness::Unchanged) => TestProof::Passed { run: test },
        (RunResult::Passed, Freshness::Changed(_)) => TestProof::ChangedAfterwards { run: test },
        (RunResult::Passed, Freshness::Unknown) => TestProof::CannotTell {
            run: test,
            why: UnclearResult::LaterChangesUnknown,
        },
    }
}

pub(crate) fn needs_no_test(files: &[String]) -> bool {
    files.iter().all(|file| {
        let file = file.to_lowercase();
        NOT_TESTED.iter().any(|ending| file.ends_with(ending))
    })
}

#[cfg(test)]
mod tests {
    use kratos_protocol::CommandPurpose;

    use super::*;

    fn command(command: &str, exit_code: Option<i32>, output: &str) -> AgentItem {
        AgentItem::Command {
            id: "c".into(),
            command: command.into(),
            purpose: CommandPurpose::Run,
            cwd: None,
            status: ItemStatus::Completed,
            exit_code,
            output: CappedText::new(output, 4096),
            tests: read_report(output),
        }
    }

    fn result(text: &str, exit_code: Option<i32>, output: &str) -> Option<RunResult> {
        observe(&command(text, exit_code, output), None).map(|observed| observed.result)
    }

    fn judged(text: &str, exit_code: i32, changed_since: &[&str]) -> JudgedRun {
        JudgedRun {
            observed: observe(&command(text, Some(exit_code), ""), None).unwrap(),
            freshness: Freshness::new(Some(
                changed_since
                    .iter()
                    .map(|path| (*path).to_owned())
                    .collect(),
            )),
        }
    }

    fn decided(runs: &[JudgedRun]) -> TestProof {
        proof_of(&deciding_run(runs.to_vec()).unwrap())
    }

    #[test]
    fn a_result_is_read_from_the_exit_code_and_the_counts() {
        let none = "test result: ok. 0 passed; 0 failed; 0 ignored;";
        let one_failed = "test result: FAILED. 3 passed; 1 failed; 0 ignored;";
        assert_eq!(result("cargo test", Some(0), ""), Some(RunResult::Passed));
        assert_eq!(result("cargo test", Some(101), ""), Some(RunResult::Failed));
        assert_eq!(
            result("cargo test typo", Some(0), none),
            Some(RunResult::FoundNoTests)
        );
        assert_eq!(
            result("cargo test typo && cargo fmt --check", Some(1), none),
            Some(RunResult::Failed)
        );
        assert_eq!(
            result("cargo test", None, ""),
            Some(RunResult::Unclear(UnclearResult::NoResultYet))
        );
        assert_eq!(
            result("cargo test | tail", Some(0), ""),
            Some(RunResult::Unclear(UnclearResult::LaterStepHidesResult))
        );
        assert_eq!(
            result("cargo test", Some(101), none),
            Some(RunResult::Failed)
        );
        assert_eq!(
            result("cargo test | tail", Some(0), one_failed),
            Some(RunResult::Failed)
        );
        assert_eq!(
            result("make check", Some(0), ""),
            Some(RunResult::Unclear(UnclearResult::MayNotBeATest))
        );
        assert_eq!(result("cargo build", Some(0), ""), None);
        let says_none = "No test files found, exiting with code 1";
        for command in ["npx vitest", "npm run test:unit"] {
            assert_eq!(
                result(command, Some(1), says_none),
                Some(RunResult::FoundNoTests)
            );
            assert_eq!(result(command, Some(2), says_none), Some(RunResult::Failed));
        }
        for (says_none, code, expected) in [
            ("no tests ran in 0.01s", 5, RunResult::FoundNoTests),
            ("no tests ran in 0.01s", 4, RunResult::Failed),
            (
                "go test ./...\n?   \texample.com/app\t[no test files]",
                0,
                RunResult::FoundNoTests,
            ),
        ] {
            assert_eq!(result("make check", Some(code), says_none), Some(expected));
        }
    }

    #[test]
    fn powershell_calling_error_output_a_failure_does_not_fail_the_tests() {
        let wrapped =
            |end: &str| format!("python : ...\nNativeCommandError\nRan 3 tests in 0s\n{end}");
        for command in [
            "python -m unittest 2>&1",
            "python -m unittest 2>&1 | Out-String",
        ] {
            assert_eq!(
                result(command, Some(1), &wrapped("OK")),
                Some(RunResult::Passed)
            );
            assert_eq!(
                result(command, Some(1), &wrapped("FAILED (errors=1)")),
                Some(RunResult::Failed)
            );
        }
        assert_eq!(
            result("python -m unittest 2>&1", Some(1), "NativeCommandError"),
            Some(RunResult::Failed)
        );
    }

    #[test]
    fn the_command_the_user_chose_is_a_test() {
        let item = command("bash -lc 'make thing'", Some(0), "");
        assert_eq!(observe(&item, None), None);
        assert_eq!(
            observe(&item, Some("make thing")).unwrap().result,
            RunResult::Passed
        );
        let hidden = command("cargo test | tail", Some(0), "");
        assert_eq!(
            observe(&hidden, Some("cargo test | tail")).unwrap().result,
            RunResult::Unclear(UnclearResult::LaterStepHidesResult)
        );
    }

    #[test]
    fn a_pass_is_unclear_when_later_changes_cannot_be_seen() {
        let run = JudgedRun {
            freshness: Freshness::new(None),
            ..judged("cargo test", 0, &[])
        };
        assert!(matches!(
            decided(&[run]),
            TestProof::CannotTell {
                why: UnclearResult::LaterChangesUnknown,
                ..
            }
        ));
    }

    #[test]
    fn a_failure_that_still_stands_beats_another_test_that_passed() {
        let runs = [
            judged("cargo test -p a", 1, &[]),
            judged("cargo test -p b", 0, &[]),
        ];
        assert!(matches!(decided(&runs), TestProof::Failed { .. }));
    }

    #[test]
    fn a_failure_that_was_fixed_and_run_again_is_a_pass() {
        let runs = [
            judged("cargo test", 1, &["src/a.rs"]),
            judged("cargo test", 0, &[]),
        ];
        assert!(matches!(decided(&runs), TestProof::Passed { .. }));
    }

    #[test]
    fn a_pass_before_the_last_change_says_so() {
        let runs = [judged("cargo test", 0, &["src/a.rs"])];
        assert!(matches!(
            decided(&runs),
            TestProof::ChangedAfterwards { .. }
        ));
    }

    #[test]
    fn a_clear_pass_beats_a_later_run_with_a_hidden_result() {
        let runs = [
            judged("cargo test", 0, &[]),
            judged("cargo test panes | tail", 0, &[]),
        ];
        assert!(matches!(decided(&runs), TestProof::Passed { .. }));
    }

    #[test]
    fn only_documents_and_pictures_need_no_test() {
        assert!(needs_no_test(&["README.md".into(), "a/LOGO.PNG".into()]));
        assert!(!needs_no_test(&["README.md".into(), "src/a.rs".into()]));
    }

    fn run_result_strategy() -> impl proptest::prelude::Strategy<Value = RunResult> {
        proptest::prop_oneof![
            proptest::prelude::Just(RunResult::Passed),
            proptest::prelude::Just(RunResult::Failed),
            proptest::prelude::Just(RunResult::FoundNoTests),
            proptest::prelude::Just(RunResult::Unclear(UnclearResult::NoResultYet)),
            proptest::prelude::Just(RunResult::Unclear(UnclearResult::LaterStepHidesResult)),
            proptest::prelude::Just(RunResult::Unclear(UnclearResult::MayNotBeATest)),
        ]
    }

    fn freshness_strategy() -> impl proptest::prelude::Strategy<Value = Freshness> {
        proptest::prop_oneof![
            proptest::prelude::Just(Freshness::Unchanged),
            proptest::prelude::Just(Freshness::Unknown),
            proptest::prelude::Just(Freshness::Changed(vec!["src/lib.rs".into()])),
        ]
    }

    fn judged_run_strategy() -> impl proptest::prelude::Strategy<Value = JudgedRun> {
        use proptest::prelude::Strategy as _;
        (
            proptest::prop_oneof![
                proptest::prelude::Just("cargo test -p a".to_owned()),
                proptest::prelude::Just("cargo test -p b".to_owned()),
                proptest::prelude::Just("pytest".to_owned()),
            ],
            run_result_strategy(),
            freshness_strategy(),
        )
            .prop_map(|(cmd, result, freshness)| JudgedRun {
                observed: ObservedRun {
                    run: TestRun {
                        command: cmd,
                        runner: TestRunner::Agent,
                        exit_code: Some(0),
                        report: None,
                        output: CappedText::new("", 64),
                    },
                    result,
                },
                freshness,
            })
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(128))]

        #[test]
        fn deciding_run_never_proves_passed_if_an_unchanged_latest_failure_stands(
            runs in proptest::collection::vec(judged_run_strategy(), 1..8)
        ) {
            let mut latest: Vec<&JudgedRun> = Vec::new();
            for (i, run) in runs.iter().enumerate() {
                let superseded = runs[i + 1..]
                    .iter()
                    .any(|later| same_command(&later.observed.run.command, &run.observed.run.command));
                if !superseded {
                    latest.push(run);
                }
            }
            let decided = deciding_run(runs.clone()).expect("non-empty runs");
            let proof = proof_of(&decided);
            let standing_failure = latest
                .iter()
                .any(|run| run.observed.result == RunResult::Failed && !matches!(run.freshness, Freshness::Changed(_)));
            if standing_failure {
                let is_failed = matches!(proof, TestProof::Failed { .. });
                proptest::prop_assert!(is_failed);
            }
            if matches!(proof, TestProof::Passed { .. }) {
                proptest::prop_assert_eq!(decided.observed.result, RunResult::Passed);
                proptest::prop_assert_eq!(decided.freshness, Freshness::Unchanged);
            }
        }
    }
}
