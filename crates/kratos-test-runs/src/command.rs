use crate::shell_words::{Ending, Joined, Step, steps, written_out};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandKind {
    RunsTests,
    ShowsResultOnlyInOutput,
    HidesTestResult,
    MayRunTests,
    NotATest,
}

const SHELLS: [&str; 7] = ["bash", "sh", "zsh", "dash", "pwsh", "powershell", "cmd"];
const SHELL_SCRIPT_FLAGS: [&str; 6] = ["-c", "-lc", "-ic", "-command", "/c", "/s/c"];
const WRAPPERS: [&str; 10] = [
    "sudo", "env", "time", "npx", "bunx", "exec", "nice", "nohup", "call", "&",
];
const RUN_WRAPPERS: [&str; 6] = ["uv", "poetry", "pipenv", "pdm", "hatch", "rye"];
const TASK_RUNNERS: [&str; 9] = [
    "npm", "pnpm", "yarn", "bun", "make", "just", "task", "rake", "composer",
];
const TEST_PROGRAMS: [&str; 10] = [
    "pytest", "py.test", "jest", "vitest", "mocha", "ava", "rspec", "phpunit", "ctest", "tox",
];
const TOOLS_WITH_TEST: [&str; 9] = [
    "cargo",
    "go",
    "dotnet",
    "mix",
    "deno",
    "swift",
    "flutter",
    "dart",
    "playwright",
];
const TOOLS_WITH_SEVERAL_TASKS: [&str; 4] = ["mvn", "mvnw", "gradle", "gradlew"];
const ONLY_LISTS: [&str; 11] = [
    "--no-run",
    "--list",
    "-list",
    "--collect-only",
    "--co",
    "--listTests",
    "--list-tests",
    "--help",
    "-h",
    "--version",
    "--dry-run",
];
const FLAGS_WITH_VALUES: [&str; 10] = [
    "-C",
    "--prefix",
    "--filter",
    "-F",
    "-f",
    "--file",
    "--dir",
    "--cwd",
    "--config",
    "--manifest-path",
];
const ONLY_LISTING_TASKS: [&str; 4] = ["list", "bench", "typecheck", "init"];
const SETS_UP: [&str; 3] = ["cd", "export", "set"];
const PASSES_ALL_OUTPUT_ON: [&str; 5] =
    ["out-string", "out-host", "out-default", "tee", "tee-object"];
