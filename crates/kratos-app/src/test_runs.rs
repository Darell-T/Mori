use std::{collections::HashMap, time::SystemTime};

use gpui::SharedString;
use kratos_protocol::{AgentItem, ItemStatus, RunningTests, TestRunEnd, TestRunId};
use kratos_test_runs::{CommandKind, ProgressCounter, read_command};

use crate::{as_shown, live::KEPT_OUTPUT, proof::with_commas};

#[derive(Debug, Default)]
pub(crate) enum TestsNow {
    #[default]
    NotRunning,
    Asked,
    Running(KratosRun),
    NoResult(SharedString),
}

#[derive(Debug)]
pub(crate) struct KratosRun {
    id: TestRunId,
    command: SharedString,
    since: SystemTime,
    output: String,
    counter: ProgressCounter,
    why_not_stopped: Option<SharedString>,
    shows: RunShows,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RunShows {
    #[default]
    OneLine,
    Output,
    EveryFailedTest,
}

impl RunShows {
    fn opened_or_closed(self) -> Self {
        match self {
            Self::OneLine => Self::Output,
            Self::Output | Self::EveryFailedTest => Self::OneLine,
        }
    }

    fn more_or_fewer_tests(self) -> Self {
        match self {
            Self::EveryFailedTest => Self::Output,
            Self::OneLine | Self::Output => Self::EveryFailedTest,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TestsAct {
    OpenOrClose,
    MoreOrFewerTests,
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RunningTest {
    pub(crate) command: SharedString,
    pub(crate) since: SystemTime,
    pub(crate) counts: Counts,
    pub(crate) failed_tests: Vec<String>,
    pub(crate) output: SharedString,
    pub(crate) why_not_stopped: Option<SharedString>,
    pub(crate) shows: RunShows,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub(crate) passed: u32,
    pub(crate) failed: u32,
}

impl Counts {
    pub(crate) fn of(counter: &ProgressCounter) -> Self {
        Self {
            passed: counter.passed(),
            failed: counter.failed(),
        }
    }

    pub(crate) fn passed_words(self) -> Option<String> {
        (self != Self::default()).then(|| format!("{} passed", with_commas(self.passed as usize)))
    }

    pub(crate) fn failed_words(self) -> Option<String> {
        (self.failed > 0).then(|| format!("{} failed", with_commas(self.failed as usize)))
    }
}

impl RunningTest {
    pub(crate) fn newest_line(&self) -> SharedString {
        let line = self.output.lines().rev().map(str::trim);
        let newest = line.into_iter().find(|line| !line.is_empty());
        newest.unwrap_or_default().to_owned().into()
    }
}

impl TestsNow {
    pub(crate) fn can_start(&self) -> bool {
        matches!(self, Self::NotRunning | Self::NoResult(_))
    }

    pub(crate) fn why_no_result(&self) -> Option<&SharedString> {
        match self {
            Self::NoResult(why) => Some(why),
            Self::NotRunning | Self::Asked | Self::Running(_) => None,
        }
    }

    pub(crate) fn accepted(&mut self, run: RunningTests) {
        if matches!(self, Self::Asked) {
            self.started(run);
        }
    }

    pub(crate) fn refused(&mut self, why: SharedString) {
        if matches!(self, Self::Asked) {
            *self = Self::NoResult(why);
        }
    }

    pub(crate) fn could_not(&mut self, problem: SharedString) {
        if self.can_start() {
            *self = Self::NoResult(problem);
        }
    }

    pub(crate) fn found(&mut self, run: Option<RunningTests>) {
        match run {
            Some(run) => self.started(run),
            None => self.engine_stopped(),
        }
    }

    pub(crate) fn engine_stopped(&mut self) {
        if matches!(self, Self::Running(_)) {
            *self = Self::NotRunning;
        }
    }

    pub(crate) fn forget_problem(&mut self) {
        if matches!(self, Self::NoResult(_)) {
            *self = Self::NotRunning;
        }
    }

    pub(crate) fn started(&mut self, run: RunningTests) {
        if matches!(self, Self::Running(known) if known.id == run.id) {
            return;
        }
        let mut counter = ProgressCounter::default();
        counter.read(&run.output);
        *self = Self::Running(KratosRun {
            id: run.id,
            command: as_shown::short_command(&run.command),
            since: run.started_at.instant(),
            output: run.output,
            counter,
            why_not_stopped: None,
            shows: RunShows::default(),
        });
    }

    pub(crate) fn open_or_close(&mut self) {
        if let Self::Running(run) = self {
            run.shows = run.shows.opened_or_closed();
        }
    }

    pub(crate) fn more_or_fewer_tests(&mut self) {
        if let Self::Running(run) = self {
            run.shows = run.shows.more_or_fewer_tests();
        }
    }

    pub(crate) fn stop_asked(&mut self) -> Option<TestRunId> {
        let Self::Running(run) = self else {
            return None;
        };
        run.why_not_stopped = None;
        Some(run.id.clone())
    }

    pub(crate) fn not_stopped(&mut self, id: &TestRunId, problem: SharedString) {
        if let Self::Running(run) = self
            && run.id == *id
        {
            run.why_not_stopped = Some(problem);
        }
    }

    pub(crate) fn output_grew(&mut self, id: &TestRunId, more: &str) -> bool {
        let Self::Running(run) = self else {
            return false;
        };
        if run.id != *id {
            return false;
        }
        run.counter.read(more);
        run.output.push_str(more);
        keep_end(&mut run.output);
        true
    }

    pub(crate) fn ended(&mut self, id: &TestRunId, end: TestRunEnd) -> bool {
        let Self::Running(run) = self else {
            return false;
        };
        if run.id != *id {
            return false;
        }
        let command = &run.command;
        *self = match end {
            TestRunEnd::Finished | TestRunEnd::Stopped => Self::NotRunning,
            TestRunEnd::TimedOut => {
                Self::NoResult(format!("{command} ran for too long, so Kratos stopped it.").into())
            }
            TestRunEnd::CouldNotRun { error } => {
                Self::NoResult(format!("{command} couldn't run: {error}").into())
            }
        };
        true
    }

    pub(crate) fn running(&self) -> Option<RunningTest> {
        let Self::Running(run) = self else {
            return None;
        };
        Some(RunningTest {
            command: run.command.clone(),
            since: run.since,
            counts: Counts::of(&run.counter),
            failed_tests: run.counter.failed_tests().to_vec(),
            output: run.output.clone().into(),
            why_not_stopped: run.why_not_stopped.clone(),
            shows: run.shows,
        })
    }
}

pub(crate) fn keep_end(output: &mut String) {
    if output.len() > KEPT_OUTPUT * 2 {
        let from = output.ceil_char_boundary(output.len() - KEPT_OUTPUT);
        output.drain(..from);
    }
}

#[derive(Debug, Default)]
pub(crate) struct AgentsTests {
    counters: HashMap<String, ProgressCounter>,
}

impl AgentsTests {
    pub(crate) fn step_began(&mut self, item: &AgentItem) {
        if let AgentItem::Command {
            id,
            command,
            status: ItemStatus::InProgress,
            output,
            ..
        } = item
            && matches!(
                read_command(command),
                CommandKind::RunsTests
                    | CommandKind::HidesTestResult
                    | CommandKind::ShowsResultOnlyInOutput
            )
        {
            let mut counter = ProgressCounter::default();
            counter.read(&output.text);
            self.counters.insert(id.clone(), counter);
        }
    }

    pub(crate) fn output_grew(&mut self, step: &str, more: &str) {
        if let Some(counter) = self.counters.get_mut(step) {
            counter.read(more);
        }
    }

    pub(crate) fn counter_of(&self, step: &str) -> Option<&ProgressCounter> {
        self.counters.get(step)
    }
}

#[cfg(test)]
pub(crate) mod samples {
    use kratos_protocol::{ThreadId, Timestamp};

    use super::*;

    pub(crate) fn started(id: &str) -> RunningTests {
        RunningTests {
            id: TestRunId::new(id.into()),
            thread_id: ThreadId::new("t".into()),
            command: "cargo test".into(),
            started_at: Timestamp::now().expect("the clock reads"),
            output: String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{samples::started, *};

    fn id(id: &str) -> TestRunId {
        TestRunId::new(id.into())
    }

    fn running() -> TestsNow {
        let mut tests = TestsNow::Asked;
        tests.started(started("run-1"));
        tests
    }

    #[test]
    fn counts_grow_with_the_output_and_the_newest_line_is_at_hand() {
        let mut tests = running();
        assert!(tests.output_grew(&id("run-1"), "   Compiling app\n\n"));
        let run = tests.running().expect("a run");
        assert_eq!(run.counts.passed_words(), None);
        assert_eq!(run.newest_line(), "Compiling app");
        tests.output_grew(&id("run-1"), "test a ... ok\ntest b ... FAILED\n");
        let run = tests.running().expect("a run");
        assert_eq!(run.counts.passed_words().as_deref(), Some("1 passed"));
        assert_eq!(run.counts.failed_words().as_deref(), Some("1 failed"));
        assert_eq!(run.failed_tests, ["b"]);
    }

    #[test]
    fn news_about_another_run_changes_nothing() {
        let mut tests = running();
        assert!(!tests.output_grew(&id("run-0"), "test a ... ok\n"));
        assert!(!tests.ended(&id("run-0"), TestRunEnd::Finished));
        assert!(tests.running().is_some());
    }

    #[test]
    fn hearing_of_a_run_twice_keeps_what_it_said_so_far() {
        let mut tests = running();
        tests.output_grew(&id("run-1"), "test a ... ok\n");
        tests.started(started("run-1"));
        assert_eq!(tests.running().expect("a run").counts.passed, 1);
    }

    #[test]
    fn stopping_leaves_nothing_behind_and_a_problem_is_said() {
        let ended = |end| {
            let mut tests = running();
            tests.ended(&id("run-1"), end);
            assert!(tests.can_start());
            tests.why_no_result().cloned()
        };
        assert_eq!(ended(TestRunEnd::Stopped), None);
        assert_eq!(ended(TestRunEnd::Finished), None);
        assert_eq!(
            ended(TestRunEnd::TimedOut).as_deref(),
            Some("cargo test ran for too long, so Kratos stopped it.")
        );
        let error = "no such program".to_owned();
        assert_eq!(
            ended(TestRunEnd::CouldNotRun { error }).as_deref(),
            Some("cargo test couldn't run: no such program")
        );
    }

    #[test]
    fn tests_piped_through_powershell_are_counted_live() {
        let step: AgentItem = serde_json::from_value(serde_json::json!({
            "type": "command",
            "id": "step",
            "status": "inProgress",
            "command": "python -m unittest 2>&1 | Out-String",
            "output": { "text": "", "omittedBytes": 0 },
        }))
        .expect("a command");
        let mut tests = AgentsTests::default();
        tests.step_began(&step);
        assert!(tests.counter_of("step").is_some());
    }

    #[test]
    fn a_long_output_keeps_its_end() {
        let mut tests = running();
        let line = "é\n".repeat(KEPT_OUTPUT);
        tests.output_grew(&id("run-1"), &line);
        tests.output_grew(&id("run-1"), "the end");
        let run = tests.running().expect("a run");
        assert!(run.output.len() <= KEPT_OUTPUT * 2 + 7);
        assert_eq!(run.newest_line(), "the end");
    }
}
