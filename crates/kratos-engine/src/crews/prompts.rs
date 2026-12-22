use std::fs;
use std::path::Path;

use kratos_protocol::crews::{CrewRole, FindingId, RosterSlotId, Round};
use kratos_protocol::{Effort, Provider};
use serde::{Deserialize, Serialize};

pub(super) const END_YOUR_TURN: &str = "The next crew member starts only when your turn ends. After handing work over, end your turn at once: do not wait, sleep or check on it. Kratos starts your next turn when you are needed.";

const RULE_FILE_NAMES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleFile {
    pub name: &'static str,
    pub content: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoRules {
    pub files: Vec<RuleFile>,
}

impl RepoRules {
    pub fn load(workspace_root: &Path) -> RepoRules {
        let mut files = Vec::new();
        for name in RULE_FILE_NAMES {
            if let Ok(content) = fs::read_to_string(workspace_root.join(name)) {
                files.push(RuleFile { name, content });
            }
        }
        RepoRules { files }
    }

    pub fn format_section(&self) -> String {
        if self.files.is_empty() {
            return String::new();
        }
        let mut out = String::from("## Repository Rules\n");
        for file in &self.files {
            out.push_str(&format!(
                "\n### {}\n{}\n",
                file.name,
                file.content.trim_end()
            ));
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RosterMemberSummary {
    pub slot_id: RosterSlotId,
    pub role: CrewRole,
    pub provider: Provider,
    pub model: String,
    pub effort: Effort,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CheckOutcome {
    Passed,
    Failed { exit_code: Option<i32> },
    TimedOut,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckReceipt {
    pub command: String,
    pub outcome: CheckOutcome,
    pub output: String,
}

pub fn opening_instructions(
    role: CrewRole,
    prompt: &str,
    rules: &RepoRules,
    spec_path: &Path,
    roster: &[RosterMemberSummary],
) -> String {
    let mut out = String::new();
    out.push_str(prompt);
    out.push_str("\n\n");
    let rules_section = rules.format_section();
    if !rules_section.is_empty() {
        out.push_str(&rules_section);
        out.push('\n');
    }
    out.push_str("## Role Instructions\n");
    match role {
        CrewRole::Orchestrator => out.push_str(&orchestrator_section(spec_path, roster)),
        CrewRole::Builder => out.push_str(builder_section()),
        CrewRole::Reviewer => out.push_str(reviewer_section()),
    }
    out
}

fn format_roster(roster: &[RosterMemberSummary]) -> String {
    let mut out = String::new();
    for member in roster {
        out.push_str(&format!(
            "- {} ({}): provider={}, model={}, effort={}\n",
            member.role.as_str(),
            member.slot_id.as_str(),
            member.provider.as_str(),
            member.model,
            member.effort.as_str(),
        ));
    }
    out
}

fn orchestrator_section(spec_path: &Path, roster: &[RosterMemberSummary]) -> String {
    let mut out = String::from(
        "You are the Orchestrator.\n\
         Crew roster:\n",
    );
    out.push_str(&format_roster(roster));
    out.push_str(&format!(
        "\nWrite the spec to `{}`.\n\
         Call `set_contract` with the Test command, then `dispatch_builder` with clear instructions.\n\
         After each review, call `send_back` with feedback or `declare_done` once checks pass and no blocker is open.\n\
         The folder you start in is your own copy, for reading. The Builder works in another folder that Kratos gives it, so never name a folder for it to work in.\n\
         Kratos gives the Builder and the Reviewer the full spec and the user's request, so keep your instructions to what those leave out.\n\
         Kratos commits the Builder's work after each round. Never ask for commits.\n\
         The Builder has to make the Test command pass, so never forbid a change that command needs.\n\
         {END_YOUR_TURN}\n",
        spec_path.display()
    ));
    out
}

fn builder_section() -> &'static str {
    "You are the Builder.\n\
     Make the requested changes inside your worktree using the spec given in each round prompt.\n\
     Run the relevant checks if helpful, then call `ready` with a short summary.\n"
}

fn reviewer_section() -> &'static str {
    "You are the Reviewer.\n\
     Perform a cold, read-only review against the user's exact request and the spec.\n\
     Never edit files on disk.\n\
     Report findings and resolved finding IDs strictly through `submit_review`.\n"
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuilderPlace<'a> {
    pub folder: &'a Path,
    pub base_commit: &'a str,
}

pub fn builder_round_prompt(
    round: Round,
    place: BuilderPlace<'_>,
    spec: &str,
    instructions: &str,
) -> String {
    format!(
        "## Builder Round {}\n\n### Your folder\n\
         Work only in `{}`, even if the instructions name another folder.\n\
         After `ready`, Kratos commits every file git does not ignore, so earlier rounds are already committed and generated files count as your work. \
         The Reviewer sees `git diff {}`. To take a file out of it, restore the file from that commit, or delete it if it is new.\n\n\
         ### Spec\n{}\n\n### Instructions\n{}\n\nWhen finished, call `ready` with a short summary. Your work counts as finished only after that call.\n",
        round.get(),
        place.folder.display(),
        place.base_commit,
        spec.trim_end(),
        instructions.trim_end(),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffContext<'a> {
    pub base_commit: &'a str,
    pub label: &'a str,
    pub text: &'a str,
}

pub fn reviewer_round_prompt(
    round: Round,
    prompt: &str,
    spec: &str,
    receipt: &CheckReceipt,
    diff: DiffContext<'_>,
    open_finding_ids: &[FindingId],
) -> String {
    let open_line = if open_finding_ids.is_empty() {
        "none".to_owned()
    } else {
        open_finding_ids
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let note = if round.get() > 1 {
        format!(
            "\nBase commit: `{}` (for the full `base..r{}` diff, run `git diff {}..HEAD`).\n",
            diff.base_commit,
            round.get(),
            diff.base_commit
        )
    } else {
        String::new()
    };
    format!(
        "## Review Round {}\n\n### User Request (Verbatim)\n{}\n\n### Spec\n{}\n\n### Auto-check Receipt\n{}\n\n### Open Finding IDs\n{}\n\n### Diff ({})\n```diff\n{}\n```\n{}\nCall `submit_review` with typed findings and any resolved finding IDs.\n",
        round.get(),
        prompt,
        spec.trim_end(),
        format_check_receipt(receipt),
        open_line,
        diff.label,
        diff.text.trim_end(),
        note,
    )
}

pub fn orchestrator_after_review_prompt(
    round: Round,
    receipt: &CheckReceipt,
    review_summary: &str,
    open_finding_ids: &[FindingId],
    open_blockers: usize,
    roster: &[RosterMemberSummary],
) -> String {
    let open_line = if open_finding_ids.is_empty() {
        "none".to_owned()
    } else {
        open_finding_ids
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "## Review Completed (Round {})\n\n### Crew Roster\n{}\n### Auto-check Receipt\n{}\n\n### Review Summary\n{}\n\nOpen findings: {}\nOpen blockers: {}\n\nCall `declare_done` if Auto-check passed and open blockers is 0; otherwise call `send_back` with feedback.\n",
        round.get(),
        format_roster(roster),
        format_check_receipt(receipt),
        review_summary.trim_end(),
        open_line,
        open_blockers,
    )
}

pub fn failed_check_instructions(receipt: &CheckReceipt) -> String {
    format!(
        "Kratos ran the Test command on your work and it failed. Change the code so it passes.\n\
         If the spec or the Orchestrator's instructions forbid a change the Test command needs, make that change anyway and say so in `ready`. \
         The user's own request and the repository rules still hold.\n\n{}",
        format_check_receipt(receipt)
    )
}

pub fn format_check_receipt(receipt: &CheckReceipt) -> String {
    let status = match receipt.outcome {
        CheckOutcome::Passed => "passed".to_owned(),
        CheckOutcome::Failed { exit_code: Some(c) } => format!("failed (exit code {c})"),
        CheckOutcome::Failed { exit_code: None } => "failed (terminated)".to_owned(),
        CheckOutcome::TimedOut => "timed out".to_owned(),
    };
    let tail = kratos_crews::evidence::tail_chars(
        receipt.output.trim(),
        kratos_crews::evidence::OUTPUT_TAIL_CHARS,
    );
    if tail.is_empty() {
        format!("command: {}\nstatus: {status}", receipt.command)
    } else {
        format!(
            "command: {}\nstatus: {status}\noutput:\n{tail}",
            receipt.command
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_instructions_pin_prompt_include_rules_and_orchestrator_roster() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("AGENTS.md"), "Follow AGENTS").unwrap();
        fs::write(dir.path().join("CLAUDE.md"), "Follow CLAUDE").unwrap();
        let rules = RepoRules::load(dir.path());
        let roster = vec![
            RosterMemberSummary {
                slot_id: RosterSlotId::new("orchestrator".to_owned()),
                role: CrewRole::Orchestrator,
                provider: Provider::Claude,
                model: "claude-opus-4-6".to_owned(),
                effort: Effort::Low,
            },
            RosterMemberSummary {
                slot_id: RosterSlotId::new("builder".to_owned()),
                role: CrewRole::Builder,
                provider: Provider::Claude,
                model: "claude-sonnet-4-6".to_owned(),
                effort: Effort::Medium,
            },
            RosterMemberSummary {
                slot_id: RosterSlotId::new("reviewer".to_owned()),
                role: CrewRole::Reviewer,
                provider: Provider::Codex,
                model: "gpt-5.4-mini".to_owned(),
                effort: Effort::Low,
            },
        ];
        let prompt = "Exact user request.";
        let spec_path = dir.path().join("spec.md");
        let text =
            opening_instructions(CrewRole::Orchestrator, prompt, &rules, &spec_path, &roster);
        assert!(text.starts_with(prompt));
        assert!(text.contains("AGENTS.md"));
        assert!(text.contains("Follow AGENTS"));
        assert!(text.contains("CLAUDE.md"));
        assert!(text.contains("Follow CLAUDE"));
        assert!(text.contains("claude-sonnet-4-6"));
        assert!(text.contains("gpt-5.4-mini"));
        assert!(text.contains("medium"));
        assert!(text.contains(END_YOUR_TURN));
    }

    #[test]
    fn round_2_reviewer_prompt_includes_range_and_open_finding_ids() {
        let receipt = CheckReceipt {
            command: "cargo test".to_owned(),
            outcome: CheckOutcome::Passed,
            output: "ok".to_owned(),
        };
        let open = [FindingId::new(1).unwrap(), FindingId::new(3).unwrap()];
        let text = reviewer_round_prompt(
            Round::new(2).unwrap(),
            "Add add()",
            "# Spec",
            &receipt,
            DiffContext {
                base_commit: "abc1234",
                label: "r1..r2",
                text: "-old\n+new\n",
            },
            &open,
        );
        assert!(text.contains("r1..r2"));
        assert!(text.contains("F1, F3"));
        assert!(text.contains("-old\n+new"));
        assert!(text.contains("base..r2"));
        assert!(text.contains("abc1234"));
        assert!(text.contains("git diff abc1234..HEAD"));
        assert!(!text.contains("available on request"));
    }

    #[test]
    fn the_builder_is_told_its_folder_and_what_the_reviewer_will_see() {
        let place = BuilderPlace {
            folder: Path::new("builder-folder"),
            base_commit: "abc1234",
        };
        let text = builder_round_prompt(Round::FIRST, place, "# Spec", "Do it");
        assert!(text.contains("Work only in `builder-folder`"));
        assert!(text.contains("git diff abc1234"));
    }

    #[test]
    fn a_failed_check_outranks_the_spec_but_not_the_user() {
        let text = failed_check_instructions(&CheckReceipt {
            command: "python check.py".to_owned(),
            outcome: CheckOutcome::Failed { exit_code: Some(1) },
            output: "no changelog line".to_owned(),
        });
        assert!(text.contains("make that change anyway"));
        assert!(text.contains("The user's own request and the repository rules still hold"));
        assert!(text.contains("no changelog line"));
    }

    #[test]
    fn format_check_receipt_keeps_only_output_tail() {
        let output = format!("HEAD_MARKER\n{}\nTAIL_MARKER", "x".repeat(10_000));
        let receipt = CheckReceipt {
            command: "cargo test".to_owned(),
            outcome: CheckOutcome::Failed { exit_code: Some(1) },
            output,
        };
        let formatted = format_check_receipt(&receipt);
        assert!(
            !formatted.contains("HEAD_MARKER"),
            "expected head to be trimmed"
        );
        assert!(formatted.contains("TAIL_MARKER"));
        assert!(formatted.len() <= kratos_crews::evidence::OUTPUT_TAIL_CHARS + 128);
    }
}
