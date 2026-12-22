use std::collections::BTreeSet;

use kratos_protocol::crews::{BreakerTrip, FindingId, Round, StopRule};

use crate::findings::{Findings, TrackedFinding};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoundFindings {
    pub open_blockers: BTreeSet<FindingId>,
    pub disputed_instead_of_fixed: BTreeSet<FindingId>,
}

impl RoundFindings {
    pub fn history(findings: &Findings, last: Round) -> Vec<RoundFindings> {
        (Round::FIRST.get()..=last.get())
            .filter_map(Round::new)
            .map(|round| RoundFindings::after(findings, round))
            .collect()
    }

    fn after(findings: &Findings, round: Round) -> RoundFindings {
        let ids = |wanted: &dyn Fn(&TrackedFinding) -> bool| {
            findings
                .iter()
                .filter(|(_, tracked)| wanted(tracked))
                .map(|(id, _)| id)
                .collect()
        };
        RoundFindings {
            open_blockers: ids(&|tracked| {
                tracked.round <= round
                    && tracked.stored.report.can_block()
                    && tracked.stored.was_open_after(round)
            }),
            disputed_instead_of_fixed: ids(&|tracked| {
                let mut disputes = tracked.stored.disputes.iter();
                disputes.any(|dispute| dispute.replaced_the_fix_in(round))
            }),
        }
    }

    fn failed_fixes(&self, before: &RoundFindings) -> BTreeSet<FindingId> {
        before
            .open_blockers
            .intersection(&self.open_blockers)
            .filter(|id| !self.disputed_instead_of_fixed.contains(id))
            .copied()
            .collect()
    }

    fn tried_fixes(&self, before: &RoundFindings) -> BTreeSet<FindingId> {
        before
            .open_blockers
            .difference(&self.disputed_instead_of_fixed)
            .copied()
            .collect()
    }
}

pub fn breaker(rules: &BTreeSet<StopRule>, rounds: &[RoundFindings]) -> Option<BreakerTrip> {
    let [earlier @ .., before, now] = rounds else {
        return None;
    };
    let still_open = now.failed_fixes(before);
    let survived_two = earlier
        .last()
        .is_some_and(|earliest| !still_open.is_disjoint(&before.failed_fixes(earliest)));
    let more_blockers =
        !before.open_blockers.is_empty() && now.open_blockers.len() > before.open_blockers.len();
    let none_resolved = !still_open.is_empty() && still_open == now.tried_fixes(before);
    [
        (
            survived_two,
            StopRule::BlockerSurvivedTwoRounds,
            BreakerTrip::BlockerSurvivedTwoRounds,
        ),
        (
            more_blockers,
            StopRule::BlockersIncreased,
            BreakerTrip::BlockersIncreased,
        ),
        (
            none_resolved,
            StopRule::NoBlockerResolved,
            BreakerTrip::NoBlockerResolved,
        ),
    ]
    .into_iter()
    .find(|(happened, rule, _)| *happened && rules.contains(rule))
    .map(|(_, _, trip)| trip)
}