const POWERSHELL_LOOPS: [&str; 3] = ["%", "foreach-object", "foreach"];
const REPEATS_EACH_LINE: [&str; 3] = ["{$_}", "{$_.tostring()}", "{[string]$_}"];
const ALSO_NEEDED_BY_LATER_STEPS: [&str; 4] = ["source", ".", "set-location", "push-location"];
const SCRIPT_ENDINGS: [&str; 8] = [".sh", ".ps1", ".cmd", ".bat", ".py", ".js", ".ts", ".rb"];
const SCRIPT_PROGRAMS: [&str; 6] = ["python", "python3", "py", "node", "ruby", "tsx"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepKind {
    RunsTests,
    MayRunTests,
    DoesNotTest,
    Unknown,
}

pub fn read_command(command: &str) -> CommandKind {
    let steps = steps_inside_shell(command);
    kind_of_known_steps(&steps, &kinds_of(&steps))
}

pub fn read_chosen_command(command: &str) -> CommandKind {
    let steps = steps_inside_shell(command);
    let kinds = kinds_of(&steps);
    match kind_of_known_steps(&steps, &kinds) {
        CommandKind::NotATest if kinds.contains(&StepKind::Unknown) => {
            if every_result_is_kept(&steps, |at| kinds[at] == StepKind::Unknown) {
                CommandKind::RunsTests
            } else {
                CommandKind::HidesTestResult
            }
        }
        CommandKind::MayRunTests => CommandKind::RunsTests,
        known => known,
    }
}

fn kinds_of(steps: &[Step]) -> Vec<StepKind> {
    steps.iter().map(|step| kind_of(&step.words)).collect()
}

fn kind_of_known_steps(steps: &[Step], kinds: &[StepKind]) -> CommandKind {
    let kind = if kinds.contains(&StepKind::RunsTests) {
        CommandKind::RunsTests
    } else if kinds.contains(&StepKind::MayRunTests) {
        CommandKind::MayRunTests
    } else {
        return CommandKind::NotATest;
    };
    let may_test = |at: usize| [StepKind::RunsTests, StepKind::MayRunTests].contains(&kinds[at]);
    if every_result_is_kept(steps, may_test) {
        kind
    } else {
        let tests: Vec<usize> = (0..steps.len()).filter(|at| may_test(*at)).collect();
        match tests[..] {
            [only_test] if shows_all_output_of(steps, only_test) => {
                CommandKind::ShowsResultOnlyInOutput
            }
            _ => CommandKind::HidesTestResult,
        }
    }
}

pub fn same_command(ran: &str, chosen: &str) -> bool {
    steps_inside_shell(ran) == steps_inside_shell(chosen)
}

pub fn test_part(command: &str) -> String {
    let steps = steps_inside_shell(command);
    let kinds = kinds_of(&steps);
    let first_test = kinds
        .iter()
        .position(|kind| [StepKind::RunsTests, StepKind::MayRunTests].contains(kind));
    let Some(first_test) = first_test else {
        return command.to_owned();
    };
    let (before, tests) = steps.split_at(first_test);
    if before.iter().all(is_needed_by_later_steps) {
        return command.to_owned();
    }
    let kept = before
        .iter()
        .filter(|step| is_needed_by_later_steps(step))
        .chain(tests);
    written_out(kept)
}

fn is_needed_by_later_steps(step: &Step) -> bool {
    step.words.first().is_some_and(|program| {
        let program = program.to_lowercase();
        SETS_UP.contains(&program.as_str())
            || ALSO_NEEDED_BY_LATER_STEPS.contains(&program.as_str())
            || program.starts_with("$env:")
    })
}

fn steps_inside_shell(command: &str) -> Vec<Step> {
    if let Some(words) = shlex::split(command)
        && let Some(script) = script_of(&words)
    {
        return steps_inside_shell(script);
    }
    steps(command)
        .into_iter()
        .flat_map(|step| match script_of(&step.words) {
            Some(script) => steps_in_place_of(&step, script),
            None => vec![step],
        })
        .collect()
}

fn steps_in_place_of(shell: &Step, script: &str) -> Vec<Step> {
    let mut inside = steps_inside_shell(script);
    if let Some(first) = inside.first_mut() {
        first.joined = shell.joined;
    }
    if let Some(last) = inside.last_mut()
        && shell.ending == Ending::LeftInBackground
    {
        last.ending = Ending::LeftInBackground;
    }
    inside
}

fn script_of(words: &[String]) -> Option<&str> {
    let (shell, rest) = words.split_first()?;
    if !SHELLS.contains(&program_name(shell).as_str()) {
        return None;
    }
    let flag = rest
        .iter()
        .position(|word| SHELL_SCRIPT_FLAGS.contains(&word.to_lowercase().as_str()))?;
    match &rest[flag + 1..] {
        [script] => Some(script),
        _ => None,
    }
}

fn every_result_is_kept(steps: &[Step], is_test: impl Fn(usize) -> bool) -> bool {
    (0..steps.len())
        .filter(|at| is_test(*at))
        .all(|at| result_is_kept(steps, at))
}

fn result_is_kept(steps: &[Step], at: usize) -> bool {
    steps[at].joined != Joined::AfterFailure
        && steps[at].ending == Ending::WaitedFor
        && steps[at + 1..]
            .iter()
            .all(|step| step.joined == Joined::AfterSuccess && step.ending == Ending::WaitedFor)
}

fn shows_all_output_of(steps: &[Step], at: usize) -> bool {
    let later = &steps[at + 1..];
    steps[at].joined != Joined::AfterFailure
        && steps[at..]
            .iter()
            .all(|step| step.ending == Ending::WaitedFor)
        && later
            .iter()
            .take_while(|step| step.joined == Joined::ReadsOutputOf)
            .all(passes_all_output_on)
}

fn passes_all_output_on(step: &Step) -> bool {
    let Some((program, rest)) = step.words.split_first() else {
        return false;
    };
    let name = program_name(program);
    PASSES_ALL_OUTPUT_ON.contains(&name.as_str())
        || POWERSHELL_LOOPS.contains(&name.as_str())
            && REPEATS_EACH_LINE.contains(&rest.concat().to_lowercase().as_str())
}

fn program_name(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let name = name.to_lowercase();
    ["exe", "cmd", "bat"]
        .iter()
        .find_map(|ending| name.strip_suffix(&format!(".{ending}")))
        .unwrap_or(&name)
        .to_owned()
}

fn kind_of(words: &[String]) -> StepKind {
    let words = without_wrappers(words);
    let Some((program, rest)) = words.split_first() else {
        return StepKind::DoesNotTest;
    };
    if SETS_UP.contains(&program.as_str())
        || rest.iter().any(|word| ONLY_LISTS.contains(&word.as_str()))
    {
        return StepKind::DoesNotTest;
    }
    let name = program_name(program);
    if TEST_PROGRAMS.contains(&name.as_str()) {
        return test_program_kind(&name, rest);
    }
    if TOOLS_WITH_TEST.contains(&name.as_str()) {
        return tool_with_test(&name, rest);
    }
    if TOOLS_WITH_SEVERAL_TASKS.contains(&name.as_str()) {
        return tool_with_several_tasks(rest);
    }
    if TASK_RUNNERS.contains(&name.as_str()) {
        return task_kind(&name, rest);
    }
    if SCRIPT_PROGRAMS.contains(&name.as_str()) {
        return script_program_kind(rest);
    }
    script_kind(program)
}

fn without_wrappers(words: &[String]) -> &[String] {
    let Some((first, rest)) = words.split_first() else {
        return words;
    };
    let name = program_name(first);
    if is_variable(first) || WRAPPERS.contains(&name.as_str()) {
        return without_wrappers(rest);
    }
    if name == "timeout" {
        return without_wrappers(rest.get(1..).unwrap_or_default());
    }
    if RUN_WRAPPERS.contains(&name.as_str()) && rest.first().is_some_and(|word| word == "run") {
        return without_wrappers(&rest[1..]);
    }
    words
}

fn is_variable(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
    })
}

