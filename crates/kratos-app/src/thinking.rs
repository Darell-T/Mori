use std::time::{Duration, Instant, SystemTime};

use gpui::SharedString;

use crate::motion;

const WORDS: &str = "Thinking";
const WORTH_A_LINE: Duration = Duration::from_secs(2);
const LATE: f32 = 0.22;
const APPEARS: f32 = 0.26;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Thought {
    GoingOn { since: SystemTime },
    Took(Duration),
    Missed,
}

impl Thought {
    pub(crate) fn began(&mut self, at: SystemTime) {
        if let Self::GoingOn { since } = self {
            *since = at;
        }
    }

    pub(crate) fn ended(&mut self, at: SystemTime) {
        if let Self::GoingOn { since } = *self {
            *self = Self::Took(at.duration_since(since).unwrap_or_default());
        }
    }

    pub(crate) fn missed(&mut self) {
        if matches!(self, Self::GoingOn { .. }) {
            *self = Self::Missed;
        }
    }

    pub(crate) fn recorded(&mut self, milliseconds: u64) {
        if milliseconds > 0 {
            *self = Self::Took(Duration::from_millis(milliseconds));
        }
    }

    pub(crate) fn worth_a_line(self) -> Option<Duration> {
        match self {
            Self::Took(took) if took >= WORTH_A_LINE => Some(took),
            Self::GoingOn { .. } | Self::Took(_) | Self::Missed => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Thinking {
    pub(crate) words: SharedString,
    pub(crate) thought: Thought,
    shown_since: Instant,
}

impl Thinking {
    pub(crate) fn starting() -> Self {
        Self {
            words: WORDS.into(),
            thought: Thought::GoingOn {
                since: SystemTime::now(),
            },
            shown_since: motion::instant(),
        }
    }

    pub(crate) fn again(&mut self) {
        self.words = WORDS.into();
        self.shown_since = motion::instant();
    }

    pub(crate) fn about(&mut self, heading: Option<SharedString>) {
        self.words = heading.unwrap_or_else(|| WORDS.into());
    }

    pub(crate) fn appeared(&self) -> f32 {
        let shown = motion::instant().saturating_duration_since(self.shown_since);
        let share = ((shown.as_secs_f32() - LATE) / APPEARS).clamp(0., 1.);
        share * share * (3. - 2. * share)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(milliseconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_millis(milliseconds)
    }

    #[test]
    fn only_a_think_of_two_seconds_is_worth_a_line() {
        for (took, line) in [
            (0, None),
            (1_999, None),
            (2_000, Some(2)),
            (65_400, Some(65)),
        ] {
            let mut thought = Thought::GoingOn { since: at(0) };
            thought.began(at(10_000));
            assert_eq!(thought.worth_a_line(), None, "it still thinks");
            thought.ended(at(10_000 + took));
            thought.ended(at(90_000));
            let said = thought.worth_a_line().map(|took| took.as_secs());
            assert_eq!(said, line, "{took} ms");
        }
    }

    #[test]
    fn what_was_written_down_counts_and_an_unknown_think_says_nothing() {
        let mut thought = Thought::GoingOn { since: at(0) };
        thought.missed();
        thought.ended(at(60_000));
        assert_eq!(thought.worth_a_line(), None);
        thought.recorded(0);
        assert_eq!(thought.worth_a_line(), None);
        thought.recorded(4_200);
        assert_eq!(thought.worth_a_line(), Some(Duration::from_millis(4_200)));
    }
}
