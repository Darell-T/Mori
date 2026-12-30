use kratos_test_runs::{
    CommandKind, ProgressCounter, read_chosen_command, read_command, read_report, same_command,
    test_part,
};
use proptest::prelude::*;

fn test_command_strategy() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("cargo test".to_owned()),
        Just("cargo nextest run".to_owned()),
        Just("pytest".to_owned()),
        Just("npx vitest run".to_owned()),
        Just("go test ./...".to_owned()),
    ]
}

fn pipe_sink_strategy() -> impl Strategy<Value = &'static str> {
    prop_oneof![Just("tail -n 20"), Just("head -n 5"), Just("grep ok")]
}

fn chunk_text(text: &str, sizes: &[usize]) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    let mut idx = 0;
    while !rest.is_empty() {
        let take = sizes.get(idx).copied().unwrap_or(7).max(1);
        idx = idx.saturating_add(1);
        let split = rest
            .char_indices()
            .nth(take)
            .map_or(rest.len(), |(at, _)| at);
        out.push(rest[..split].to_owned());
        rest = &rest[split..];
    }
    out
}

fn cargo_output(passed: &[String], failed: &[String], ansi: bool) -> String {
    let mut out = String::from("running tests\n");
    for name in passed {
        if ansi {
            out.push_str(&format!("test {name} ... \x1b[32mok\x1b[0m\n"));
        } else {
            out.push_str(&format!("test {name} ... ok\n"));
        }
    }
    for name in failed {
        if ansi {
            out.push_str(&format!("test {name} ... \x1b[31mFAILED\x1b[0m\n"));
        } else {
            out.push_str(&format!("test {name} ... FAILED\n"));
        }
    }
    let verdict = if failed.is_empty() { "ok" } else { "FAILED" };
    out.push_str(&format!(
        "test result: {verdict}. {} passed; {} failed; 0 ignored; 0 measured; 0 filtered out;\n",
        passed.len(),
        failed.len()
    ));
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn command_and_report_parsers_never_panic_on_arbitrary_text(input in "\\PC{0,200}") {
        let _ = read_command(&input);
        let _ = read_chosen_command(&input);
        let _ = test_part(&input);
        let _ = same_command(&input, &input);
        let _ = read_report(&input);
        let mut counter = ProgressCounter::default();
        counter.read(&input);
    }

    #[test]
    fn same_command_is_reflexive_and_symmetric(a in "\\PC{0,80}", b in "\\PC{0,80}") {
        prop_assert!(same_command(&a, &a));
        prop_assert_eq!(same_command(&a, &b), same_command(&b, &a));
    }

    #[test]
    fn piped_test_commands_never_classify_as_direct_runs_tests(
        cmd in test_command_strategy(),
        sink in pipe_sink_strategy(),
    ) {
        let piped = format!("{cmd} | {sink}");
        prop_assert_ne!(read_command(&piped), CommandKind::RunsTests);
        prop_assert_ne!(read_chosen_command(&piped), CommandKind::RunsTests);
    }

    #[test]
    fn cargo_test_with_no_run_is_never_a_test_run(extra in "[a-z0-9_-]{0,16}") {
        let cmd = if extra.is_empty() {
            "cargo test --no-run".to_owned()
        } else {
            format!("cargo test --no-run -p {extra}")
        };
        prop_assert_eq!(read_command(&cmd), CommandKind::NotATest);
    }

    #[test]
    fn heredoc_and_powershell_here_strings_never_trick_classifier(
        body in "[a-zA-Z0-9 _\\n]{0,60}",
    ) {
        let bash = format!("cat <<'EOF'\ncargo test\n{body}\nEOF");
        prop_assert_eq!(read_command(&bash), CommandKind::NotATest);
        let ps = format!("@'\ncargo test\n{body}\n'@ | Out-Null");
        prop_assert_eq!(read_command(&ps), CommandKind::NotATest);
    }

    #[test]
    fn progress_counter_matches_batch_report_across_arbitrary_chunks(
        passed in prop::collection::vec("[a-z][a-z0-9_]{1,12}", 0..8),
        failed in prop::collection::vec("[a-z][a-z0-9_]{1,12}", 0..6),
        chunk_sizes in prop::collection::vec(1usize..17, 1..24),
        ansi in any::<bool>(),
    ) {
        let output = cargo_output(&passed, &failed, ansi);
        let mut counter = ProgressCounter::default();
        for piece in chunk_text(&output, &chunk_sizes) {
            counter.read(&piece);
        }
        let report = read_report(&output).expect("valid cargo report");
        prop_assert_eq!(counter.passed(), report.passed);
        prop_assert_eq!(counter.failed(), report.failed);
        for name in &failed {
            prop_assert!(counter.failed_tests().iter().any(|seen| seen == name));
        }
    }
}
