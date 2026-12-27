use kratos_protocol::TestReport;

const MAX_NAMES: usize = 200;

pub fn read_report(output: &str) -> Option<TestReport> {
    let plain = without_colors(output);
    let lines: Vec<&str> = plain.lines().collect();
    [cargo, nextest, pytest, unittest, javascript, go]
        .iter()
        .find_map(|read| read(&lines))
        .map(|mut report| {
            report.failed_tests.truncate(MAX_NAMES);
            report
        })
}

#[derive(Debug, Default)]
pub struct ProgressCounter {
    unfinished_line: String,
    passed: u32,
    failed: u32,
    failed_tests: Vec<String>,
}

impl ProgressCounter {
    pub fn read(&mut self, output: &str) {
        self.unfinished_line.push_str(output);
        while let Some(end) = self.unfinished_line.find('\n') {
            let line: String = self.unfinished_line.drain(..=end).collect();
            match outcome_of(without_colors(&line).trim()) {
                Some(Outcome::Passed) => self.passed += 1,
                Some(Outcome::Failed { name }) => {
                    self.failed += 1;
                    if self.failed_tests.len() < MAX_NAMES {
                        add_name(&mut self.failed_tests, &name);
                    }
                }
                None => {}
            }
        }
    }

    pub fn passed(&self) -> u32 {
        self.passed
    }

    pub fn failed(&self) -> u32 {
        self.failed
    }

