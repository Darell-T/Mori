use std::fmt::Write as _;

use kratos_protocol::{Problem, RequiredText, TestProof, WorkProof};

use super::findings::HOW_TO_ANSWER;

const PATCH_CHARS: usize = 120_000;

const REVIEWER_RULES: &str = "[You are the reviewer. You check finished work and change nothing. Do \
not present a plan, do not ask questions and do not start helpers.]";
const CHECK: &str = "Check if this change does what was asked.";
const CHECK_AGAIN: &str = "The problems from your last review were worked on. Check first that they \
are really solved, then that the fixes broke nothing.";
const REPORT: &str = "Report only problems a real user is likely to hit. For each one, say what \
goes wrong and where. Do not change any files.";
const WHAT_IS_NOT_SHOWN: &str = "You see the last test result only, not the other commands the \
agent ran or their results. So never report that a step, a check or a test run was skipped.";

pub(super) enum ReviewRound {
    First,
    Again,
}

pub(super) struct Asked<'a> {
    pub(super) round: ReviewRound,
    pub(super) request: &'a str,
    pub(super) change: &'a str,
    pub(super) review_file: Option<&'a str>,
    pub(super) note: Option<&'a RequiredText>,
}

pub(super) fn instructions_shown_in_settings(has_review_file: bool) -> String {
    text(&Asked {
        round: ReviewRound::First,
        request: "[your first message, and every later one]",
        change: "[the changed files, and the test result]",
        review_file: has_review_file.then_some("[everything in your review file]"),
        note: None,
    })
}

pub(super) fn text(asked: &Asked<'_>) -> String {
    let check = match asked.round {
        ReviewRound::First => CHECK,
        ReviewRound::Again => CHECK_AGAIN,
    };
    let mut parts = vec![
        REVIEWER_RULES.to_owned(),
        check.to_owned(),
        format!("The request:\n{}", asked.request),
        format!("The change:\n{}", asked.change),
    ];
    if let Some(file) = asked.review_file {
        parts.push(format!("What the user cares about:\n{file}"));
    }
    if let Some(note) = asked.note {
        parts.push(format!("Only for this review:\n{}", note.as_str()));
    }
    parts.push(REPORT.to_owned());
    parts.push(WHAT_IS_NOT_SHOWN.to_owned());
    parts.push(HOW_TO_ANSWER.to_owned());
    parts.join("\n\n")
}

pub(super) fn change(files: &[String], patch: Option<&str>, proof: Option<&WorkProof>) -> String {
    let mut text = String::new();
    for file in files {
        let _ = writeln!(text, "{file}");
    }
    let _ = write!(text, "\nLast test result: {}", tests(proof));
    match patch {
        Some(patch) if patch.chars().count() > PATCH_CHARS => {
            let start: String = patch.chars().take(PATCH_CHARS).collect();
            let _ = write!(
                text,
                "\n\n{start}\n[The rest of the change is cut here. Read the files above for it.]"
            );
        }
        Some(patch) => {
            let _ = write!(text, "\n\n{patch}");
        }
        None => text.push_str("\n\nKratos can't show the exact lines, so read the files."),
    }
    text
}

fn tests(proof: Option<&WorkProof>) -> String {
    match proof.map(|proof| &proof.tests) {
        Some(TestProof::Passed { run }) => format!("`{}` passed.", run.command),
        Some(TestProof::ChangedAfterwards { run }) => {
            format!("`{}` passed, but files changed after it.", run.command)
        }
        Some(TestProof::Failed { run }) => format!("`{}` failed.", run.command),
        Some(TestProof::FoundNoTests { run }) => format!("`{}` found no tests.", run.command),
        Some(TestProof::CannotTell { run, .. }) => {
            format!("`{}` ran, but its result is unclear.", run.command)
        }
        Some(TestProof::NotRun { command }) => format!("Kratos did not see `{command}` run."),
        Some(TestProof::NoneInProject) => "This project has no test command.".to_owned(),
        None => "No result.".to_owned(),
    }
}

pub(super) fn fix_request(problems: &[&Problem], helper: Option<&str>) -> String {
    let whose = match helper {
        Some(helper) => format!("the work of your helper {helper}"),
        None => "your work".to_owned(),
    };
    let mut text = format!(
        "[Kratos's reviewer checked {whose}. Fix the problems below. If one is wrong, say why \
         instead of changing the code.]\n"
    );
    for (number, problem) in problems.iter().enumerate() {
        let _ = write!(text, "\n{}. {}", number + 1, problem.what);
        if let Some(place) = &problem.place {
            let line = place.line.map(|line| format!(":{line}"));
            let _ = write!(text, " ({}{})", place.file, line.unwrap_or_default());
        }
    }
    text
}
