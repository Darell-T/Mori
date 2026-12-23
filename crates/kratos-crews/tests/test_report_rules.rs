use kratos_crews::contract::TestReportFormat;
use kratos_crews::test_reports::read_report;
use kratos_crews::test_results::{Tally, TestResults};

const PASSED: Tally = Tally {
    passed: 1,
    failed: 0,
    skipped: 0,
};
const FAILED: Tally = Tally {
    passed: 0,
    failed: 1,
    skipped: 0,
};
const SKIPPED: Tally = Tally {
    passed: 0,
    failed: 0,
    skipped: 1,
};

fn read(format: TestReportFormat, report: &str) -> TestResults {
    read_report(format, report).unwrap()
}

fn assert_tests(results: &TestResults, expected: &[(&str, Tally)]) {
    let mut found: Vec<(&str, Tally)> = results
        .names()
        .map(|name| (name, results.tally(name)))
        .collect();
    let mut expected = expected.to_vec();
    found.sort_by_key(|(name, _)| *name);
    expected.sort_by_key(|(name, _)| *name);
    assert_eq!(found, expected);
}

fn files(results: &TestResults) -> Vec<&str> {
    results.files().collect()
}

#[test]
fn cargo_output_parses_names_and_results() {
    let results = read(
        TestReportFormat::CargoOutput,
        include_str!("reports/cargo.txt"),
    );
    assert_tests(
        &results,
        &[
            ("tests::payment", SKIPPED),
            ("tests::total_doubles", PASSED),
            ("tests::refuses_nothing", PASSED),
            ("total_doubles", PASSED),
            ("discount", FAILED),
            ("src\\lib.rs - total", PASSED),
        ],
    );
    assert_eq!(files(&results), ["tests/checkout.rs"]);
}

#[test]
fn a_doc_test_keeps_its_name_when_lines_are_added_above_it() {
    let at_line = |line: u32| {
        read(
            TestReportFormat::CargoOutput,
            &format!("test src/lib.rs - total (line {line}) - compile ... ok"),
        )
    };
    assert_eq!(at_line(3), at_line(40));
    assert_tests(&at_line(3), &[("src/lib.rs - total - compile", PASSED)]);
}

#[test]
fn pytest_junit_parses_names_and_results() {
    let results = read(
        TestReportFormat::JunitXml,
        include_str!("reports/pytest.xml"),
    );
    assert_tests(
        &results,
        &[
            ("tests.test_cart::test_total[1]", PASSED),
            ("tests.test_cart::test_total[2]", PASSED),
            ("tests.test_cart::test_discount", FAILED),
            ("tests.test_cart::test_payment", SKIPPED),
            ("tests.test_cart.TestEmptyCart::test_is_free", PASSED),
        ],
    );
    assert_eq!(files(&results), ["tests/test_cart.py"]);
}

#[test]
fn junit_from_another_runner_parses_the_same_way() {
    let results = read(TestReportFormat::JunitXml, include_str!("reports/node.xml"));
    assert_tests(
        &results,
        &[
            ("test::total", PASSED),
            ("test::discount", FAILED),
            ("test::payment", SKIPPED),
        ],
    );
    assert_eq!(files(&results), ["C:/work/shop/cart.test.js"]);
}

#[test]
fn a_junit_test_marked_as_not_run_counts_as_skipped() {
    let results = read(
        TestReportFormat::JunitXml,
        r#"<testsuite><testcase name="Total" status="notrun" classname="Cart"/></testsuite>"#,
    );
    assert_tests(&results, &[("Cart::Total", SKIPPED)]);
}

#[test]
fn jest_json_parses_names_and_results() {
    let report = include_str!("reports/jest.json");
    let results = read(TestReportFormat::JestJson, report);
    assert_tests(
        &results,
        &[
            ("cart adds the total", PASSED),
            ("cart gives a discount", FAILED),
            ("cart takes a payment", SKIPPED),
            ("prints a receipt", SKIPPED),
        ],
    );
    assert_eq!(files(&results), ["C:/work/shop/src/cart.test.js"]);
    let with_npm_lines = format!("> shop@1.0.0 test\n> jest --json\n\n{report}\nDone.\n");
    assert_eq!(read(TestReportFormat::JestJson, &with_npm_lines), results);
}

