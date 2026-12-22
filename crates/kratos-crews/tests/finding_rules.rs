use std::collections::BTreeSet;
use std::num::NonZeroU8;

use kratos_crews::breaker::{RoundFindings, breaker};
use kratos_crews::diff::Diff;
use kratos_crews::findings::{
    BlockerRefused, DisputeAnswer, DisputeVerdict, FindingId, FindingRefused, FindingReport,
    Findings, Kind, Location, Review, Severity,
};
use kratos_crews::security_triggers::{
    Changes, LARGE_CHANGE_LINES, LookReason, default_triggers, parse_triggers, security_look,
};
use kratos_protocol::RequiredText;
use kratos_protocol::crews::{BreakerTrip, CrewRole, DisputeRuling, Round, SecurityLook, StopRule};

const TWO: NonZeroU8 = NonZeroU8::new(2).unwrap();

fn round(number: u8) -> Round {
    Round::new(number).unwrap()
}

fn id(number: u32) -> FindingId {
    FindingId::new(number).unwrap()
}

fn report(severity: Severity, path: &str, line: u32) -> FindingReport {
    FindingReport {
        severity,
        kind: Kind::Bug,
        class: "logic".to_owned(),
        location: Location {
            path: path.to_owned(),
            line,
        },
        problem: format!("wrong at {line}"),
        impact: "callers get a wrong answer".to_owned(),
        evidence: "ran it".to_owned(),
        fixed_when: format!("right at {line}"),
        probes: Vec::new(),
    }
}

fn blocker(line: u32) -> FindingReport {
    report(Severity::Blocker, "src/a.rs", line)
}

fn review(reports: Vec<FindingReport>, fixed: &[u32]) -> Review {
    Review {
        reports,
        fixed: fixed.iter().copied().map(id).collect(),
        dispute_answers: Vec::new(),
    }
}

fn answers(verdict: DisputeVerdict) -> Review {
    Review {
        dispute_answers: vec![DisputeAnswer {
            finding_id: id(1),
            verdict,
            reason: RequiredText::new("because").unwrap(),
        }],
        ..Review::default()
    }
}

fn reviewed(rounds: Vec<Review>) -> Findings {
    let mut findings = Findings::default();
    for (review, number) in rounds.into_iter().zip(1..) {
        findings.record_review(round(number), review).unwrap();
    }
    findings
}

fn dispute(findings: &mut Findings, number: u32, at: u8) -> Result<(), FindingRefused> {
    let reason = "it is right".to_owned();
    findings.dispute(id(number), round(at), CrewRole::Builder, reason)
}

fn trip(findings: &Findings, last: u8) -> Option<BreakerTrip> {
    let rounds = RoundFindings::history(findings, round(last));
    breaker(&BTreeSet::from(StopRule::ALL), &rounds)
}

fn trip_without(rule: StopRule, findings: &Findings, last: u8) -> Option<BreakerTrip> {
    let mut rules = BTreeSet::from(StopRule::ALL);
    rules.remove(&rule);
    breaker(&rules, &RoundFindings::history(findings, round(last)))
}

#[test]
fn a_blocker_without_impact_is_refused() {
    let no_impact = FindingReport {
        impact: "  ".to_owned(),
        ..blocker(1)
    };
    assert_eq!(no_impact.check_blocker(), Err(BlockerRefused::NoImpact));
    let opinion = FindingReport {
        kind: Kind::Design,
        ..blocker(1)
    };
    assert_eq!(opinion.check_blocker(), Err(BlockerRefused::DesignOpinion));
    let should_fix = FindingReport {
        severity: Severity::ShouldFix,
        ..no_impact
    };
    assert_eq!(should_fix.check_blocker(), Ok(()));
    assert_eq!(blocker(1).check_blocker(), Ok(()));
}

