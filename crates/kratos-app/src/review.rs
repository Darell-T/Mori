use std::collections::BTreeSet;

use gpui::SharedString;
use kratos_protocol::{
    AfterFinding, HelperId, Problem, ProblemPlace, Review, ReviewDecision, ReviewId, ReviewResult,
    ReviewStep, ThreadId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReviewAct {
    OpenOrClose,
    Tick(usize),
    FixTicked,
    LeaveAsIs,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Submission {
    Idle,
    Sending,
    Failed { problem: SharedString },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fold {
    AsItComes,
    Open,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fate {
    Ticked,
    Unticked,
    Listed,
    Sent,
    LeftUnchanged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FoundProblem {
    pub(crate) what: SharedString,
    pub(crate) place: Option<SharedString>,
    pub(crate) fate: Fate,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Below {
    Nothing,
    Reason(SharedString),
    Problems(Vec<FoundProblem>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReviewLine {
    pub(crate) who: &'static str,
    pub(crate) said: SharedString,
    pub(crate) below: Below,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShownReview {
    review: Review,
    left_out: BTreeSet<usize>,
    submission: Submission,
    fold: Fold,
}

impl ShownReview {
    pub(crate) fn new(review: Review) -> Self {
        Self {
            review,
            left_out: BTreeSet::new(),
            submission: Submission::Idle,
            fold: Fold::AsItComes,
        }
    }

    pub(crate) fn id(&self) -> &ReviewId {
        &self.review.id
    }

    pub(crate) fn round(&self) -> u8 {
        self.review.round
    }

    pub(crate) fn changed(&mut self, review: Review) {
        if self.review != review {
            *self = Self::new(review);
        }
    }

    pub(crate) fn submission_finished(&mut self) {
        self.submission = Submission::Idle;
    }

    pub(crate) fn reviewer(&self) -> Option<HelperId> {
        match &self.review.step {
            ReviewStep::Reviewing { reviewer } | ReviewStep::Reviewed { reviewer, .. } => {
                Some(helper_of(reviewer))
            }
            ReviewStep::StartsAfterTurn
            | ReviewStep::FileMissing { .. }
            | ReviewStep::CouldNotStart { .. } => None,
        }
    }

    pub(crate) fn missing_file(&self) -> Option<&str> {
        match &self.review.step {
            ReviewStep::FileMissing { file } => Some(file.as_str()),
            _ => None,
        }
    }

    pub(crate) fn is_being_fixed(&self) -> bool {
        matches!(self.found(), Some((_, AfterFinding::AgentFixes)))
    }

    pub(crate) fn waits_for_decision(&self) -> bool {
        matches!(
            self.found(),
            Some((_, AfterFinding::UserDecides | AfterFinding::RoundsRanOut))
        )
    }

    fn found(&self) -> Option<(&[Problem], &AfterFinding)> {
        match &self.review.step {
            ReviewStep::Reviewed {
                result: ReviewResult::Found { problems, next },
                ..
            } => Some((problems, next)),
            _ => None,
        }
    }

    pub(crate) fn line(&self) -> Option<ReviewLine> {
        let (who, said, below) = match &self.review.step {
            ReviewStep::StartsAfterTurn
            | ReviewStep::FileMissing { .. }
            | ReviewStep::Reviewing { .. } => return None,
            ReviewStep::CouldNotStart { why } => {
                ("Reviewer", "could not start".to_owned(), reason(why))
            }
            ReviewStep::Reviewed { result, .. } => self.result_words(result),
        };
        Some(ReviewLine {
            who,
            said: said.into(),
            below,
        })
    }

    fn result_words(&self, result: &ReviewResult) -> (&'static str, String, Below) {
        match result {
            ReviewResult::NothingFound => {
                ("Reviewer", "found nothing to fix".into(), Below::Nothing)
            }
            ReviewResult::Failed { why } => ("Reviewer", "could not finish".into(), reason(why)),
            ReviewResult::Stopped => ("Reviewer", "was stopped".into(), Below::Nothing),
            ReviewResult::Found { problems, next } => {
                let (who, said) = found_words(problems.len(), next, self.round());
                (who, said, Below::Problems(self.problems(problems, next)))
            }
        }
    }

    fn problems(&self, problems: &[Problem], next: &AfterFinding) -> Vec<FoundProblem> {
        let shown = problems
            .iter()
            .enumerate()
            .map(|(at, problem)| FoundProblem {
                what: problem.what.clone().into(),
                place: problem.place.as_ref().map(place_words),
                fate: self.fate(at, next),
            });
        shown.collect()
    }

    fn fate(&self, at: usize, next: &AfterFinding) -> Fate {
        match next {
            AfterFinding::UserDecides | AfterFinding::RoundsRanOut
                if self.left_out.contains(&at) =>
            {
                Fate::Unticked
            }
            AfterFinding::UserDecides | AfterFinding::RoundsRanOut => Fate::Ticked,
            AfterFinding::AgentFixes => Fate::Listed,
            AfterFinding::SentToAgent { picked } if picked.contains(&at) => Fate::Sent,
            AfterFinding::SentToAgent { .. } | AfterFinding::LeftAsIs => Fate::LeftUnchanged,
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        match self.fold {
            Fold::AsItComes => self.waits_for_decision(),
            Fold::Open => true,
            Fold::Closed => false,
        }
    }

    pub(crate) fn open_or_close(&mut self) {
        self.fold = if self.is_open() {
            Fold::Closed
        } else {
            Fold::Open
        };
    }

    pub(crate) fn tick(&mut self, at: usize) {
        if !self.left_out.remove(&at) {
            self.left_out.insert(at);
        }
    }

    pub(crate) fn picked(&self) -> Vec<usize> {
        let count = self.found().map_or(0, |(problems, _)| problems.len());
        (0..count)
            .filter(|at| !self.left_out.contains(at))
            .collect()
    }

    pub(crate) fn decide(&mut self, act: ReviewAct) -> Option<ReviewDecision> {
        if self.is_sending() || !self.waits_for_decision() {
            return None;
        }
        let decision = match act {
            ReviewAct::FixTicked => {
                let picked = self.picked();
                (!picked.is_empty()).then_some(ReviewDecision::FixProblems { picked })
            }
            ReviewAct::LeaveAsIs => Some(ReviewDecision::LeaveAsIs),
            ReviewAct::OpenOrClose | ReviewAct::Tick(_) => None,
        }?;
        self.submission = Submission::Sending;
        Some(decision)
    }

    pub(crate) fn start_after_all(&mut self) -> bool {
        let can_start = self.missing_file().is_some() && !self.is_sending();
        if can_start {
            self.submission = Submission::Sending;
        }
        can_start
    }

    pub(crate) fn submission_failed(&mut self, problem: SharedString) {
        self.submission = Submission::Failed { problem };
    }

    pub(crate) fn is_sending(&self) -> bool {
        self.submission == Submission::Sending
    }

    pub(crate) fn why_not_submitted(&self) -> Option<&SharedString> {
        match &self.submission {
            Submission::Failed { problem } => Some(problem),
            Submission::Idle | Submission::Sending => None,
        }
    }
}

pub(crate) fn helper_of(reviewer: &ThreadId) -> HelperId {
    HelperId::new(reviewer.as_str().to_owned())
}

fn reason(why: &str) -> Below {
    Below::Reason(why.to_owned().into())
}

pub(crate) fn problems_words(count: usize) -> String {
    match count {
        1 => "1 problem".to_owned(),
        _ => format!("{count} problems"),
    }
}

fn found_words(count: usize, next: &AfterFinding, round: u8) -> (&'static str, String) {
    let problems = problems_words(count);
    match next {
        AfterFinding::UserDecides | AfterFinding::AgentFixes => {
            ("Reviewer", format!("found {problems}"))
        }
        AfterFinding::RoundsRanOut => (
            "Reviewer",
            format!("reached the {round}-round limit. {problems} left"),
        ),
        AfterFinding::SentToAgent { .. } => ("Review", "· Sent to the agent".to_owned()),
        AfterFinding::LeftAsIs => ("Review", "· Left unchanged".to_owned()),
    }
}

fn place_words(place: &ProblemPlace) -> SharedString {
    match place.line {
        Some(line) => format!("{}:{line}", place.file).into(),
        None => place.file.clone().into(),
    }
}

#[cfg(test)]
pub(crate) mod samples {
    use super::*;

    pub(crate) fn problem(what: &str, file: &str, line: u32) -> Problem {
        Problem {
            what: what.into(),
            place: Some(ProblemPlace {
                file: file.into(),
                line: Some(line),
            }),
        }
    }

    pub(crate) fn two_problems() -> Vec<Problem> {
        vec![
            problem(
                "The app saves the width but never reads it when it opens.",
                "src/sidebar.rs",
                42,
            ),
            problem(
                "Below 300 pixels, the sidebar shrinks to zero and cannot be reopened.",
                "src/sidebar.rs",
                18,
            ),
        ]
    }

    pub(crate) fn review(round: u8, step: ReviewStep) -> Review {
        Review {
            id: ReviewId::new(format!("review-{round}")),
            work_of: ThreadId::new("t".into()),
            round,
            note: None,
            step,
        }
    }

    pub(crate) fn reviewed(round: u8, result: ReviewResult) -> Review {
        let reviewer = ThreadId::new("rev".into());
        review(round, ReviewStep::Reviewed { reviewer, result })
    }

    pub(crate) fn found(round: u8, next: AfterFinding) -> Review {
        let problems = two_problems();
        reviewed(round, ReviewResult::Found { problems, next })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        samples::{found, review, reviewed},
        *,
    };

    fn words(review: Review) -> Option<String> {
        let line = ShownReview::new(review).line()?;
        Some(format!("{} {}", line.who, line.said))
    }

    fn fates(review: &ShownReview) -> Vec<Fate> {
        match review.line().expect("a line").below {
            Below::Problems(problems) => problems.iter().map(|problem| problem.fate).collect(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_line_says_what_the_reviewer_did() {
        let failed = ReviewResult::Failed {
            why: "Lost the connection".into(),
        };
        for (review, wanted) in [
            (
                found(1, AfterFinding::UserDecides),
                "Reviewer found 2 problems",
            ),
            (
                found(1, AfterFinding::AgentFixes),
                "Reviewer found 2 problems",
            ),
            (
                found(2, AfterFinding::RoundsRanOut),
                "Reviewer reached the 2-round limit. 2 problems left",
            ),
            (
                found(1, AfterFinding::SentToAgent { picked: vec![0] }),
                "Review · Sent to the agent",
            ),
            (found(1, AfterFinding::LeftAsIs), "Review · Left unchanged"),
            (
                reviewed(1, ReviewResult::NothingFound),
                "Reviewer found nothing to fix",
            ),
            (reviewed(1, failed), "Reviewer could not finish"),
            (reviewed(1, ReviewResult::Stopped), "Reviewer was stopped"),
        ] {
            assert_eq!(words(review).as_deref(), Some(wanted));
        }
    }

    #[test]
    fn a_review_that_has_not_ended_has_no_line() {
        let file = kratos_protocol::RequiredText::new("REVIEW.md").expect("a file");
        let waiting = review(1, ReviewStep::FileMissing { file });
        assert_eq!(
            ShownReview::new(waiting.clone()).missing_file(),
            Some("REVIEW.md")
        );
        assert_eq!(words(waiting), None);
        assert_eq!(words(review(1, ReviewStep::StartsAfterTurn)), None);
    }

    #[test]
    fn only_ticked_problems_are_sent_and_none_sends_nothing() {
        let mut shown = ShownReview::new(found(1, AfterFinding::UserDecides));
        assert!(shown.is_open());
        shown.tick(0);
        assert_eq!(fates(&shown), [Fate::Unticked, Fate::Ticked]);
        shown.tick(1);
        assert_eq!(shown.decide(ReviewAct::FixTicked), None);
        shown.tick(1);
        assert_eq!(
            shown.decide(ReviewAct::FixTicked),
            Some(ReviewDecision::FixProblems { picked: vec![1] })
        );
        assert_eq!(shown.decide(ReviewAct::LeaveAsIs), None, "it was sent once");
        shown.submission_failed("The engine is off".into());
        assert_eq!(
            shown.decide(ReviewAct::LeaveAsIs),
            Some(ReviewDecision::LeaveAsIs)
        );
    }

    #[test]
    fn hearing_the_same_review_again_changes_nothing() {
        let same = || found(1, AfterFinding::UserDecides);
        let mut shown = ShownReview::new(same());
        shown.tick(0);
        shown.decide(ReviewAct::FixTicked).expect("a decision");
        shown.changed(same());
        assert!(shown.is_sending());
        shown.submission_finished();
        assert!(!shown.is_sending());
        assert_eq!(fates(&shown), [Fate::Unticked, Fate::Ticked]);
    }

    #[test]
    fn a_decided_review_closes_and_remembers_what_was_sent_and_left() {
        let mut shown = ShownReview::new(found(1, AfterFinding::UserDecides));
        shown.changed(found(1, AfterFinding::SentToAgent { picked: vec![1] }));
        assert!(!shown.is_open());
        assert_eq!(fates(&shown), [Fate::LeftUnchanged, Fate::Sent]);
        assert_eq!(shown.decide(ReviewAct::FixTicked), None);
        shown.open_or_close();
        assert!(shown.is_open());
    }
}
