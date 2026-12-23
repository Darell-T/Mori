use std::collections::BTreeSet;

use kratos_crews::contract::Contract;
use kratos_crews::test_results::{LockBreak, TestOutcome, TestResults, lock_breaks, locked_files};
use serde_json::{Value, json};

fn results(tests: &[(&str, TestOutcome)]) -> TestResults {
    let mut results = TestResults::default();
    for (name, outcome) in tests {
        results.record((*name).to_owned(), *outcome);
    }
    results
}

fn passing(tests: &[&str]) -> TestResults {
    let mut results = TestResults::default();
    for name in tests {
        results.record((*name).to_owned(), TestOutcome::Passed);
    }
    results
}

fn allowed(entries: &[&str]) -> BTreeSet<String> {
    entries.iter().map(|entry| (*entry).to_owned()).collect()
}

fn contract(fields: Value) -> Contract {
    let mut contract = json!({ "test_command": "run tests" });
    contract
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    serde_json::from_value(contract).unwrap()
}

#[test]
fn a_base_passing_test_missing_after_the_round_breaks_the_lock() {
    assert_eq!(
        lock_breaks(
            &passing(&["saves", "loads"]),
            &passing(&["saves", "a new test"]),
            &BTreeSet::new()
        ),
        [LockBreak::Missing {
            test: "loads".to_owned()
        }]
    );
}

#[test]
fn a_test_that_becomes_skipped_breaks_the_lock() {
    assert_eq!(
        lock_breaks(
            &passing(&["saves"]),
            &results(&[("saves", TestOutcome::Skipped)]),
            &BTreeSet::new()
        ),
        [LockBreak::Skipped {
            test: "saves".to_owned()
        }]
    );
}

#[test]
fn a_test_that_did_not_pass_before_is_not_locked() {
    let base = results(&[
        ("already broken", TestOutcome::Failed),
        ("already skipped", TestOutcome::Skipped),
    ]);
    assert_eq!(
        lock_breaks(&base, &TestResults::default(), &BTreeSet::new()),
        []
    );
}

#[test]
fn losing_one_of_two_tests_with_the_same_name_breaks_the_lock() {
    assert_eq!(
        lock_breaks(
            &passing(&["tests::works", "tests::works"]),
            &passing(&["tests::works"]),
            &BTreeSet::new()
        ),
        [LockBreak::Missing {
            test: "tests::works".to_owned()
        }]
    );
}

#[test]
fn an_allowed_test_may_change_under_its_full_or_short_name() {
    let base = passing(&[
        "store::saves",
        "tests.test_cart::test_total[1]",
        "shop/cart::TestTotal/empty",
    ]);
    let gone = TestResults::default();
    assert_eq!(
        lock_breaks(
            &base,
            &gone,
            &allowed(&["store::saves", "test_total", "TestTotal"])
        ),
        []
    );
}

#[test]
fn allowing_one_test_does_not_unlock_another_with_a_similar_name() {
    let base = passing(&["store::saves_twice", "store::never_saves", "saves::loads"]);
    let broken = lock_breaks(&base, &TestResults::default(), &allowed(&["saves", ""]));
    assert_eq!(broken.len(), 3, "{broken:?}");
}

#[test]
fn files_the_runner_names_or_the_contract_lists_are_locked() {
    let mut base = TestResults::default();
    base.record_file("tests\\checkout.rs");
    base.record_file("C:\\work\\shop\\web\\cart.test.js");
    let files = [
        "crates/shop/tests/checkout.rs",
        "crates/shop/src/old_tests/checkout.rs",
        "web/cart.test.js",
        "web/cart.js",
        "spec/total_spec.rb",
        "lib/total.rb",
    ]
    .map(str::to_owned);
    assert_eq!(
        locked_files(
            &files,
            &base,
            &contract(json!({ "test_files": ["spec/**"] }))
        ),
        [
            "crates/shop/tests/checkout.rs",
            "web/cart.test.js",
            "spec/total_spec.rb"
        ]
    );
}

#[test]
fn a_test_file_the_contract_lists_as_changing_is_not_locked() {
    let files = ["spec/total_spec.rb", "spec/cart_spec.rb"].map(str::to_owned);
    let contract = contract(json!({
        "test_files": ["spec/**"],
        "tests_allowed_to_change": ["spec\\total_spec.rb"],
    }));
    assert_eq!(
        locked_files(&files, &TestResults::default(), &contract),
        ["spec/cart_spec.rb"]
    );
}

#[test]
fn a_different_letter_case_does_not_unlock_a_file() {
    let mut base = TestResults::default();
    base.record_file("C:\\work\\shop\\tests\\cart.test.js");
    let contract = contract(json!({
        "test_files": ["spec/**"],
        "tests_allowed_to_change": ["spec/old.rb"],
    }));
    let changed = ["Tests/Cart.test.js", "Spec/total.rb", "Spec/Old.rb"].map(str::to_owned);
    assert_eq!(
        locked_files(&changed, &base, &contract),
        ["Tests/Cart.test.js", "Spec/total.rb"]
    );
}
