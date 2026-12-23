use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::contract::Contract;
use crate::paths::repo_path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TestOutcome {
    Passed,
    Failed,
    Skipped,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tally {
    pub passed: u32,
    pub failed: u32,
    pub skipped: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResults {
    tests: BTreeMap<String, Tally>,
    files: BTreeSet<String>,
}

impl TestResults {
    pub fn record(&mut self, test: String, outcome: TestOutcome) {
        let tally = self.tests.entry(test).or_default();
        match outcome {
            TestOutcome::Passed => tally.passed += 1,
            TestOutcome::Failed => tally.failed += 1,
            TestOutcome::Skipped => tally.skipped += 1,
        }
    }

    pub fn record_file(&mut self, file: &str) {
        self.files.insert(repo_path(file));
    }

    pub fn add(&mut self, other: TestResults) {
        for (test, more) in other.tests {
            let tally = self.tests.entry(test).or_default();
            tally.passed += more.passed;
            tally.failed += more.failed;
            tally.skipped += more.skipped;
        }
        self.files.extend(other.files);
    }

    pub fn tally(&self, test: &str) -> Tally {
        self.tests.get(test).copied().unwrap_or_default()
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.tests.keys().map(String::as_str)
    }

    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.files.iter().map(String::as_str)
    }

    pub fn has_passing_test(&self) -> bool {
        self.tests.values().any(|tally| tally.passed > 0)
    }

    fn holds_tests(&self, path: &str) -> bool {
        let path = path.to_lowercase();
        self.files().map(str::to_lowercase).any(|reported| {
            reported == path || ends_with_path(&reported, &path) || ends_with_path(&path, &reported)
        })
    }
}

fn ends_with_path(longer: &str, shorter: &str) -> bool {
    longer
        .strip_suffix(shorter)
        .is_some_and(|folder| folder.ends_with('/'))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum LockBreak {
    #[error("`{test}` did not run")]
    Missing { test: String },
    #[error("`{test}` is skipped now")]
    Skipped { test: String },
    #[error("`{test}` fails now")]
    Failed { test: String },
    #[error("Kratos could not read this run's test results: {why}")]
    ReportUnreadable { why: String },
}

pub fn lock_breaks(
    base: &TestResults,
    now: &TestResults,
    allowed_to_change: &BTreeSet<String>,
) -> Vec<LockBreak> {
    base.tests
        .iter()
        .filter(|(test, _)| {
            !allowed_to_change
                .iter()
                .any(|entry| names_test(entry, test))
        })
        .filter_map(|(test, before)| lock_break(test, *before, now.tally(test)))
        .collect()
}

fn lock_break(test: &str, before: Tally, now: Tally) -> Option<LockBreak> {
    let test = test.to_owned();
    if now.passed >= before.passed {
        None
    } else if now.failed > before.failed {
        Some(LockBreak::Failed { test })
    } else if now.skipped > before.skipped {
        Some(LockBreak::Skipped { test })
    } else {
        Some(LockBreak::Missing { test })
    }
}

fn names_test(entry: &str, test: &str) -> bool {
    !entry.is_empty()
        && test.match_indices(entry).any(|(start, _)| {
            let before = test[..start].chars().next_back();
            let after = test[start + entry.len()..].chars().next();
            before.is_none_or(|ch| matches!(ch, ':' | '.' | '/' | ' '))
                && after.is_none_or(|ch| matches!(ch, '[' | '(' | '/'))
        })
}

pub fn locked_files<'a>(
    changed_files: &'a [String],
    base: &TestResults,
    contract: &Contract,
) -> Vec<&'a str> {
    changed_files
        .iter()
        .map(String::as_str)
        .filter(|path| {
            base.holds_tests(path)
                || contract
                    .test_files
                    .iter()
                    .any(|pattern| pattern.covers(path))
        })
        .filter(|path| {
            !contract
                .tests_allowed_to_change
                .iter()
                .any(|entry| repo_path(entry).to_lowercase() == path.to_lowercase())
        })
        .collect()
}
