use std::time::{Duration, SystemTime};

use gpui::SharedString;

const WORDS: &str = "Thinking";
const WORTH_A_LINE: Duration = Duration::from_secs(2);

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Heading {
    Unknown,
    Since(SystemTime),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PastThought {
    pub(crate) words: SharedString,
    pub(crate) took: Duration,
}

#[derive(Clone, Debug)]
pub(crate) struct Thinking {
    pub(crate) words: SharedString,
    pub(crate) thought: Thought,
    heading: Heading,
}

impl Thinking {
    pub(crate) fn starting() -> Self {
        Self {
            words: WORDS.into(),
            thought: Thought::GoingOn {
                since: SystemTime::now(),
            },
            heading: Heading::Unknown,
        }
    }

    pub(crate) fn again(&mut self) {
        self.words = WORDS.into();
        self.heading = Heading::Unknown;
    }

    pub(crate) fn about(&mut self, heading: Option<SharedString>, at: SystemTime) {
        let Some(words) = heading else {
            self.again();
            return;
        };
        if self.heading == Heading::Unknown || self.words != words {
            self.heading = Heading::Since(at);
        }
        self.words = words;
    }

    pub(crate) fn past(
        &mut self,
        heading: Option<&SharedString>,
        at: SystemTime,
    ) -> Option<PastThought> {
        let Heading::Since(since) = self.heading else {
            return None;
        };
        if heading == Some(&self.words) {
            return None;
        }
        self.heading = Heading::Unknown;
        Some(PastThought {
            words: self.words.clone(),
            took: at.duration_since(since).unwrap_or_default(),
        })
    }

    pub(crate) fn is_named(&self) -> bool {
        self.words != WORDS
    }

    pub(crate) fn since(&self) -> Option<SystemTime> {
        match (self.heading, self.thought) {
            (Heading::Since(since), _) | (Heading::Unknown, Thought::GoingOn { since }) => {
                Some(since)
            }
            (Heading::Unknown, Thought::Took(_) | Thought::Missed) => None,
        }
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

    #[test]
    fn a_named_thought_is_kept_once_the_agent_moves_on() {
        let mut thinking = Thinking::starting();
        assert_eq!(thinking.past(None, at(1_000)), None, "it has no name");
        let heading: SharedString = "Comparing the two".into();
        thinking.about(Some(heading.clone()), at(1_000));
        thinking.about(Some(heading.clone()), at(2_000));
        assert_eq!(thinking.past(Some(&heading), at(2_500)), None);
        let past = PastThought {
            words: heading,
            took: Duration::from_secs(2),
        };
        assert_eq!(thinking.past(None, at(3_000)), Some(past));
        assert_eq!(thinking.past(None, at(9_000)), None, "it is kept once");
    }
}
