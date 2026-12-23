use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use kratos_crews::diff::Diff;
use kratos_crews::findings::{
    ClosedBecause, FindingStatus, Findings, ReviewerReply, Severity, StoredFinding,
};
use kratos_crews::security_triggers::{
    LookReason, TriggerHit, default_triggers, parse_triggers, security_look,
};
use kratos_crews::test_results::LockBreak;
use kratos_protocol::crews::{CrewRole, FindingId, NonEmpty, RosterSlotId, Round, SecurityLook};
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CheckOutcome {
    Passed,
    OldTestsBroken { breaks: NonEmpty<LockBreak> },
    Failed { exit_code: Option<i32> },
    TimedOut,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckReceipt {
    pub command: String,
    pub outcome: CheckOutcome,
    pub output: String,
    #[serde(default)]
    pub put_back: Vec<String>,
}

pub fn opening_instructions(
    role: CrewRole,
    prompt: &str,
    rules: &RepoRules,
    plan_path: &Path,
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
        CrewRole::Orchestrator => out.push_str(&orchestrator_section(plan_path, roster)),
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

fn orchestrator_section(plan_path: &Path, roster: &[RosterMemberSummary]) -> String {
    let mut out = String::from(
        "You are the Orchestrator.\n\
         Crew roster:\n",
    );
    out.push_str(&format_roster(roster));
    out.push_str(&format!(
        "\nWrite the plan to `{}`.\n\
         Call `set_contract` with the Test command, then `dispatch_builder` with clear instructions.\n\
         After each review, call `send_back` with feedback or `declare_done` once checks pass and no blocker is open.\n\
         If you think a blocker is wrong or not worth fixing, call `dispute_finding`; the Reviewer answers it. Settle it between you: the user is asked only when you cannot agree.\n\
         The folder you start in is your own copy, for reading. The Builder works in another folder that Kratos gives it, so never name a folder for it to work in.\n\
         Kratos gives the Builder and the Reviewer the full plan and the user's request, so keep your instructions to what those leave out.\n\
         Kratos commits the Builder's work after each round. Never ask for commits.\n\
         The Builder has to make the Test command pass, so never forbid a change that command needs.\n\
         Tests that already pass are locked: the Builder cannot remove, skip or edit them. In the contract, pick the `test_report` that fits how this project runs its tests. If none fits, keep `pass_or_fail` and list the files that hold tests in `test_files`.\n\
         If the task has to change an old test, put both its name and its file's path in `tests_allowed_to_change`, and name it in the plan, before you dispatch the Builder. With only the name, Kratos still undoes edits to its file.\n\
         {END_YOUR_TURN}\n",
        plan_path.display()
    ));
    out
}

fn builder_section() -> &'static str {
    "You are the Builder.\n\
     Make the requested changes inside your worktree using the plan given in each round prompt.\n\
     Tests that passed before you started are locked. Do not remove, skip or edit them unless the round prompt says a test may change: Kratos undoes those edits. Put new tests in a new file.\n\
     Run the relevant checks if helpful, then call `ready` with a short summary.\n\
     If you think an open blocker is wrong or not worth fixing, call `dispute_finding` with your reason instead of changing code for it. The Reviewer answers it, and the user is asked only when you two cannot agree.\n"
}

fn reviewer_section() -> &'static str {
    "You are the Reviewer.\n\
     Perform a cold, read-only review against the user's exact request and the plan.\n\
     Never edit files on disk.\n\
     A blocker is something that has to change before this work is accepted: say in `impact` what goes wrong and for whom. Use `should_fix` or `note` for everything else.\n\
     Report each problem once, on its own, even when two are on the same line. Do not report an open finding again, even if its line moved: it keeps its ID until you resolve it.\n\
     Judge this project by its own rules and purpose, not by habits from other projects.\n\
     Look closely at changes to how the tests run, such as test settings, scripts and build files: old tests must not pass only because they check less.\n\
     When a blocker is disputed, withdraw it if they are right, and keep it only if you can say what they missed.\n\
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
    plan: &str,
    instructions: &str,
    may_change: &BTreeSet<String>,
    findings: &Findings,
) -> String {
    let may_change = may_change_section(may_change);
    let open = open_finding_lines(findings);
    let open = if open.is_empty() {
        String::new()
    } else {
        format!("### Open Findings\n{open}\n\n")
    };
    format!(
        "## Builder Round {}\n\n### Your folder\n\
         Work only in `{}`, even if the instructions name another folder.\n\
         After `ready`, Kratos commits every file git does not ignore, so earlier rounds are already committed and generated files count as your work. \
         The Reviewer sees `git diff {}`. To take a file out of it, restore the file from that commit, or delete it if it is new.\n\n\
         ### Plan\n{}\n\n### Instructions\n{}\n\n{may_change}{open}When finished, call `ready` with a short summary. Your work counts as finished only after that call.\n",
        round.get(),
        place.folder.display(),
        place.base_commit,
        plan.trim_end(),
        instructions.trim_end(),
    )
}

