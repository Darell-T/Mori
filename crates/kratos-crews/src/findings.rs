use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU8;

use kratos_protocol::RequiredText;
use kratos_protocol::crews::{CrewRole, DisputeRuling, Round};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use kratos_protocol::crews::{FindingId, FindingIdError};

use crate::paths::repo_path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Blocker,
    ShouldFix,
    Note,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Bug,
    Constraint,
    Requirement,
    Design,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Bug => "bug",
            Kind::Constraint => "constraint",
            Kind::Requirement => "requirement",
            Kind::Design => "design",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Location {
    pub path: String,
    pub line: u32,
}

impl Location {
    fn is_same_place(&self, other: &Location) -> bool {
        self.line == other.line && repo_path(&self.path) == repo_path(&other.path)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FindingReport {
    pub severity: Severity,
    pub kind: Kind,
    pub class: String,
    pub location: Location,
    pub problem: String,
    #[serde(default)]
    pub impact: String,
    pub evidence: String,
    pub fixed_when: String,
    pub probes: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum BlockerRefused {
    #[error(
        "a blocker needs `impact`: what goes wrong, and for whom (someone using it, another program that depends on it, or the next developer)"
    )]
    NoImpact,
    #[error(
        "a design opinion cannot be a blocker; if it breaks something, report what breaks as a bug, constraint or requirement"
    )]
    DesignOpinion,
}

impl FindingReport {
    pub fn can_block(&self) -> bool {
        self.severity == Severity::Blocker && self.kind != Kind::Design
    }

    pub fn check_blocker(&self) -> Result<(), BlockerRefused> {
        if self.severity != Severity::Blocker {
            return Ok(());
        }
        if self.kind == Kind::Design {
            return Err(BlockerRefused::DesignOpinion);
        }
        if self.impact.trim().is_empty() {
            return Err(BlockerRefused::NoImpact);
        }
        Ok(())
    }

    fn is_same_problem(&self, other: &FindingReport) -> bool {
        self.location.is_same_place(&other.location)
            && self.kind == other.kind
            && self.class.trim().eq_ignore_ascii_case(other.class.trim())
    }

    fn merged_with(self, other: FindingReport) -> FindingReport {
        let (stronger, weaker) = if other.severity < self.severity {
            (other, self)
        } else {
            (self, other)
        };
        let mut probes = stronger.probes;
        probes.extend(weaker.probes);
        let mut seen = BTreeSet::new();
        probes.retain(|probe| seen.insert(probe.clone()));
        FindingReport {
            probes,
            problem: with_addition(stronger.problem, &weaker.problem),
            impact: with_addition(stronger.impact, &weaker.impact),
            evidence: with_addition(stronger.evidence, &weaker.evidence),
            fixed_when: with_addition(stronger.fixed_when, &weaker.fixed_when),
            ..stronger
        }
    }
}

