use std::collections::HashMap;

use roxmltree::{Document, Node};
use serde::Deserialize;

use crate::contract::TestReportFormat;
use crate::test_results::{TestOutcome, TestResults};

#[derive(Debug, thiserror::Error)]
pub enum ReportError {
    #[error("the report is not valid XML: {0}")]
    NotXml(#[from] roxmltree::Error),
    #[error("the report is not the JSON that was expected: {0}")]
    NotJson(#[from] serde_json::Error),
}

pub fn read_report(format: TestReportFormat, report: &str) -> Result<TestResults, ReportError> {
    let report = report.trim_start_matches('\u{feff}');
    match format {
        TestReportFormat::PassOrFail => Ok(TestResults::default()),
        TestReportFormat::CargoOutput => Ok(cargo_output(report)),
        TestReportFormat::JunitXml => junit_xml(report),
        TestReportFormat::JestJson => jest_json(report),
        TestReportFormat::GoTestJson => Ok(go_test_json(report)),
        TestReportFormat::DotnetTrx => dotnet_trx(report),
    }
}

fn cargo_output(report: &str) -> TestResults {
    let mut results = TestResults::default();
    for line in without_colors(report).lines().map(str::trim) {
        if let Some((test, outcome)) = cargo_test(line) {
            results.record(test, outcome);
        } else if let Some(file) = cargo_test_file(line) {
            results.record_file(file);
        }
    }
    results
}

fn without_colors(text: &str) -> String {
    let mut pieces = text.split("\u{1b}[");
    let mut plain = pieces.next().unwrap_or_default().to_owned();
    for piece in pieces {
        let color = |ch: char| ch.is_ascii_digit() || ch == ';';
        let mut rest = piece.trim_start_matches(color).chars();
        rest.next();
        plain.push_str(rest.as_str());
    }
    plain
}

fn cargo_test(line: &str) -> Option<(String, TestOutcome)> {
    let (name, result) = line.strip_prefix("test ")?.split_once(" ... ")?;
    let outcome = match result.split([' ', ',']).next()? {
        "ok" => TestOutcome::Passed,
        "FAILED" => TestOutcome::Failed,
        "ignored" => TestOutcome::Skipped,
        _ => return None,
    };
    let name = name.strip_suffix(" - should panic").unwrap_or(name);
    Some((without_line_number(name), outcome))
}

fn without_line_number(name: &str) -> String {
    let Some((before, rest)) = name.split_once(" (line ") else {
        return name.to_owned();
    };
    let after = rest.split_once(')').map_or("", |(_, after)| after);
    format!("{before}{after}")
}

fn cargo_test_file(line: &str) -> Option<&str> {
    let (file, _) = line.strip_prefix("Running ")?.split_once(" (")?;
    (file.ends_with(".rs") && !file.starts_with("unittests ")).then_some(file)
}

fn junit_xml(report: &str) -> Result<TestResults, ReportError> {
    let document = Document::parse(report)?;
    let mut results = TestResults::default();
    for case in elements(&document, "testcase") {
        let name = case.attribute("name").unwrap_or_default();
        let test = match case.attribute("classname") {
            Some(class) if !class.is_empty() => format!("{class}::{name}"),
            Some(_) | None => name.to_owned(),
        };
        results.record(test, junit_outcome(case));
        if let Some(file) = case.ancestors().find_map(|node| node.attribute("file")) {
            results.record_file(file);
        }
    }
    Ok(results)
}

fn junit_outcome(case: Node<'_, '_>) -> TestOutcome {
    let has_child = |names: &[&str]| {
        case.children()
            .any(|child| names.contains(&child.tag_name().name()))
    };
    let not_run = ["status", "result"]
        .into_iter()
        .filter_map(|name| case.attribute(name))
        .any(|value| {
            ["notrun", "skipped", "disabled", "suppressed"]
                .iter()
                .any(|word| value.eq_ignore_ascii_case(word))
        });
    if has_child(&["failure", "error"]) {
        TestOutcome::Failed
    } else if not_run || has_child(&["skipped"]) {
        TestOutcome::Skipped
    } else {
        TestOutcome::Passed
    }
}

fn elements<'a, 'input>(
    document: &'a Document<'input>,
    name: &'static str,
) -> impl Iterator<Item = Node<'a, 'input>> {
    document
        .descendants()
        .filter(move |node| node.is_element() && node.tag_name().name() == name)
}

#[derive(Deserialize)]
struct JestReport {
    #[serde(rename = "testResults")]
    files: Vec<JestFile>,
}

#[derive(Deserialize)]
struct JestFile {
    #[serde(rename = "name")]
    path: String,
    #[serde(rename = "assertionResults")]
    tests: Vec<JestTest>,
}

#[derive(Deserialize)]
struct JestTest {
    #[serde(rename = "fullName")]
    full_name: String,
    status: String,
}

fn jest_json(report: &str) -> Result<TestResults, ReportError> {
    let mut results = TestResults::default();
    for file in jest_reports(report)?
        .into_iter()
        .flat_map(|jest| jest.files)
    {
        results.record_file(&file.path);
        for test in file.tests {
            let outcome = match test.status.as_str() {
                "passed" => TestOutcome::Passed,
                "failed" => TestOutcome::Failed,
                _ => TestOutcome::Skipped,
            };
            results.record(test.full_name.trim().to_owned(), outcome);
        }
    }
    Ok(results)
}

fn jest_reports(printed: &str) -> Result<Vec<JestReport>, ReportError> {
    let mut reports = Vec::new();
    let mut unreadable: Option<serde_json::Error> = None;
    let mut rest = printed;
    while let Some(start) = rest.find('{') {
        rest = &rest[start..];
        let mut stream = serde_json::Deserializer::from_str(rest).into_iter();
        match stream.next() {
            Some(Ok(report)) => {
                reports.push(report);
                unreadable = None;
                rest = &rest[stream.byte_offset()..];
            }
            Some(Err(error)) => {
                if !unreadable.as_ref().is_some_and(serde_json::Error::is_eof) {
                    unreadable = Some(error);
                }
                rest = &rest[1..];
            }
            None => break,
        }
    }
    match (reports.is_empty(), unreadable) {
        (false, Some(cut_off)) if cut_off.is_eof() => Err(cut_off.into()),
        (false, _) => Ok(reports),
        (true, Some(error)) => Err(error.into()),
        (true, None) => Ok(vec![serde_json::from_str(printed)?]),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct GoEvent {
    action: String,
    package: String,
    test: String,
}

fn go_test_json(report: &str) -> TestResults {
    let mut results = TestResults::default();
    let events = report
        .lines()
        .filter_map(|line| serde_json::from_str::<GoEvent>(line).ok());
    for event in events {
        let outcome = match event.action.as_str() {
            "pass" => TestOutcome::Passed,
            "fail" => TestOutcome::Failed,
            "skip" => TestOutcome::Skipped,
            _ => continue,
        };
        results.record(format!("{}::{}", event.package, event.test), outcome);
    }
    results
}

fn dotnet_trx(report: &str) -> Result<TestResults, ReportError> {
    let document = Document::parse(report)?;
    let classes: HashMap<&str, &str> = elements(&document, "UnitTest")
        .filter_map(|test| {
            let class = test
                .children()
                .find_map(|child| child.attribute("className"))?;
            Some((test.attribute("id")?, class))
        })
        .collect();
    let mut results = TestResults::default();
    for result in elements(&document, "UnitTestResult") {
        let name = result.attribute("testName").unwrap_or_default();
        let class = result
            .attribute("testId")
            .and_then(|id| classes.get(id))
            .filter(|class| !name.starts_with(**class));
        let test = class.map_or_else(|| name.to_owned(), |class| format!("{class}.{name}"));
        let outcome = match result.attribute("outcome") {
            Some("Passed" | "PassedButRunAborted" | "Warning") => TestOutcome::Passed,
            Some("NotExecuted" | "Inconclusive" | "NotRunnable" | "Pending") => {
                TestOutcome::Skipped
            }
            Some(_) | None => TestOutcome::Failed,
        };
        results.record(test, outcome);
    }
    Ok(results)
}