fn may_change_section(may_change: &BTreeSet<String>) -> String {
    if may_change.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = may_change.iter().map(|test| format!("- {test}")).collect();
    format!("### Old tests you may change\n{}\n\n", lines.join("\n"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffContext<'a> {
    pub base_commit: &'a str,
    pub label: &'a str,
    pub text: &'a str,
}

fn weight(finding: &StoredFinding) -> &'static str {
    match finding.report.severity {
        Severity::Blocker => "blocker",
        Severity::ShouldFix => "should fix",
        Severity::Note => "note",
    }
}

pub(super) fn finding_line(id: FindingId, finding: &StoredFinding) -> String {
    let report = &finding.report;
    let mut line = format!(
        "- {id}, {} ({}:{}): {} Fixed when: {}",
        weight(finding),
        report.location.path,
        report.location.line,
        report.problem.trim_end(),
        report.fixed_when.trim_end(),
    );
    if !report.impact.trim().is_empty() {
        line.push_str(&format!(" Impact: {}", report.impact.trim()));
    }
    for dispute in &finding.disputes {
        line.push_str(&format!(
            "\n  The {} disputed it: {}",
            role_name(dispute.raised_by),
            dispute.reason.trim()
        ));
        line.push_str(&match &dispute.reply {
            ReviewerReply::NotYet => "\n  The Reviewer has not answered yet.".to_owned(),
            ReviewerReply::KeptBlocker { reason, .. } => {
                format!("\n  The Reviewer kept it: {}", reason.trim())
            }
        });
    }
    if finding.status == FindingStatus::UserWantsFixed {
        line.push_str("\n  The user decided this has to be fixed.");
    }
    line
}

fn role_name(role: CrewRole) -> &'static str {
    match role {
        CrewRole::Orchestrator => "Orchestrator",
        CrewRole::Builder => "Builder",
        CrewRole::Reviewer => "Reviewer",
    }
}

fn finding_lines(findings: &Findings, wanted: impl Fn(&StoredFinding) -> bool) -> String {
    findings
        .iter()
        .filter(|(_, tracked)| wanted(&tracked.stored))
        .map(|(id, tracked)| finding_line(id, &tracked.stored))
        .collect::<Vec<_>>()
        .join("\n")
}

fn open_finding_lines(findings: &Findings) -> String {
    finding_lines(findings, StoredFinding::is_open)
}

fn open_findings_or_none(findings: &Findings) -> String {
    let lines = open_finding_lines(findings);
    if lines.is_empty() {
        "none".to_owned()
    } else {
        lines
    }
}

fn settled_section(findings: &Findings) -> String {
    let settled = finding_lines(findings, |finding| {
        matches!(
            finding.status,
            FindingStatus::Closed {
                because: ClosedBecause::ReviewerWithdrew | ClosedBecause::UserLeftIt,
                ..
            }
        )
    });
    if settled.is_empty() {
        String::new()
    } else {
        format!("### Settled, do not report again\n{settled}\n\n")
    }
}