#[test]
fn the_same_problem_at_the_same_line_counts_once() {
    let mut findings = Findings::default();
    let twice = vec![
        report(Severity::ShouldFix, "src/a.rs", 4),
        FindingReport {
            problem: "leaks a token".to_owned(),
            impact: "anyone can sign in".to_owned(),
            evidence: "read the log".to_owned(),
            ..report(Severity::Blocker, "./src/a.rs", 4)
        },
        blocker(5),
    ];
    let ids = findings
        .record_review(Round::FIRST, review(twice, &[]))
        .unwrap();
    assert_eq!(ids, [id(1), id(1), id(2)]);
    let (_, merged) = findings.iter().next().unwrap();
    assert_eq!(merged.stored.report.severity, Severity::Blocker);
    assert_eq!(
        merged.stored.report.problem,
        "leaks a token Also: wrong at 4"
    );
    assert_eq!(
        merged.stored.report.impact,
        "anyone can sign in Also: callers get a wrong answer"
    );
    assert_eq!(merged.stored.report.evidence, "read the log Also: ran it");
    let again = findings
        .record_review(round(2), review(vec![blocker(4)], &[]))
        .unwrap();
    assert_eq!(again, [id(1)]);
}

#[test]
fn two_problems_on_one_line_are_closed_separately() {
    let missing_check = FindingReport {
        class: "missing-check".to_owned(),
        ..blocker(4)
    };
    let mut findings = reviewed(vec![review(vec![blocker(4), missing_check], &[])]);
    dispute(&mut findings, 1, 1).unwrap();
    findings
        .record_review(Round::FIRST, answers(DisputeVerdict::Withdraw))
        .unwrap();
    assert_eq!(findings.open_blockers(), [id(2)]);
    let (_, other) = findings.iter().nth(1).unwrap();
    assert_eq!(other.stored.disputes, []);
}

#[test]
fn a_fixed_finding_that_comes_back_gets_a_new_id() {
    let findings = reviewed(vec![
        review(vec![blocker(4)], &[]),
        review(vec![blocker(4)], &[1]),
    ]);
    assert_eq!(findings.open_blockers(), [id(2)]);
}

#[test]
fn a_should_fix_that_becomes_a_blocker_counts_from_that_round() {
    let findings = reviewed(vec![
        review(vec![report(Severity::ShouldFix, "src/a.rs", 4)], &[]),
        review(vec![blocker(4)], &[]),
    ]);
    let (_, tracked) = findings.iter().next().unwrap();
    assert_eq!(tracked.round, round(2));
    assert_eq!(trip(&findings, 2), None);
}

#[test]
fn breaker_trips_when_open_blockers_go_up() {
    let findings = reviewed(vec![
        review(vec![blocker(1), blocker(2)], &[]),
        review(vec![blocker(3), blocker(4)], &[1]),
    ]);
    assert_eq!(trip(&findings, 2), Some(BreakerTrip::BlockersIncreased));
    assert_eq!(
        trip_without(StopRule::BlockersIncreased, &findings, 2),
        None
    );
}

#[test]
fn breaker_trips_when_one_blocker_survives_two_fix_rounds() {
    let findings = reviewed(vec![
        review(vec![blocker(1), blocker(2), blocker(3)], &[]),
        review(vec![], &[2]),
        review(vec![], &[3]),
    ]);
    assert_eq!(trip(&findings, 2), None);
    assert_eq!(
        trip(&findings, 3),
        Some(BreakerTrip::BlockerSurvivedTwoRounds)
    );
}

#[test]
fn breaker_trips_when_nothing_from_the_last_round_was_resolved() {
    let findings = reviewed(vec![
        review(vec![blocker(1), blocker(2)], &[]),
        review(vec![], &[]),
    ]);
    assert_eq!(trip(&findings, 1), None);
    assert_eq!(trip(&findings, 2), Some(BreakerTrip::NoBlockerResolved));
    assert_eq!(
        trip_without(StopRule::NoBlockerResolved, &findings, 2),
        None
    );
}