fn tasks_in<'a>(tool: &str, rest: &'a [String]) -> Vec<&'a str> {
    let mut words = rest.iter();
    let mut tasks = Vec::new();
    while let Some(word) = words.next() {
        if FLAGS_WITH_VALUES.contains(&word.as_str()) || tool == "npm" && word == "-w" {
            words.next();
        } else if !word.starts_with(['-', '+']) {
            tasks.push(word.as_str());
        }
    }
    tasks
}

fn test_program_kind(program: &str, rest: &[String]) -> StepKind {
    match rest.first() {
        Some(task) if program == "vitest" && ONLY_LISTING_TASKS.contains(&task.as_str()) => {
            StepKind::DoesNotTest
        }
        _ => StepKind::RunsTests,
    }
}

fn tool_with_test(tool: &str, rest: &[String]) -> StepKind {
    let only_compiles = tool == "go" && rest.iter().any(|word| word == "-c");
    match tasks_in(tool, rest)[..] {
        ["test", ..] if only_compiles => StepKind::DoesNotTest,
        ["test", ..] => StepKind::RunsTests,
        ["nextest", "run" | "r", ..] => StepKind::RunsTests,
        ["nextest", ..] => StepKind::DoesNotTest,
        _ => StepKind::Unknown,
    }
}

fn tool_with_several_tasks(rest: &[String]) -> StepKind {
    let mut tasks = rest
        .iter()
        .filter(|word| !word.starts_with('-'))
        .map(|word| word.rsplit(':').next().unwrap_or(word));
    if tasks.any(|task| ["test", "verify"].contains(&task)) {
        StepKind::RunsTests
    } else {
        StepKind::Unknown
    }
}

fn task_kind(runner: &str, rest: &[String]) -> StepKind {
    let task = tasks_in(runner, rest)
        .into_iter()
        .find(|task| !["run", "run-script"].contains(task))
        .map(str::to_lowercase);
    match task.as_deref() {
        Some("test" | "tests") => StepKind::RunsTests,
        Some("t") if ["npm", "pnpm"].contains(&runner) => StepKind::RunsTests,
        Some(task) if sounds_like_tests(task) => StepKind::MayRunTests,
        _ => StepKind::Unknown,
    }
}

