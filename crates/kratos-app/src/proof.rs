use gpui::SharedString;
use kratos_protocol::{TestProof, TestReport, TestRun, UnclearResult, VanishedTests, WorkProof};

use kratos_test_runs::same_command;

use crate::{
    as_shown,
    live::{Edits, Lines, Part, StepState},
};

pub(crate) const FAILED_TESTS_AT_FIRST: usize = 5;
const COMMAND_LINES: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CheckedWork {
    proof: WorkProof,
    missing_tests: MissingTests,
    opened: Vec<ProofPart>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MissingTests {
    SaidElsewhere,
    SaidHere,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProofPart {
    Line,
    EveryFailedTest,
    Output,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    Passed,
    Failed,
    Late,
    Vanished,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Word {
    Said(SharedString),
    Command(SharedString),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Headline {
    pub(crate) mark: Mark,
    pub(crate) words: Vec<Word>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Offer {
    Run(String),
    CountAsTest(String),
    SetTestCommand,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProofRow {
    Vanished {
        test: SharedString,
        how: &'static str,
    },
    FailedTest(SharedString),
    MoreFailedTests(usize),
    FewerFailedTests,
    File {
        path: SharedString,
        lines: Lines,
        when: FileChanged,
    },
    Tests {
        command: SharedString,
        result: SharedString,
    },
    Output(SharedString),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileChanged {
    BeforeTests,
    AfterTests,
}

impl CheckedWork {
    pub(crate) fn new(proof: WorkProof) -> Self {
        Self {
            proof,
            missing_tests: MissingTests::SaidElsewhere,
            opened: Vec::new(),
        }
    }

    pub(crate) fn has_no_tests_to_run(&self) -> bool {
        self.proof.tests == TestProof::NoneInProject
    }

    pub(crate) fn say_tests_are_missing(&mut self) {
        self.missing_tests = MissingTests::SaidHere;
    }

    pub(crate) fn is_open(&self, part: ProofPart) -> bool {
        self.opened.contains(&part)
    }

    pub(crate) fn toggle(&mut self, part: ProofPart) {
        crate::ui::toggle_item(&mut self.opened, part);
    }

    pub(crate) fn headline(&self, projects_command: Option<&str>) -> Option<Headline> {
        let (mark, words) = match self.proof.tests.run() {
            Some(run) => self.said_of_run(run, projects_command),
            None => self.said_without_run()?,
        };
        Some(Headline { mark, words })
    }

    fn said_of_run(&self, run: &TestRun, projects_command: Option<&str>) -> (Mark, Vec<Word>) {
        let command = Word::Command(as_shown::short_command(&run.command));
        let vanished = vanished_words(&self.proof.vanished);
        match &self.proof.tests {
            TestProof::ChangedAfterwards { .. } => {
                let files = counted(self.proof.changed_since_test.len(), "file");
                let before = said(&format!("{files} changed after"));
                (Mark::Late, vec![before, command, said("passed")])
            }
            TestProof::Failed { .. } => (Mark::Failed, vec![command, said(&how_it_failed(run))]),
            TestProof::FoundNoTests { .. } => {
                (Mark::Unknown, vec![command, said("found no tests")])
            }
            TestProof::CannotTell { why, .. } => {
                let why = why_unclear(run, *why, projects_command);
                (Mark::Unknown, unclear_words(why, command))
            }
            TestProof::Passed { .. } | TestProof::NotRun { .. } | TestProof::NoneInProject => {
                match vanished {
                    Some(vanished) => {
                        let passed = said(&format!("passed, but {vanished}"));
                        (Mark::Vanished, vec![command, passed])
                    }
                    None => {
                        let passed = said("passed after the last change");
                        (Mark::Passed, vec![command, passed])
                    }
                }
            }
        }
    }

    fn said_without_run(&self) -> Option<(Mark, Vec<Word>)> {
        let is_missing = self.has_no_tests_to_run();
        let (mark, words) = match vanished_words(&self.proof.vanished) {
            Some(vanished) if is_missing => (Mark::Vanished, vanished),
            Some(vanished) => (Mark::Vanished, format!("No tests were run, and {vanished}")),
            None if !is_missing => (Mark::Unknown, "No tests were run".to_owned()),
            None if self.missing_tests == MissingTests::SaidHere => (
                Mark::Unknown,
                "Kratos found no tests in this project".to_owned(),
            ),
            None => return None,
        };
        Some((mark, vec![said(&words)]))
    }

    pub(crate) fn offer(&self, projects_command: Option<&str>) -> Option<Offer> {
        match &self.proof.tests {
            TestProof::ChangedAfterwards { run } => Some(Offer::Run(run.command.clone())),
            TestProof::NotRun { command } => Some(Offer::Run(command.clone())),
            TestProof::CannotTell { run, why } => match why_unclear(run, *why, projects_command) {
                UnclearResult::MayNotBeATest => Some(Offer::CountAsTest(run.command.clone())),
                UnclearResult::NoResultYet | UnclearResult::LaterChangesUnknown => {
                    Some(Offer::Run(run.command.clone()))
                }
                UnclearResult::LaterStepHidesResult => None,
            },
            TestProof::NoneInProject => Some(Offer::SetTestCommand),
            TestProof::Passed { .. }
            | TestProof::Failed { .. }
            | TestProof::FoundNoTests { .. } => None,
        }
    }

    pub(crate) fn rows(&self, parts: &[Part]) -> Vec<ProofRow> {
        let mut rows = self.vanished_rows();
        rows.extend(self.failed_rows());
        let (late, before): (Vec<&String>, Vec<&String>) = self
            .proof
            .files
            .iter()
            .partition(|file| self.proof.changed_since_test.contains(file));
        let file = |path: &String, when| ProofRow::File {
            path: path.clone().into(),
            lines: lines_changed_in(path, parts),
            when,
        };
        rows.extend(
            before
                .iter()
                .map(|path| file(path, FileChanged::BeforeTests)),
        );
        rows.extend(self.proof.tests.run().map(|run| ProofRow::Tests {
            command: as_shown::first_steps(&run.command, COMMAND_LINES),
            result: result_words(&self.proof.tests, run).into(),
        }));
        rows.extend(late.iter().map(|path| file(path, FileChanged::AfterTests)));
        rows.extend(
            self.proof
                .tests
                .run()
                .map(|run| run.output.text.trim_end())
                .filter(|output| !output.is_empty())
                .map(|output| ProofRow::Output(output.to_owned().into())),
        );
        rows
    }

    fn vanished_rows(&self) -> Vec<ProofRow> {
        let VanishedTests {
            removed,
            switched_off,
        } = &self.proof.vanished;
        let rows = |tests: &[String], how| {
            tests
                .iter()
                .map(|test| ProofRow::Vanished {
                    test: test.clone().into(),
                    how,
                })
                .collect::<Vec<_>>()
        };
        let mut vanished = rows(removed, "removed");
        vanished.extend(rows(switched_off, "skipped"));
        vanished
    }

    fn failed_rows(&self) -> Vec<ProofRow> {
        let Some(report) = self.proof.tests.run().and_then(|run| run.report.as_ref()) else {
            return Vec::new();
        };
        let shows_all = self.is_open(ProofPart::EveryFailedTest);
        failed_tests(&report.failed_tests, shows_all)
    }
}

fn said(words: &str) -> Word {
    Word::Said(words.to_owned().into())
}

fn why_unclear(run: &TestRun, why: UnclearResult, projects_command: Option<&str>) -> UnclearResult {
    let is_the_projects = projects_command.is_some_and(|known| same_command(&run.command, known));
    match why {
        UnclearResult::MayNotBeATest if is_the_projects => UnclearResult::NoResultYet,
        _ => why,
    }
}

fn unclear_words(why: UnclearResult, command: Word) -> Vec<Word> {
    let (before, after) = match why {
        UnclearResult::MayNotBeATest => ("Does", "run tests?"),
        UnclearResult::LaterStepHidesResult | UnclearResult::NoResultYet => {
            ("Can't tell if", "passed")
        }
        UnclearResult::LaterChangesUnknown => ("Can't tell if files changed after", "passed"),
    };
    vec![said(before), command, said(after)]
}

pub(crate) fn failed_tests(names: &[String], shows_all: bool) -> Vec<ProofRow> {
    let more = names.len().saturating_sub(FAILED_TESTS_AT_FIRST);
    let shown = if shows_all {
        names.len()
    } else {
        FAILED_TESTS_AT_FIRST
    };
    let mut rows: Vec<ProofRow> = names
        .iter()
        .take(shown)
        .map(|name| ProofRow::FailedTest(name.clone().into()))
        .collect();
    match (more, shows_all) {
        (0, _) => {}
        (_, true) => rows.push(ProofRow::FewerFailedTests),
        (more, false) => rows.push(ProofRow::MoreFailedTests(more)),
    }
    rows
}

pub(crate) fn with_commas(count: usize) -> String {
    let digits = count.to_string();
    let mut words = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            words.push(',');
        }
        words.push(digit);
    }
    words
}

fn counted(count: usize, thing: &str) -> String {
    match count {
        1 => format!("1 {thing}"),
        _ => format!("{} {thing}s", with_commas(count)),
    }
}

fn vanished_words(vanished: &VanishedTests) -> Option<String> {
    let (removed, skipped) = (vanished.removed.len(), vanished.switched_off.len());
    let how = match (removed, skipped) {
        (0, 0) => return None,
        (_, 0) => "removed",
        (0, _) => "skipped",
        (_, _) => "removed or skipped",
    };
    let count = removed + skipped;
    let were = if count == 1 { "was" } else { "were" };
    Some(format!("{} {were} {how}", counted(count, "test")))
}

fn how_it_failed(run: &TestRun) -> String {
    match &run.report {
        Some(report) if report.failed > 0 => format!(
            "failed, {} of {}",
            with_commas(report.failed as usize),
            with_commas(report.ran() as usize)
        ),
        _ => "failed".to_owned(),
    }
}

fn how_it_ended(exit_code: Option<i32>) -> &'static str {
    match exit_code {
        Some(0) => "ended without an error",
        Some(_) => "ended with an error",
        None => "",
    }
}

fn result_words(tests: &TestProof, run: &TestRun) -> String {
    let count = |count: u32| with_commas(count as usize);
    let counts = match &run.report {
        Some(TestReport { passed, failed, .. }) if passed + failed > 0 => match failed {
            0 => format!("{} passed", count(*passed)),
            _ => format!("{} passed, {} failed", count(*passed), count(*failed)),
        },
        _ => String::new(),
    };
    match tests {
        TestProof::CannotTell {
            why: UnclearResult::LaterStepHidesResult,
            ..
        } => "a later step hides the result".to_owned(),
        TestProof::CannotTell {
            why: UnclearResult::NoResultYet,
            ..
        } => "it never said how it ended".to_owned(),
        TestProof::CannotTell {
            why: UnclearResult::MayNotBeATest,
            ..
        } => how_it_ended(run.exit_code).to_owned(),
        _ => counts,
    }
}

fn lines_changed_in(file: &str, parts: &[Part]) -> Lines {
    let edits = parts.iter().filter_map(|part| match part {
        Part::Changes {
            edits,
            state: StepState::Done,
            ..
        } if edits.files.iter().any(|edited| is_same_file(edited, file)) => Some(only_its(edits)),
        _ => None,
    });
    edits.reduce(Lines::and).unwrap_or_default()
}

fn only_its(edits: &Edits) -> Lines {
    if edits.files.len() == 1 {
        edits.lines
    } else {
        Lines::Unknown
    }
}

fn is_same_file(edited: &str, file: &str) -> bool {
    let edited = edited.replace('\\', "/");
    edited == file
        || edited
            .strip_suffix(file)
            .is_some_and(|folder| folder.ends_with('/'))
}

#[cfg(test)]
pub(crate) mod samples {
    use kratos_protocol::{CappedText, TestRunner, TurnId};

    use super::*;

    pub(crate) fn run_of(command: &str, passed: u32, failed: u32) -> TestRun {
        TestRun {
            command: command.into(),
            runner: TestRunner::Agent,
            exit_code: Some(i32::from(failed > 0)),
            report: Some(TestReport {
                passed,
                failed,
                skipped: 0,
                failed_tests: (0..failed).map(|at| format!("width::case_{at}")).collect(),
                says_no_tests: false,
            }),
            output: CappedText::new("the last line", 4096),
        }
    }

    pub(crate) fn proof_with(tests: TestProof) -> WorkProof {
        WorkProof {
            turn_id: TurnId::new("turn-1".into()),
            files: vec!["src/sidebar.rs".into(), "src/split.rs".into()],
            changed_since_test: Vec::new(),
            tests,
            vanished: VanishedTests::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        samples::{proof_with, run_of},
        *,
    };

    fn line_of(work: &CheckedWork) -> Option<String> {
        let headline = work.headline(None)?;
        let words = headline.words.iter().map(|word| match word {
            Word::Said(words) | Word::Command(words) => words.to_string(),
        });
        Some(words.collect::<Vec<_>>().join(" "))
    }

    fn checked(tests: TestProof) -> CheckedWork {
        CheckedWork::new(proof_with(tests))
    }

    #[test]
    fn the_line_names_the_command_and_what_it_proved() {
        let run = || run_of("cargo test", 176, 2);
        let says = |tests| line_of(&checked(tests)).expect("a line");
        assert_eq!(
            says(TestProof::Passed { run: run() }),
            "cargo test passed after the last change"
        );
        assert_eq!(
            says(TestProof::Failed { run: run() }),
            "cargo test failed, 2 of 178"
        );
        assert_eq!(
            says(TestProof::FoundNoTests { run: run() }),
            "cargo test found no tests"
        );
        assert_eq!(
            says(TestProof::NotRun {
                command: "cargo test".into()
            }),
            "No tests were run"
        );
        assert_eq!(
            says(TestProof::CannotTell {
                run: run_of("make check", 0, 0),
                why: UnclearResult::MayNotBeATest
            }),
            "Does make check run tests?"
        );
        assert_eq!(
            says(TestProof::CannotTell {
                run: run(),
                why: UnclearResult::LaterStepHidesResult
            }),
            "Can't tell if cargo test passed"
        );
    }

    #[test]
    fn a_failure_without_counts_makes_none_up() {
        let mut run = run_of("cargo test", 0, 0);
        run.report = None;
        let failed = checked(TestProof::Failed { run });
        assert_eq!(line_of(&failed).as_deref(), Some("cargo test failed"));
    }

    #[test]
    fn a_file_changed_too_late_is_listed_after_the_tests() {
        let mut proof = proof_with(TestProof::ChangedAfterwards {
            run: run_of("cargo test", 178, 0),
        });
        proof.changed_since_test = vec!["src/sidebar.rs".into()];
        let work = CheckedWork::new(proof);
        assert_eq!(
            line_of(&work).as_deref(),
            Some("1 file changed after cargo test passed")
        );
        assert_eq!(work.offer(None), Some(Offer::Run("cargo test".into())));
        let rows = work.rows(&[]);
        assert!(
            matches!(&rows[0], ProofRow::File { path, when: FileChanged::BeforeTests, .. } if path == "src/split.rs")
        );
        assert!(matches!(&rows[1], ProofRow::Tests { result, .. } if result == "178 passed"));
        assert!(
            matches!(&rows[2], ProofRow::File { path, when: FileChanged::AfterTests, .. } if path == "src/sidebar.rs")
        );
    }

    #[test]
    fn vanished_tests_are_named_first_and_counted_in_the_line() {
        let mut proof = proof_with(TestProof::Passed {
            run: run_of("cargo test", 176, 0),
        });
        proof.vanished = VanishedTests {
            removed: vec!["keeps_width".into()],
            switched_off: vec!["keeps_height".into()],
        };
        let work = CheckedWork::new(proof.clone());
        assert_eq!(
            line_of(&work).as_deref(),
            Some("cargo test passed, but 2 tests were removed or skipped")
        );
        assert_eq!(work.headline(None).expect("a line").mark, Mark::Vanished);
        let named = |test: &str, how| ProofRow::Vanished {
            test: test.to_owned().into(),
            how,
        };
        assert_eq!(
            work.rows(&[])[..2],
            [
                named("keeps_width", "removed"),
                named("keeps_height", "skipped")
            ]
        );
        proof.vanished.switched_off.clear();
        assert_eq!(
            line_of(&CheckedWork::new(proof)).as_deref(),
            Some("cargo test passed, but 1 test was removed")
        );
    }

    #[test]
    fn five_failed_tests_show_until_the_rest_are_asked_for() {
        let mut work = checked(TestProof::Failed {
            run: run_of("cargo test", 963, 37),
        });
        assert_eq!(
            line_of(&work).as_deref(),
            Some("cargo test failed, 37 of 1,000")
        );
        assert_eq!(work.rows(&[])[5], ProofRow::MoreFailedTests(32));
        work.toggle(ProofPart::EveryFailedTest);
        let rows = work.rows(&[]);
        assert!(matches!(rows[36], ProofRow::FailedTest(_)));
        assert_eq!(rows[37], ProofRow::FewerFailedTests);
    }

    #[test]
    fn a_command_that_may_not_be_a_test_says_how_it_ended() {
        let ended = |exit_code| {
            let run = TestRun {
                exit_code,
                ..run_of("make check", 0, 0)
            };
            let why = UnclearResult::MayNotBeATest;
            result_words(
                &TestProof::CannotTell {
                    run: run.clone(),
                    why,
                },
                &run,
            )
        };
        assert_eq!(ended(Some(0)), "ended without an error");
        assert_eq!(ended(Some(2)), "ended with an error");
        assert_eq!(ended(None), "");
    }

    #[test]
    fn counting_a_command_as_a_test_keeps_how_it_ended() {
        let command = "bash -lc 'make check'";
        let work = checked(TestProof::CannotTell {
            run: run_of(command, 0, 0),
            why: UnclearResult::MayNotBeATest,
        });
        let result = |work: &CheckedWork| {
            work.rows(&[]).into_iter().find_map(|row| match row {
                ProofRow::Tests { result, .. } => Some(result),
                _ => None,
            })
        };
        let says = |known| {
            let words = work.headline(known).expect("a line").words;
            (words[0].clone(), work.offer(known))
        };
        let asks = (said("Does"), Some(Offer::CountAsTest(command.into())));
        assert_eq!(says(None), asks);
        assert_eq!(says(Some("cargo test")), asks);
        let runs = (said("Can't tell if"), Some(Offer::Run(command.into())));
        assert_eq!(says(Some("make check")), runs);
        assert_eq!(says(Some(command)), runs);
        assert_eq!(result(&work).as_deref(), Some("ended without an error"));
    }

    #[test]
    fn a_pass_that_may_be_out_of_date_says_so_and_can_be_run_again() {
        let work = checked(TestProof::CannotTell {
            run: run_of("cargo test", 178, 0),
            why: UnclearResult::LaterChangesUnknown,
        });
        assert_eq!(
            line_of(&work).as_deref(),
            Some("Can't tell if files changed after cargo test passed")
        );
        assert_eq!(work.offer(None), Some(Offer::Run("cargo test".into())));
    }

    #[test]
    fn a_project_without_tests_is_mentioned_only_where_it_was_first_said() {
        let mut work = checked(TestProof::NoneInProject);
        assert_eq!(line_of(&work), None);
        work.say_tests_are_missing();
        assert_eq!(
            line_of(&work).as_deref(),
            Some("Kratos found no tests in this project")
        );
        assert_eq!(work.offer(None), Some(Offer::SetTestCommand));
    }

    #[test]
    fn a_file_shows_its_own_lines_and_never_a_shared_count() {
        let edited = |files: &[&str]| Part::Changes {
            id: "c".into(),
            edits: Edits {
                files: files.iter().map(|&file| file.to_owned()).collect(),
                lines: Lines::Counted {
                    added: 18,
                    removed: 2,
                },
                ..Edits::default()
            },
            state: StepState::Done,
        };
        let alone = [edited(&["C:\\app\\src\\split.rs"])];
        assert_eq!(
            lines_changed_in("src/split.rs", &alone),
            Lines::Counted {
                added: 18,
                removed: 2
            }
        );
        let shared = [edited(&["src/split.rs", "src/sidebar.rs"])];
        assert_eq!(lines_changed_in("src/split.rs", &shared), Lines::Unknown);
        assert_eq!(
            lines_changed_in("src/split.rs", &[edited(&["src/other_split.rs"])]),
            Lines::Unknown
        );
    }
}