#[test]
fn go_test_json_includes_subtests() {
    let results = read(
        TestReportFormat::GoTestJson,
        include_str!("reports/go.json"),
    );
    assert_tests(
        &results,
        &[
            ("example.com/shop/cart::TestTotal", PASSED),
            ("example.com/shop/cart::TestTotal/empty", PASSED),
            ("example.com/shop/cart::TestTotal/one_item", PASSED),
            ("example.com/shop/cart::TestDiscount", FAILED),
            ("example.com/shop/cart::TestPayment", SKIPPED),
        ],
    );
}

#[test]
fn dotnet_trx_parses_names_and_results() {
    let results = read(
        TestReportFormat::DotnetTrx,
        include_str!("reports/dotnet.trx"),
    );
    assert_tests(
        &results,
        &[
            ("Shop.CartTests.Total", PASSED),
            ("Shop.CartTests.Discount", FAILED),
            ("Shop.CartTests.Payment", SKIPPED),
        ],
    );
}

#[test]
fn a_report_in_the_wrong_shape_is_an_error_and_not_an_empty_result() {
    for format in [
        TestReportFormat::JunitXml,
        TestReportFormat::JestJson,
        TestReportFormat::DotnetTrx,
    ] {
        for report in ["", "no tests here", "{}"] {
            assert!(
                read_report(format, report).is_err(),
                "{format:?} {report:?}"
            );
        }
    }
}

#[test]
fn colored_cargo_output_reads_like_plain_output() {
    let colored = "\u{1b}[1m\u{1b}[32m     Running\u{1b}[0m tests/cart.rs (target/debug/deps/cart-1)\n\
                   test adds ... \u{1b}[32mok\u{1b}[0m\n\
                   test pays ... \u{1b}[31mFAILED\u{1b}[0m\n\
                   test ships ... \u{1b}[33mignored\u{1b}[0m\n";
    let results = read(TestReportFormat::CargoOutput, colored);
    assert_tests(
        &results,
        &[("adds", PASSED), ("pays", FAILED), ("ships", SKIPPED)],
    );
    assert_eq!(files(&results), ["tests/cart.rs"]);
}

fn passing_jest_report(file: &str, test: &str) -> String {
    serde_json::json!({
        "testResults": [{
            "name": file,
            "assertionResults": [{ "fullName": test, "status": "passed" }],
        }]
    })
    .to_string()
}

#[test]
fn a_jest_report_that_is_cut_off_is_an_error_even_after_a_whole_one() {
    let whole = passing_jest_report("web/cart.test.js", "adds");
    let next = passing_jest_report("api/pay.test.js", "pays");
    for kept in [next.len() - 1, next.len() / 2, 20] {
        let printed = format!("{whole}\n{}", &next[..kept]);
        assert!(read_report(TestReportFormat::JestJson, &printed).is_err());
    }
}

#[test]
fn a_jest_report_is_found_after_other_braces_on_its_line() {
    let report = passing_jest_report("web/cart.test.js", "adds");
    let results = read(
        TestReportFormat::JestJson,
        &format!("> web {{ test }} {report}\n"),
    );
    assert_tests(&results, &[("adds", PASSED)]);
}

#[test]
fn every_jest_report_a_command_prints_is_read() {
    let printed = format!(
        "> web {{ test }}\n{}\n> api\n{}\n",
        passing_jest_report("web/cart.test.js", "adds"),
        passing_jest_report("api/pay.test.js", "pays")
    );
    let results = read(TestReportFormat::JestJson, &printed);
    assert_tests(&results, &[("adds", PASSED), ("pays", PASSED)]);
    assert_eq!(files(&results), ["api/pay.test.js", "web/cart.test.js"]);
}

#[test]
fn output_without_a_jest_report_is_an_error() {
    for printed in ["", "no tests here\n", "{ \"other\": 1 }\n"] {
        assert!(read_report(TestReportFormat::JestJson, printed).is_err());
    }
}