fn sounds_like_tests(name: &str) -> bool {
    name.split(|c: char| !c.is_alphanumeric()).any(|part| {
        [
            "test", "tests", "check", "checks", "ci", "verify", "e2e", "spec",
        ]
        .contains(&part)
    })
}

fn script_program_kind(rest: &[String]) -> StepKind {
    if let [flag, module, ..] = rest
        && flag == "-m"
    {
        return if ["pytest", "unittest"].contains(&module.as_str()) {
            StepKind::RunsTests
        } else {
            StepKind::Unknown
        };
    }
    if rest.first().is_some_and(|word| word == "--test") {
        return StepKind::RunsTests;
    }
    rest.first()
        .map_or(StepKind::Unknown, |script| script_kind(script))
}

fn script_kind(script: &str) -> StepKind {
    let name = script.rsplit(['/', '\\']).next().unwrap_or(script);
    let is_script = SCRIPT_ENDINGS.iter().any(|ending| name.ends_with(ending));
    if is_script && sounds_like_tests(&name.to_lowercase()) {
        StepKind::MayRunTests
    } else {
        StepKind::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_are(kind: CommandKind, commands: &[&str]) {
        for command in commands {
            assert_eq!(read_command(command), kind, "{command}");
        }
    }

    #[test]
    fn known_test_commands_run_tests() {
        all_are(
            CommandKind::RunsTests,
            &[
                "cargo test",
                "cargo +nightly test --workspace",
                "cargo nextest run",
                "RUST_LOG=debug cargo test -p app 2>&1",
                "cargo test > out.txt 2>&1",
                "npm test",
                "pnpm -r test",
                "npx vitest run",
                "python -m pytest -q",
                "uv run pytest tests/",
                "timeout 60 go test ./...",
                r"C:\tools\cargo.cmd test --locked",
                "./gradlew :app:test",
                "make test",
                "cd app && cargo test",
                "cd app; cargo test",
                "cargo test && cargo build",
                "pnpm -w test",
                "npm -w app test",
                "pytest -k list",
            ],
        );
    }

    #[test]
    fn a_shell_around_the_command_is_looked_through() {
        all_are(
            CommandKind::RunsTests,
            &[
                "bash -lc 'cd app && cargo test'",
                r#"powershell.exe -NoProfile -Command "npm test""#,
                r#""C:\Windows\System32\cmd.exe" /c "cargo test""#,
            ],
        );
        let writes_a_file_first = r#""C:\Windows\powershell.exe" -Command "@'
import unittest
raise ValueError(\"it's empty; stop\")
'@ | Set-Content test_stats.py; python -m unittest""#;
        all_are(
            CommandKind::RunsTests,
            &[
                writes_a_file_first,
                "cat > a.py <<'EOF'\nit's\nEOF\npytest -q",
                r#"bash -c "FLAGS=\"-q\" pytest""#,
            ],
        );
        let quoted_twice = "powershell.exe -Command \"@'\nRun them with \"'`python -m unittest`.\n'\"'@ | Set-Content README.md\npython -m unittest\"";
        all_are(CommandKind::RunsTests, &[quoted_twice]);
        assert_eq!(test_part(quoted_twice), "python -m unittest");
        all_are(
            CommandKind::NotATest,
            &["cat > notes.md <<EOF\nRun this:\ncargo test\nEOF"],
        );
        assert!(same_command("bash -lc 'make  thing'", "make thing"));
        assert!(!same_command("make thing", "make other"));
    }

    #[test]
    fn a_shell_around_one_of_several_steps_is_looked_through() {
        all_are(
            CommandKind::RunsTests,
            &[
                r#"cd app; cmd /c "python -m unittest 2>&1""#,
                "cargo build && bash -c 'cargo test'",
                "bash -c 'cargo test' && echo done",
            ],
        );
    }

    #[test]
    fn the_test_part_leaves_out_the_files_the_same_command_wrote() {
        let writes_files_first = r#""C:\Windows\powershell.exe" -Command "@'
def total(numbers):
    return sum(numbers)
'@ | Set-Content stats.py; @'
import unittest
'@ | Set-Content test_stats.py
python -m unittest""#;
        for (command, part) in [
            (writes_files_first, "python -m unittest"),
            ("cat > a.py <<EOF\nx\nEOF\npytest -q", "pytest -q"),
            (
                "cd app; touch a && $env:CI=1; npm test -- 'two words' && echo ok",
                "cd app && $env:CI=1; npm test -- \"two words\" && echo ok",
            ),
            ("cargo build; cargo test | tail -5", "cargo test | tail -5"),
        ] {
            assert_eq!(test_part(command), part);
            assert_eq!(read_command(part), read_command(command), "{command}");
        }
    }

    #[test]
    fn a_command_that_only_tests_stays_as_the_agent_wrote_it() {
        for command in [
            "bash -lc 'cd app && cargo test'",
            "cargo  test -k 'a b'",
            "source .venv/bin/activate && pytest",
            "make thing",
        ] {
            assert_eq!(test_part(command), command);
        }
    }

    #[test]
    fn a_result_that_is_cut_off_or_mixed_with_another_is_hidden() {
        all_are(
            CommandKind::HidesTestResult,
            &[
                "cargo test | tail -5",
                "cargo test 2>&1 | grep failed",
                "false || cargo test",
                "cargo test &",
                "bash -lc 'cargo test' &",
                "cargo test && echo done &",
                "npm run test:unit; cargo test",
                "cargo test -p a; cargo test -p b",
                "./run-tests.sh | tail -5",
                "bash -c 'cargo test' | tail -5",
            ],
        );
    }

    #[test]
    fn a_later_step_replaces_the_exit_code_but_leaves_the_result_in_the_output() {
        all_are(
            CommandKind::ShowsResultOnlyInOutput,
            &[
                "cargo test; echo done",
                "cargo test || true",
                "make check || true",
                "cargo test | tee a; ls",
                r#"cmd /c "python -m unittest 2>&1"; python app.py"#,
            ],
        );
    }

    #[test]
    fn a_pipe_that_passes_everything_on_leaves_the_result_in_the_output() {
        all_are(
            CommandKind::ShowsResultOnlyInOutput,
            &[
                "Get-Content a.py; python -m unittest 2>&1 | Out-String",
                "cargo test 2>&1 | tee out.txt",
                "python -m unittest 2>&1 | % {$_}; python budget.py expenses.csv",
                r#"cargo test 2>&1 | ForEach-Object { "$_" }"#,
                "cargo test 2>&1 | % { $_.ToString() } | Out-String",
            ],
        );
        all_are(
            CommandKind::HidesTestResult,
            &[
                "cargo test | tee out.txt | tail -5",
                "cargo test | tail -5; ls",
                "cargo test | % { $_.Length }",
            ],
        );
    }

    #[test]
    fn a_chosen_command_is_a_test_but_can_still_hide_its_result() {
        for command in [
            "make thing",
            "cd app && make thing",
            "cd app; make thing",
            "cargo test --no-run && ./verify-project",
        ] {
            assert_eq!(read_chosen_command(command), CommandKind::RunsTests);
        }
        for command in ["cargo test | tail -5", "make thing | tail", "make thing &"] {
            assert_eq!(read_chosen_command(command), CommandKind::HidesTestResult);
        }
    }

    #[test]
    fn listing_and_building_tests_is_never_a_test_even_when_chosen() {
        for command in [
            "cargo test --no-run",
            "pytest --collect-only",
            "cargo nextest list",
            "npx vitest list",
            "go test -c",
        ] {
            assert_eq!(read_command(command), CommandKind::NotATest, "{command}");
            assert_eq!(
                read_chosen_command(command),
                CommandKind::NotATest,
                "{command}"
            );
        }
    }

    #[test]
    fn building_and_reading_are_not_tests() {
        all_are(
            CommandKind::NotATest,
            &[
                "go -C test build",
                "make -C test clean",
                "pnpm --filter test build",
                "make t",
                "cargo build",
                "cargo run -- test",
                "cargo fmt --check",
                "npm run build",
                "npm install test",
                "cat tests/parser.rs",
                "grep -rn 'cargo test' .",
                "git commit -m 'cargo test; now passes'",
                "",
            ],
        );
    }

    #[test]
    fn a_command_that_only_sounds_like_tests_is_unsure() {
        all_are(
            CommandKind::MayRunTests,
            &[
                "make check",
                "./run-tests.sh",
                "python scripts/run_tests.py",
                "npm run ci",
                "npm run test:unit",
            ],
        );
    }
}