    pub fn failed_tests(&self) -> &[String] {
        &self.failed_tests
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Passed,
    Failed { name: String },
}

fn outcome_of(line: &str) -> Option<Outcome> {
    let is_cargo = line.starts_with("test ") && line.contains(" ... ");
    let begins = |marks: &[&str]| marks.iter().any(|mark| line.starts_with(mark));
    let mentions = |mark: &str| line.contains("::") && line.contains(mark);
    if (is_cargo && line.ends_with(" ok"))
        || begins(&["PASS [", "--- PASS:", "✓ ", "✔ "])
        || mentions(" PASSED")
    {
        return Some(Outcome::Passed);
    }
    let failed = is_cargo && line.contains(" FAILED");
    (failed || starts_or_mentions_failure(line)).then(|| Outcome::Failed {
        name: name_in(line).to_owned(),
    })
}

fn starts_or_mentions_failure(line: &str) -> bool {
    nextest_failure(line).is_some()
        || ["--- FAIL:", "✕ ", "✗ ", "× "]
            .iter()
            .any(|mark| line.starts_with(mark))
        || line.contains("::") && line.contains(" FAILED")
}

fn name_in(line: &str) -> &str {
    let without_mark = line
        .strip_prefix("test ")
        .or_else(|| line.strip_prefix("--- FAIL: "))
        .or_else(|| line.strip_prefix(['✕', '✗', '×']))
        .or_else(|| nextest_failure(line))
        .unwrap_or(line);
    let end = [" ... ", " FAILED"]
        .iter()
        .filter_map(|mark| without_mark.find(mark))
        .min()
        .unwrap_or(without_mark.len());
    without_duration(without_mark[..end].trim())
}

fn nextest_failure(line: &str) -> Option<&str> {
    let after_mark = ["FAIL [", "TIMEOUT ["]
        .iter()
        .find_map(|mark| line.strip_prefix(mark))?;
    after_mark.split_once(']').map(|(_, name)| name)
}

fn without_duration(name: &str) -> &str {
    let in_brackets = name
        .strip_suffix(')')
        .and_then(|name| name.rsplit_once(" ("));
    match in_brackets {
        Some((name, end)) if is_duration(end) => name,
        _ => name,
    }
}

fn is_duration(text: &str) -> bool {
    let number = text.strip_suffix("ms").or_else(|| text.strip_suffix('s'));
    number.is_some_and(|number| number.trim().parse::<f64>().is_ok())
}

fn without_colors(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut letters = text.chars();
    while let Some(letter) = letters.next() {
        if letter == '\u{1b}' {
            for code in letters.by_ref() {
                if code.is_ascii_alphabetic() {
                    break;
                }
            }
        } else if letter != '\r' {
            plain.push(letter);
        }
    }
    plain
}

fn count_before(line: &str, names: &[&str]) -> u32 {
    let words: Vec<&str> = line
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    words
        .windows(2)
        .filter(|pair| names.contains(&pair[1]))
        .find_map(|pair| pair[0].parse().ok())
        .unwrap_or(0)
}

fn add_name(names: &mut Vec<String>, name: &str) {
    let name = name.trim();
    if !name.is_empty() && !names.iter().any(|known| known == name) {
        names.push(name.to_owned());
    }
}

fn cargo(lines: &[&str]) -> Option<TestReport> {
    let mut report = TestReport::default();
    let results: Vec<&&str> = lines
        .iter()
        .filter(|line| line.trim_start().starts_with("test result: "))
        .collect();
    if results.is_empty() {
        return None;
    }
    for line in results {
        report.passed += count_before(line, &["passed"]);
        report.failed += count_before(line, &["failed"]);
        report.skipped += count_before(line, &["ignored"]);
    }
    let mut lists_failures = false;
    for line in lines {
        match line.strip_prefix("    ") {
            Some(name) if lists_failures && !name.contains(' ') => {
                add_name(&mut report.failed_tests, name);
            }
            _ if line.trim().is_empty() => {}
            _ => lists_failures = line.trim() == "failures:",
        }
    }
    Some(report)
}

fn nextest(lines: &[&str]) -> Option<TestReport> {
    let summary = lines
        .iter()
        .rfind(|line| line.trim_start().starts_with("Summary [") && line.contains(" run:"))?;
    let mut report = TestReport {
        passed: count_before(summary, &["passed"]),
        failed: count_before(summary, &["failed"]) + count_before(summary, &["timed"]),
        skipped: count_before(summary, &["skipped"]),
        ..TestReport::default()
    };
    for line in lines {
        if let Some(name) = nextest_failure(line.trim_start()) {
            add_name(&mut report.failed_tests, name);
        }
    }
    Some(report)
}

fn pytest(lines: &[&str]) -> Option<TestReport> {
    let summary = lines.iter().rfind(|line| {
        let line = line.trim_matches(['=', ' ']);
        line.contains(" in ")
            && (line.ends_with('s') || line.contains("s (") && line.ends_with(')'))
            && (line.starts_with("no tests ran")
                || line.split(' ').next().is_some_and(is_number)
                    && ["passed", "failed", "skipped", "error", "deselected"]
                        .iter()
                        .any(|word| line.contains(word)))
    })?;
    let mut report = TestReport {
        passed: count_before(summary, &["passed"]),
        failed: count_before(summary, &["failed"]) + count_before(summary, &["error", "errors"]),
        skipped: count_before(summary, &["skipped"]),
        says_no_tests: summary.contains("no tests ran"),
        ..TestReport::default()
    };
    for line in lines {
        let failure = ["FAILED ", "ERROR "]
            .iter()
            .find_map(|mark| line.strip_prefix(mark));
        if let Some(failure) = failure {
            let name = failure.split(" - ").next().unwrap_or(failure);
            add_name(&mut report.failed_tests, name);
        }
    }
    Some(report)
}

fn unittest(lines: &[&str]) -> Option<TestReport> {
    let summary = lines.iter().rposition(|line| {
        line.strip_prefix("Ran ")
            .is_some_and(|rest| rest.contains(" test") && rest.contains(" in "))
    })?;
    let ran = count_before(lines[summary], &["test", "tests"]);
    let result = lines[summary + 1..]
        .iter()
        .map(|line| line.trim())
        .find(|line| {
            ["OK", "FAILED", "NO TESTS RAN"]
                .iter()
                .any(|mark| line.starts_with(mark))
        })?;
    let count_of = |name: &str| {
        result
            .split(['(', ')', ',', ' '])
            .filter_map(|part| part.split_once('='))
            .find_map(|(key, count)| (key == name).then(|| count.parse::<u32>().ok())?)
            .unwrap_or(0)
    };
    let failed = count_of("failures") + count_of("errors");
    let skipped = count_of("skipped");
    let mut report = TestReport {
        passed: ran.saturating_sub(failed + skipped),
        failed,
        skipped,
        says_no_tests: ran == 0 && failed == 0,
        ..TestReport::default()
    };
    for line in lines {
        let failure = ["FAIL: ", "ERROR: "]
            .iter()
            .find_map(|mark| line.strip_prefix(mark));
        if let Some(failure) = failure {
            add_name(
                &mut report.failed_tests,
                failure.split(' ').next().unwrap_or(failure),
            );
        }
    }
    Some(report)
}

fn is_number(word: &str) -> bool {
    !word.is_empty() && word.chars().all(|c| c.is_ascii_digit())
}

fn javascript(lines: &[&str]) -> Option<TestReport> {
    let found_none = lines.iter().any(|line| {
        let line = line.trim();
        line.starts_with("No tests found") || line.starts_with("No test files found")
    });
    let summary = lines.iter().rfind(|line| {
        let line = line.trim_start();
        (line.starts_with("Tests:") || line.starts_with("Tests  "))
            && ["passed", "failed", "skipped", "todo"]
                .iter()
                .any(|word| line.contains(word))
    });
    let Some(summary) = summary else {
        return found_none.then(|| TestReport {
            says_no_tests: true,
            ..TestReport::default()
        });
    };
    let mut report = TestReport {
        passed: count_before(summary, &["passed"]),
        failed: count_before(summary, &["failed"]),
        skipped: count_before(summary, &["skipped", "todo"]),
        ..TestReport::default()
    };
    for line in lines {
        let line = line.trim_start();
        let jest = line.strip_prefix("● ").filter(|name| name.contains(" › "));
        let vitest = line
            .strip_prefix("FAIL ")
            .filter(|name| name.contains(" > "));
        if let Some(name) = jest.or(vitest) {
            add_name(&mut report.failed_tests, name);
        }
    }
    Some(report)
}

fn go(lines: &[&str]) -> Option<TestReport> {
    let mut report = TestReport::default();
    for line in lines {
        let line = line.trim_start();
        if let Some(test) = line.strip_prefix("--- FAIL: ") {
            report.failed += 1;
            add_name(
                &mut report.failed_tests,
                test.split(' ').next().unwrap_or(test),
            );
        }
        report.passed += u32::from(line.starts_with("--- PASS: "));
        report.skipped += u32::from(line.starts_with("--- SKIP: "));
    }
    let has_results = report != TestReport::default();
    let is_empty_package =
        |line: &&str| line.contains("[no test files]") || line.contains("[no tests to run]");
    let ran_a_package = lines
        .iter()
        .filter(|line| !is_empty_package(line))
        .any(|line| line.starts_with("ok  ") || line.starts_with("FAIL"));
    let only_empty_packages = lines.iter().any(is_empty_package) && !has_results && !ran_a_package;
    report.says_no_tests = only_empty_packages;
    let names_every_pass = lines.iter().any(|line| line.starts_with("=== RUN"));
    ((has_results && names_every_pass) || only_empty_packages).then_some(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(passed: u32, failed: u32, skipped: u32, failed_tests: &[&str]) -> Option<TestReport> {
        Some(TestReport {
            passed,
            failed,
            skipped,
            failed_tests: failed_tests.iter().map(|name| (*name).to_owned()).collect(),
            says_no_tests: false,
        })
    }

    #[test]
    fn unittest_says_how_many_ran_and_which_failed() {
        let passed = read_report("...\n-----\nRan 3 tests in 0.000s\n\nOK (skipped=1)\n").unwrap();
        assert_eq!((passed.passed, passed.failed, passed.skipped), (2, 0, 1));
        let failed = read_report(
            "FAIL: test_total (test_stats.StatsTest)\nRan 2 tests in 0.1s\n\nFAILED (failures=1)\n",
        )
        .unwrap();
        assert_eq!((failed.passed, failed.failed), (1, 1));
        assert_eq!(failed.failed_tests, ["test_total"]);
        let none = read_report("Ran 0 tests in 0.000s\n\nNO TESTS RAN\n").unwrap();
        assert!(none.says_no_tests);
    }

    #[test]
    fn cargo_results_from_several_crates_are_added_up() {
        let output = "running 2 tests\ntest a::one ... ok\ntest a::two ... FAILED\n\nfailures:\n\n\
            ---- a::two stdout ----\n    thread panicked here\n\nfailures:\n    a::two\n\n\
            test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured\n\
            test result: ok. 5 passed; 0 failed; 2 ignored; 0 measured\n";
        assert_eq!(read_report(output), report(6, 1, 2, &["a::two"]));
    }

    #[test]
    fn colored_nextest_results_are_read() {
        let output = "\u{1b}[31m        FAIL\u{1b}[0m [   0.005s] app panes::width\n\
            \u{1b}[32m     Summary\u{1b}[0m [   1.2s] 10 tests run: 9 passed, 1 failed, 2 skipped\n";
        assert_eq!(read_report(output), report(9, 1, 2, &["app panes::width"]));
    }

    #[test]
    fn pytest_results_are_read() {
        let output = "FAILED tests/test_a.py::test_two - assert 1 == 2\n\
            ==== 1 failed, 3 passed, 1 skipped in 0.12s ====\n";
        assert_eq!(
            read_report(output),
            report(3, 1, 1, &["tests/test_a.py::test_two"])
        );
        assert_eq!(read_report("3 passed in 0.10s\n"), report(3, 0, 0, &[]));
        assert_eq!(
            read_report("==== no tests ran in 0.01s ====\n"),
            Some(TestReport {
                says_no_tests: true,
                ..TestReport::default()
            })
        );
    }

    #[test]
    fn jest_and_vitest_results_are_read() {
        let jest = "  ● panes › keeps its width\n\nTests:       1 failed, 5 passed, 6 total\n";
        assert_eq!(
            read_report(jest),
            report(5, 1, 0, &["panes › keeps its width"])
        );
        let vitest = " FAIL  src/a.test.ts > panes > width\n      Tests  1 failed | 5 passed (6)\n";
        assert_eq!(
            read_report(vitest),
            report(5, 1, 0, &["src/a.test.ts > panes > width"])
        );
        assert_eq!(
            read_report("No test files found, exiting\n"),
            Some(TestReport {
                says_no_tests: true,
                ..TestReport::default()
            })
        );
    }

    #[test]
    fn go_names_its_passes_only_when_asked() {
        let detailed = "=== RUN   TestA\n--- PASS: TestA (0.00s)\n--- FAIL: TestB (0.00s)\nFAIL\n";
        assert_eq!(read_report(detailed), report(1, 1, 0, &["TestB"]));
        assert_eq!(read_report("ok  \texample.com/app\t0.1s\n"), None);
        assert_eq!(
            read_report("?   \texample.com/app\t[no test files]\n"),
            Some(TestReport {
                says_no_tests: true,
                ..TestReport::default()
            })
        );
    }

    #[test]
    fn other_output_has_no_report() {
        assert_eq!(read_report("Compiling app v0.1.0\nFinished in 3s\n"), None);
        assert_eq!(read_report(""), None);
    }

    #[test]
    fn progress_counts_whole_lines_as_they_arrive() {
        let mut counter = ProgressCounter::default();
        counter.read("test a ... ok\ntest b ... FAI");
        assert_eq!((counter.passed(), counter.failed()), (1, 0));
        counter.read("LED\ntests/test_a.py::test_x PASSED [ 50%]\n");
        assert_eq!((counter.passed(), counter.failed()), (2, 1));
        assert_eq!(counter.failed_tests(), ["b"]);
    }

    #[test]
    fn progress_names_the_failed_tests_of_each_runner() {
        let mut counter = ProgressCounter::default();
        counter.read(
            "FAIL [   0.005s] app panes::width\n--- FAIL: TestB (0.00s)\n\
             tests/test_a.py::test_two FAILED [ 50%]\n  ✕ keeps its width (dark) (5 ms)\n\
             ✕ keeps its width (light) (5 ms)\n  ✕ case (1)\n  ✕ case (2) (5 ms)\nTIMEOUT [  60.0s] app panes::slow\n",
        );
        assert_eq!(
            counter.failed_tests(),
            [
                "app panes::width",
                "TestB",
                "tests/test_a.py::test_two",
                "keeps its width (dark)",
                "keeps its width (light)",
                "case (1)",
                "case (2)",
                "app panes::slow",
            ]
        );
    }
}