#[test]
fn should_fix_never_trips_the_breaker() {
    let should_fix = |line| report(Severity::ShouldFix, "src/a.rs", line);
    let findings = reviewed(vec![
        review(vec![should_fix(1)], &[]),
        review(vec![should_fix(2), should_fix(3)], &[]),
        review(vec![should_fix(4)], &[]),
    ]);
    assert_eq!(trip(&findings, 3), None);
}

#[test]
fn a_switched_off_stop_rule_never_trips() {
    let findings = reviewed(vec![
        review(vec![blocker(1)], &[]),
        review(vec![blocker(2)], &[]),
        review(vec![blocker(3)], &[]),
    ]);
    assert!(trip(&findings, 3).is_some());
    let rounds = RoundFindings::history(&findings, round(3));
    assert_eq!(breaker(&BTreeSet::new(), &rounds), None);
}

#[test]
fn a_disputed_blocker_is_not_a_failed_fix() {
    let mut findings = reviewed(vec![review(vec![blocker(1)], &[])]);
    dispute(&mut findings, 1, 2).unwrap();
    let kept = answers(DisputeVerdict::Keep);
    findings.record_review(round(2), kept).unwrap();
    assert_eq!(trip(&findings, 2), None);
}

fn orchestrator_disputes(findings: &mut Findings, at: u8) {
    let reason = "it is right".to_owned();
    findings
        .dispute(id(1), round(at), CrewRole::Orchestrator, reason)
        .unwrap();
}

#[test]
fn a_dispute_sent_along_with_other_work_is_not_a_failed_fix() {
    let mut findings = reviewed(vec![review(vec![blocker(1)], &[])]);
    orchestrator_disputes(&mut findings, 1);
    findings
        .record_review(round(2), answers(DisputeVerdict::Keep))
        .unwrap();
    assert_eq!(trip(&findings, 2), None);
}

#[test]
fn a_dispute_after_the_review_does_not_hide_a_failed_fix() {
    let mut findings = reviewed(vec![review(vec![blocker(1)], &[]), review(vec![], &[])]);
    orchestrator_disputes(&mut findings, 2);
    assert_eq!(trip(&findings, 2), None);
    findings
        .answer_disputes(round(2), answers(DisputeVerdict::Keep).dispute_answers)
        .unwrap();
    assert_eq!(trip(&findings, 2), Some(BreakerTrip::NoBlockerResolved));
}

#[test]
fn the_reviewer_has_to_answer_every_dispute() {
    let mut findings = reviewed(vec![review(vec![blocker(1)], &[])]);
    let unasked = answers(DisputeVerdict::Keep);
    assert_eq!(
        findings.clone().record_review(round(2), unasked),
        Err(FindingRefused::NotDisputed(id(1)))
    );
    dispute(&mut findings, 1, 2).unwrap();
    assert_eq!(
        findings.clone().record_review(round(2), Review::default()),
        Err(FindingRefused::DisputeUnanswered(id(1)))
    );
    let mut fixed = findings.clone();
    fixed.record_review(round(2), review(vec![], &[1])).unwrap();
    assert_eq!(fixed.open_blockers(), []);
    let withdrawn = answers(DisputeVerdict::Withdraw);
    findings.record_review(round(2), withdrawn).unwrap();
    assert_eq!(findings.open_blockers(), []);
}

#[test]
fn only_an_open_undecided_blocker_can_be_disputed() {
    let mut findings = reviewed(vec![review(
        vec![
            blocker(1),
            report(Severity::Note, "src/a.rs", 2),
            blocker(3),
        ],
        &[],
    )]);
    findings
        .record_review(round(2), review(vec![], &[3]))
        .unwrap();
    assert_eq!(
        dispute(&mut findings, 9, 2),
        Err(FindingRefused::Unknown(id(9)))
    );
    assert_eq!(
        dispute(&mut findings, 2, 2),
        Err(FindingRefused::NotABlocker(id(2)))
    );
    assert_eq!(
        dispute(&mut findings, 3, 2),
        Err(FindingRefused::NotOpen(id(3)))
    );
    dispute(&mut findings, 1, 2).unwrap();
    assert_eq!(
        dispute(&mut findings, 1, 2),
        Err(FindingRefused::AlreadyDisputed(id(1)))
    );
}