const SECURITY_QUESTION: &str = "When the review is done, read the change once more and ask only this: can someone reach data, files, commands or accounts they should not, can outside input be run or misread, or is a secret exposed? Report what you find as normal findings.";
const SHOWN_HITS: usize = 5;

pub(super) fn security_section(
    look: SecurityLook,
    review_md: Option<&str>,
    whole_change: &Diff,
) -> String {
    let (triggers, note) = match parse_triggers(review_md) {
        Ok(triggers) => (triggers, String::new()),
        Err(error) => (
            default_triggers(),
            format!(
                " Kratos used its own list of risky code, because it could not read the project's: {error}."
            ),
        ),
    };
    let Some(reason) = security_look(look, &triggers, whole_change) else {
        return String::new();
    };
    let why = match reason {
        LookReason::AlwaysOn => "This crew always takes a second look.".to_owned(),
        LookReason::LargeChange { added_lines } => {
            format!("The whole change is large: it adds {added_lines} lines.")
        }
        LookReason::SensitiveCode(hits) => {
            let shown: Vec<String> = hits.iter().take(SHOWN_HITS).map(hit_text).collect();
            format!("The whole change touches risky code: {}.", shown.join("; "))
        }
    };
    format!("### Second look: security\n{why}{note} {SECURITY_QUESTION}\n\n")
}

fn hit_text(hit: &TriggerHit) -> String {
    match hit {
        TriggerHit::Path { path, .. } => format!("`{path}`"),
        TriggerHit::Code { path, line, .. } => format!("`{path}` has `{line}`"),
    }
}

pub fn dispute_round_prompt(round: Round, base_commit: &str, findings: &Findings) -> String {
    let disputed = finding_lines(findings, |finding| finding.unanswered_dispute().is_some());
    format!(
        "## Disputed Blockers (Round {})\n\n{disputed}\n\n\
         Nothing has changed since your review; `git diff {base_commit}..HEAD` shows the work. \
         Call `submit_review` with only an answer for each of these in `dispute_answers`: leave `findings` and `resolved_finding_ids` empty. If you noticed a new problem, describe it in `summary` so the Orchestrator can act on it.\n",
        round.get(),
    )
}

pub fn reviewer_round_prompt(
    round: Round,
    prompt: &str,
    plan: &str,
    receipt: &CheckReceipt,
    diff: DiffContext<'_>,
    findings: &Findings,
    security_section: &str,
) -> String {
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
        "## Review Round {}\n\n### User Request (Verbatim)\n{}\n\n### Plan\n{}\n\n### Auto-check Receipt\n{}\n\n### Open Findings\n{}\n\n{}### Diff ({})\n```diff\n{}\n```\n{}\n{security_section}Call `submit_review` with typed findings, any resolved finding IDs, and an answer for each disputed blocker.\n",
        round.get(),
        prompt,
        plan.trim_end(),
        format_check_receipt(receipt),
        open_findings_or_none(findings),
        settled_section(findings),
        diff.label,
        diff.text.trim_end(),
        note,
    )
}

pub fn orchestrator_after_review_prompt(
    round: Round,
    receipt: &CheckReceipt,
    builder_report: &str,
    review_summary: &str,
    findings: &Findings,
    roster: &[RosterMemberSummary],
) -> String {
    format!(
        "## Review Completed (Round {})\n\n### Crew Roster\n{}\n### Auto-check Receipt\n{}\n\n### Builder Report\n{}\n\n### Review Summary\n{}\n\n### Open Findings\n{}\n\nOpen blockers: {}\n\nCall `declare_done` if Auto-check passed and open blockers is 0; otherwise call `send_back` with feedback, or `dispute_finding` for a blocker you think is wrong. If a check in the contract is itself wrong, call `propose_contract_change`.\n",
        round.get(),
        format_roster(roster),
        format_check_receipt(receipt),
        builder_report.trim_end(),
        review_summary.trim_end(),
        open_findings_or_none(findings),
        findings.open_blockers().len(),
    )
}