fn with_addition(text: String, addition: &str) -> String {
    let addition = addition.trim();
    if text.trim().is_empty() {
        addition.to_owned()
    } else if text.contains(addition) {
        text
    } else {
        format!("{} Also: {addition}", text.trim_end())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClosedBecause {
    Fixed,
    ReviewerWithdrew,
    UserLeftIt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum FindingStatus {
    Open,
    UserWantsFixed,
    Closed {
        round: Round,
        because: ClosedBecause,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum ReviewerReply {
    NotYet,
    KeptBlocker { round: Round, reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dispute {
    pub round: Round,
    pub raised_by: CrewRole,
    pub reason: String,
    pub reply: ReviewerReply,
}

impl Dispute {
    pub fn replaced_the_fix_in(&self, round: Round) -> bool {
        match (self.raised_by, &self.reply) {
            (CrewRole::Builder, _) => self.round == round,
            (CrewRole::Orchestrator | CrewRole::Reviewer, ReviewerReply::NotYet) => {
                self.round <= round
            }
            (
                CrewRole::Orchestrator | CrewRole::Reviewer,
                ReviewerReply::KeptBlocker {
                    round: answered, ..
                },
            ) => self.round < round && *answered == round,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredFinding {
    pub status: FindingStatus,
    pub report: FindingReport,
    #[serde(default)]
    pub disputes: Vec<Dispute>,
}

impl StoredFinding {
    pub fn is_open(&self) -> bool {
        match self.status {
            FindingStatus::Open | FindingStatus::UserWantsFixed => true,
            FindingStatus::Closed { .. } => false,
        }
    }

    pub fn is_open_blocker(&self) -> bool {
        self.is_open() && self.report.can_block()
    }

    pub fn was_open_after(&self, round: Round) -> bool {
        match self.status {
            FindingStatus::Open | FindingStatus::UserWantsFixed => true,
            FindingStatus::Closed { round: closed, .. } => closed > round,
        }
    }

    pub fn unanswered_dispute(&self) -> Option<&Dispute> {
        self.disputes
            .last()
            .filter(|dispute| self.is_open() && dispute.reply == ReviewerReply::NotYet)
    }

    fn times_kept(&self) -> usize {
        self.disputes
            .iter()
            .filter(|dispute| matches!(dispute.reply, ReviewerReply::KeptBlocker { .. }))
            .count()
    }

    fn needs_user(&self, disputes_before_asking: NonZeroU8) -> bool {
        self.status == FindingStatus::Open
            && self.report.can_block()
            && self.unanswered_dispute().is_none()
            && self.times_kept() >= usize::from(disputes_before_asking.get())
    }
}

pub fn parse_stored_finding(value: &serde_json::Value) -> Result<StoredFinding, serde_json::Error> {
    serde_json::from_value(value.clone())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackedFinding {
    pub round: Round,
    pub stored: StoredFinding,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisputeVerdict {
    Withdraw,
    Keep,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisputeAnswer {
    pub finding_id: FindingId,
    pub verdict: DisputeVerdict,
    pub reason: RequiredText,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Review {
    pub reports: Vec<FindingReport>,
    pub fixed: Vec<FindingId>,
    pub dispute_answers: Vec<DisputeAnswer>,
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum FindingRefused {
    #[error("There is no finding {0}.")]
    Unknown(FindingId),
    #[error("Finding {0} is not open.")]
    NotOpen(FindingId),
    #[error(
        "Finding {0} is not a blocker, so nothing has to change for it. Say in your summary why you leave it."
    )]
    NotABlocker(FindingId),
    #[error("The user decided that {0} has to be fixed.")]
    UserDecided(FindingId),
    #[error("{0} is already disputed. The Reviewer answers next.")]
    AlreadyDisputed(FindingId),
    #[error("Nobody disputes {0}, so it needs no answer.")]
    NotDisputed(FindingId),
    #[error(
        "Answer the dispute on {0} in `dispute_answers`: withdraw the blocker, or keep it and say why."
    )]
    DisputeUnanswered(FindingId),
    #[error("This crew cannot hold more findings.")]
    TooMany,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Findings(BTreeMap<FindingId, TrackedFinding>);

impl FromIterator<(FindingId, TrackedFinding)> for Findings {
    fn from_iter<I: IntoIterator<Item = (FindingId, TrackedFinding)>>(items: I) -> Findings {
        Findings(items.into_iter().collect())
    }
}

impl Findings {
    pub fn iter(&self) -> impl Iterator<Item = (FindingId, &TrackedFinding)> {
        self.0.iter().map(|(id, tracked)| (*id, tracked))
    }

    pub fn open_blockers(&self) -> Vec<FindingId> {
        self.iter()
            .filter(|(_, tracked)| tracked.stored.is_open_blocker())
            .map(|(id, _)| id)
            .collect()
    }

    pub fn changed_since<'a>(
        &'a self,
        before: &'a Findings,
    ) -> impl Iterator<Item = (FindingId, &'a TrackedFinding)> {
        self.iter()
            .filter(|(id, tracked)| before.0.get(id) != Some(*tracked))
    }

    pub fn next_for_user(
        &self,
        disputes_before_asking: NonZeroU8,
    ) -> Option<(FindingId, &StoredFinding)> {
        self.iter()
            .map(|(id, tracked)| (id, &tracked.stored))
            .find(|(_, stored)| stored.needs_user(disputes_before_asking))
    }

    pub fn dispute(
        &mut self,
        id: FindingId,
        round: Round,
        raised_by: CrewRole,
        reason: String,
    ) -> Result<(), FindingRefused> {
        let stored = self.open_finding(id)?;
        if !stored.report.can_block() {
            return Err(FindingRefused::NotABlocker(id));
        }
        if stored.status == FindingStatus::UserWantsFixed {
            return Err(FindingRefused::UserDecided(id));
        }
        if stored.unanswered_dispute().is_some() {
            return Err(FindingRefused::AlreadyDisputed(id));
        }
        stored.disputes.push(Dispute {
            round,
            raised_by,
            reason,
            reply: ReviewerReply::NotYet,
        });
        Ok(())
    }

    pub fn rule(
        &mut self,
        id: FindingId,
        round: Round,
        ruling: DisputeRuling,
    ) -> Result<(), FindingRefused> {
        self.open_finding(id)?.status = match ruling {
            DisputeRuling::FixIt => FindingStatus::UserWantsFixed,
            DisputeRuling::LeaveIt => FindingStatus::Closed {
                round,
                because: ClosedBecause::UserLeftIt,
            },
        };
        Ok(())
    }

    pub fn record_review(
        &mut self,
        round: Round,
        review: Review,
    ) -> Result<Vec<FindingId>, FindingRefused> {
        for id in review.fixed {
            self.open_finding(id)?.status = FindingStatus::Closed {
                round,
                because: ClosedBecause::Fixed,
            };
        }
        self.answer_disputes(round, review.dispute_answers)?;
        review
            .reports
            .into_iter()
            .map(|report| self.add_report(round, report))
            .collect()
    }

    pub fn answer_disputes(
        &mut self,
        round: Round,
        answers: Vec<DisputeAnswer>,
    ) -> Result<(), FindingRefused> {
        for answer in answers {
            self.answer_dispute(round, answer)?;
        }
        if let Some((id, _)) = self
            .iter()
            .find(|(_, tracked)| tracked.stored.unanswered_dispute().is_some())
        {
            return Err(FindingRefused::DisputeUnanswered(id));
        }
        Ok(())
    }

    fn answer_dispute(
        &mut self,
        round: Round,
        answer: DisputeAnswer,
    ) -> Result<(), FindingRefused> {
        let id = answer.finding_id;
        let stored = self.open_finding(id)?;
        if stored.unanswered_dispute().is_none() {
            return Err(FindingRefused::NotDisputed(id));
        }
        match answer.verdict {
            DisputeVerdict::Withdraw => {
                stored.status = FindingStatus::Closed {
                    round,
                    because: ClosedBecause::ReviewerWithdrew,
                };
            }
            DisputeVerdict::Keep => {
                if let Some(dispute) = stored.disputes.last_mut() {
                    dispute.reply = ReviewerReply::KeptBlocker {
                        round,
                        reason: answer.reason.into_string(),
                    };
                }
            }
        }
        Ok(())
    }

    fn add_report(
        &mut self,
        round: Round,
        report: FindingReport,
    ) -> Result<FindingId, FindingRefused> {
        let same_problem = self.0.iter_mut().find(|(_, tracked)| {
            tracked.stored.is_open() && tracked.stored.report.is_same_problem(&report)
        });
        if let Some((id, tracked)) = same_problem {
            let blocked_before = tracked.stored.report.can_block();
            tracked.stored.report = tracked.stored.report.clone().merged_with(report);
            if !blocked_before && tracked.stored.report.can_block() {
                tracked.round = round;
            }
            return Ok(*id);
        }
        let id = self.next_id()?;
        let stored = StoredFinding {
            status: FindingStatus::Open,
            report,
            disputes: Vec::new(),
        };
        self.0.insert(id, TrackedFinding { round, stored });
        Ok(id)
    }

    fn next_id(&self) -> Result<FindingId, FindingRefused> {
        self.0
            .last_key_value()
            .map_or(Some(1), |(id, _)| id.number().checked_add(1))
            .and_then(FindingId::new)
            .ok_or(FindingRefused::TooMany)
    }

    fn open_finding(&mut self, id: FindingId) -> Result<&mut StoredFinding, FindingRefused> {
        let tracked = self.0.get_mut(&id).ok_or(FindingRefused::Unknown(id))?;
        if tracked.stored.is_open() {
            Ok(&mut tracked.stored)
        } else {
            Err(FindingRefused::NotOpen(id))
        }
    }
}