#[test]
fn the_user_is_asked_only_after_the_reviewer_kept_it_twice_and_only_once() {
    let mut findings = reviewed(vec![review(vec![blocker(1)], &[])]);
    for kept_so_far in 0..2 {
        assert!(findings.next_for_user(TWO).is_none(), "{kept_so_far}");
        dispute(&mut findings, 1, 1).unwrap();
        findings
            .record_review(Round::FIRST, answers(DisputeVerdict::Keep))
            .unwrap();
    }
    assert_eq!(findings.next_for_user(TWO).unwrap().0, id(1));

    let mut left = findings.clone();
    left.rule(id(1), Round::FIRST, DisputeRuling::LeaveIt)
        .unwrap();
    assert_eq!(left.open_blockers(), []);

    findings
        .rule(id(1), Round::FIRST, DisputeRuling::FixIt)
        .unwrap();
    assert!(findings.next_for_user(TWO).is_none());
    assert_eq!(findings.open_blockers(), [id(1)]);
    assert_eq!(
        dispute(&mut findings, 1, 2),
        Err(FindingRefused::UserDecided(id(1)))
    );
}

fn added(path: &str, lines: &[&str]) -> Diff {
    let body: String = lines.iter().map(|line| format!("+{line}\n")).collect();
    Diff::parse(&format!(
        "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n{body}",
        lines.len()
    ))
}

fn one_round(diff: &Diff) -> Changes {
    Changes {
        this_round: diff.clone(),
        whole_change: diff.clone(),
    }
}

#[test]
fn small_rounds_that_add_up_to_a_large_change_get_a_security_look() {
    let changes = Changes {
        this_round: added("notes/b.txt", &["hello"; 250]),
        whole_change: added("notes/a.txt", &["hello"; 500]),
    };
    assert_eq!(
        security_look(SecurityLook::WhenRisky, &default_triggers(), &changes),
        Some(LookReason::LargeChange { added_lines: 500 })
    );
}

#[test]
fn a_large_diff_or_sensitive_path_adds_a_security_look() {
    let triggers = default_triggers();
    let look = |mode, diff: &Diff| security_look(mode, &triggers, &one_round(diff));
    let small = added("notes/today.txt", &["hello"]);
    let large = added("notes/today.txt", &["hello"; LARGE_CHANGE_LINES]);
    let sensitive = added("src/permission_check.txt", &["hello"]);
    assert_eq!(look(SecurityLook::WhenRisky, &small), None);
    assert_eq!(
        look(SecurityLook::WhenRisky, &large),
        Some(LookReason::LargeChange {
            added_lines: LARGE_CHANGE_LINES
        })
    );
    assert!(matches!(
        look(SecurityLook::WhenRisky, &sensitive),
        Some(LookReason::SensitiveCode(_))
    ));
    assert_eq!(
        look(SecurityLook::Always, &small),
        Some(LookReason::AlwaysOn)
    );
    assert_eq!(look(SecurityLook::Never, &sensitive), None);
}

#[test]
fn a_project_can_name_its_own_risky_code() {
    let review_md = "# Rules\n```kratos-security\npath: recipes/**\n```\n";
    let triggers = parse_triggers(Some(review_md)).unwrap();
    let look = |diff| security_look(SecurityLook::WhenRisky, &triggers, &one_round(&diff));
    assert!(look(added("recipes/soup.txt", &["salt"])).is_some());
    assert_eq!(look(added("src/permission_check.txt", &["hello"])), None);
}