pub fn failed_check_instructions(receipt: &CheckReceipt) -> String {
    if matches!(receipt.outcome, CheckOutcome::OldTestsBroken { .. }) {
        return format!(
            "The Test command passed, but tests that passed before this crew started no longer do. \
             Those tests are locked: bring each one back as it was, and change the code instead. \
             If the task cannot be done without changing one, say which one and why in `ready`.\n\n{}",
            format_check_receipt(receipt)
        );
    }
    format!(
        "Kratos ran the Test command on your work and it failed. Change the code so it passes.\n\
         If the plan or the Orchestrator's instructions forbid a change the Test command needs, make that change anyway and say so in `ready`. \
         The user's own request and the repository rules still hold.\n\n{}",
        format_check_receipt(receipt)
    )
}

const SHOWN_OUTPUT_CHARS: usize = 4000;

fn last_chars(text: &str, limit: usize) -> String {
    let skipped = text.chars().count().saturating_sub(limit);
    text.chars().skip(skipped).collect()
}

pub fn format_check_receipt(receipt: &CheckReceipt) -> String {
    let status = match &receipt.outcome {
        CheckOutcome::Passed => "passed".to_owned(),
        CheckOutcome::OldTestsBroken { breaks } => {
            format!("passed, but old tests are broken:\n{}", break_lines(breaks))
        }
        CheckOutcome::Failed { exit_code: Some(c) } => format!("failed (exit code {c})"),
        CheckOutcome::Failed { exit_code: None } => "failed (terminated)".to_owned(),
        CheckOutcome::TimedOut => "timed out".to_owned(),
    };
    let put_back = put_back_line(&receipt.put_back);
    let tail = last_chars(receipt.output.trim(), SHOWN_OUTPUT_CHARS);
    if tail.is_empty() {
        format!("command: {}\nstatus: {status}{put_back}", receipt.command)
    } else {
        format!(
            "command: {}\nstatus: {status}{put_back}\noutput:\n{tail}",
            receipt.command
        )
    }
}

const SHOWN_BREAKS: usize = 20;

pub(super) fn break_lines(breaks: &NonEmpty<LockBreak>) -> String {
    let mut lines: Vec<String> = breaks
        .iter()
        .take(SHOWN_BREAKS)
        .map(|broken| format!("- {broken}"))
        .collect();
    let hidden = breaks.len().saturating_sub(SHOWN_BREAKS);
    if hidden > 0 {
        lines.push(format!("- and {hidden} more"));
    }
    lines.join("\n")
}

fn put_back_line(put_back: &[String]) -> String {
    if put_back.is_empty() {
        return String::new();
    }
    format!(
        "\nKratos undid this round's edits to locked test files: {}. New tests belong in a new file.",
        put_back.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_crews::findings::{FindingReport, Kind, Location, TrackedFinding};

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
        let plan_path = dir.path().join("plan.md");
        let text =
            opening_instructions(CrewRole::Orchestrator, prompt, &rules, &plan_path, &roster);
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
    fn round_2_reviewer_prompt_includes_range_and_open_findings() {
        let receipt = CheckReceipt {
            command: "cargo test".to_owned(),
            outcome: CheckOutcome::Passed,
            output: "ok".to_owned(),
            put_back: Vec::new(),
        };
        let report = |problem: &str, line| FindingReport {
            severity: Severity::Blocker,
            kind: Kind::Bug,
            class: "logic".to_owned(),
            location: Location {
                path: "src/add.rs".to_owned(),
                line,
            },
            problem: problem.to_owned(),
            impact: "callers get a wrong total".to_owned(),
            evidence: "add(1, 1) is 3".to_owned(),
            fixed_when: "add(1, 1) is 2".to_owned(),
            probes: Vec::new(),
        };
        let tracked = |id, report| {
            let stored = StoredFinding {
                status: FindingStatus::Open,
                report,
                disputes: Vec::new(),
            };
            let round = Round::FIRST;
            (
                FindingId::new(id).unwrap(),
                TrackedFinding { round, stored },
            )
        };
        let open = Findings::from_iter([
            tracked(1, report("Adds one too many.", 4)),
            tracked(3, report("Overflows.", 9)),
        ]);
        let text = reviewer_round_prompt(
            Round::new(2).unwrap(),
            "Add add()",
            "# Plan",
            &receipt,
            DiffContext {
                base_commit: "abc1234",
                label: "r1..r2",
                text: "-old\n+new\n",
            },
            &open,
            "### Second look: security\n",
        );
        assert!(text.contains("r1..r2"));
        assert!(text.contains(
            "- F1, blocker (src/add.rs:4): Adds one too many. Fixed when: add(1, 1) is 2 Impact: callers get a wrong total\n- F3, blocker (src/add.rs:9): Overflows."
        ));
        assert!(text.contains("-old\n+new"));
        assert!(text.contains("base..r2"));
        assert!(text.contains("abc1234"));
        assert!(text.contains("git diff abc1234..HEAD"));
        assert!(!text.contains("available on request"));
        assert!(text.contains("### Second look: security"));
    }

    const PLAIN_DIFF: &str =
        "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new\n";

    #[test]
    fn the_security_look_follows_the_crew_rules() {
        let section = |look, diff| security_section(look, None, &Diff::parse(diff));
        let risky_diff = PLAIN_DIFF.replace("a.txt", "permissions.txt");
        assert_eq!(section(SecurityLook::WhenRisky, PLAIN_DIFF), "");
        assert!(section(SecurityLook::WhenRisky, &risky_diff).contains("permissions.txt"));
        let always = section(SecurityLook::Always, PLAIN_DIFF);
        assert!(always.contains("This crew always takes a second look."));
        assert_eq!(section(SecurityLook::Never, &risky_diff), "");
    }

    #[test]
    fn the_builder_is_told_its_folder_and_what_the_reviewer_will_see() {
        let place = BuilderPlace {
            folder: Path::new("builder-folder"),
            base_commit: "abc1234",
        };
        let text = builder_round_prompt(
            Round::FIRST,
            place,
            "# Plan",
            "Do it",
            &BTreeSet::from(["tests::old_total".to_owned()]),
            &Findings::default(),
        );
        assert!(text.contains("Work only in `builder-folder`"));
        assert!(text.contains("git diff abc1234"));
        assert!(text.contains("### Old tests you may change\n- tests::old_total\n"));
    }

    #[test]
    fn a_receipt_names_the_first_broken_old_tests_and_counts_the_rest() {
        let missing = |number: usize| LockBreak::Missing {
            test: format!("test_{number}"),
        };
        let receipt = CheckReceipt {
            command: "make test".to_owned(),
            outcome: CheckOutcome::OldTestsBroken {
                breaks: NonEmpty::new(missing(0), (1..25).map(missing).collect()),
            },
            output: String::new(),
            put_back: vec!["spec/cart_spec.rb".to_owned()],
        };
        let text = failed_check_instructions(&receipt);
        assert!(text.contains("Those tests are locked"));
        assert!(text.contains("- `test_19` did not run\n- and 5 more\n"));
        assert!(!text.contains("`test_20`"));
        assert!(text.contains("locked test files: spec/cart_spec.rb."));
    }

    #[test]
    fn a_failed_check_outranks_the_plan_but_not_the_user() {
        let text = failed_check_instructions(&CheckReceipt {
            command: "python check.py".to_owned(),
            outcome: CheckOutcome::Failed { exit_code: Some(1) },
            output: "no changelog line".to_owned(),
            put_back: Vec::new(),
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
            put_back: Vec::new(),
        };
        let formatted = format_check_receipt(&receipt);
        assert!(
            !formatted.contains("HEAD_MARKER"),
            "expected head to be trimmed"
        );
        assert!(formatted.contains("TAIL_MARKER"));
        assert!(formatted.len() <= SHOWN_OUTPUT_CHARS + 128);
    }
}
