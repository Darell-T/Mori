use kratos_protocol::{ContextLimit, ContextReport};

use crate::compacted::short_tokens;

const FEWEST: i64 = 100_000;
const STEP: i64 = 10_000;

const WIDEST_HEAD_START: i64 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MarkSource {
    NoSetting,
    AgentTells {
        without_limit: Option<i64>,
        head_start: i64,
    },
    AgentNeverTells,
}

impl MarkSource {
    pub(crate) fn learn(self, report: &ContextReport, own_limit: Option<i64>) -> Self {
        match report {
            ContextReport::NotReported => Self::AgentNeverTells,
            ContextReport::Reported {
                compacts_at_tokens: None,
                ..
            } => Self::NoSetting,
            ContextReport::Reported {
                window_tokens,
                compacts_at_tokens: Some(at),
                ..
            } => self.told(*at, *window_tokens, own_limit),
        }
    }

    fn told(self, at: i64, window: i64, own_limit: Option<i64>) -> Self {
        let (known, learned) = match self {
            Self::AgentTells {
                without_limit,
                head_start,
            } => (without_limit, head_start),
            Self::NoSetting | Self::AgentNeverTells => (None, 0),
        };
        let gap = limit_within(window, own_limit) - at;
        let is_head_start = (0..=window / WIDEST_HEAD_START).contains(&gap);
        Self::AgentTells {
            without_limit: own_limit.map_or(Some(at), |_| known),
            head_start: if is_head_start { gap } else { learned },
        }
    }

    pub(crate) fn mark(self, window: i64, own_limit: Option<i64>) -> Option<Mark> {
        let (head_start, unlimited) = match self {
            Self::NoSetting => return None,
            Self::AgentNeverTells => (0, Place::NotChosen),
            Self::AgentTells {
                without_limit,
                head_start,
            } => (
                head_start,
                without_limit.map_or(Place::NotChosen, Place::At),
            ),
        };
        let place = own_limit.map_or(unlimited, |limit| {
            Place::At(limit_within(window, Some(limit)) - head_start)
        });
        Some(Mark {
            place,
            most: window - head_start,
            head_start,
        })
    }
}

fn limit_within(window: i64, own_limit: Option<i64>) -> i64 {
    own_limit.unwrap_or(window).min(window)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    NotChosen,
    At(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mark {
    place: Place,
    most: i64,
    head_start: i64,
}

impl Mark {
    pub(crate) fn tokens(self) -> i64 {
        match self.place {
            Place::NotChosen => self.most,
            Place::At(tokens) => tokens,
        }
    }

    pub(crate) fn at(self, tokens: i64) -> Self {
        let step = (tokens as f64 / STEP as f64).round() as i64 * STEP;
        Self {
            place: Place::At(step.min(self.most).max(FEWEST.min(self.most))),
            ..self
        }
    }

    pub(crate) fn a_step(self, toward: Toward) -> Self {
        self.at(self.tokens()
            + match toward {
                Toward::Fewer => -STEP,
                Toward::More => STEP,
            })
    }

    pub(crate) fn limit(self) -> Option<ContextLimit> {
        ContextLimit::from_stored(self.tokens() + self.head_start)
    }

    pub(crate) fn words(self) -> String {
        match self.place {
            Place::NotChosen => "Drag the mark to set where this chat compacts".to_owned(),
            Place::At(tokens) => format!("Compacts by itself at {}", short_tokens(tokens)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Toward {
    Fewer,
    More,
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: i64 = 1_000_000;

    fn told(at: Option<i64>) -> ContextReport {
        ContextReport::Reported {
            used_tokens: 1,
            window_tokens: WINDOW,
            compacts_at_tokens: at,
            parts: Vec::new(),
        }
    }

    fn mark(report: &ContextReport, own: Option<i64>) -> Option<Mark> {
        MarkSource::NoSetting.learn(report, own).mark(WINDOW, own)
    }

    #[test]
    fn the_mark_stands_where_the_agent_says_it_compacts() {
        let mark = mark(&told(Some(967_000)), None).unwrap();
        assert_eq!(mark.tokens(), 967_000);
        assert_eq!(mark.words(), "Compacts by itself at 967k");
    }

    #[test]
    fn a_moved_mark_allows_for_how_early_the_agent_compacts() {
        let source = MarkSource::NoSetting.learn(&told(Some(967_000)), None);
        let moved = source.mark(WINDOW, None).unwrap().at(403_000);
        assert_eq!(moved.tokens(), 400_000);
        let limit = i64::from(moved.limit().unwrap());
        assert_eq!(limit, 433_000);
        assert_eq!(source.mark(WINDOW, Some(limit)).unwrap(), moved);
    }

    #[test]
    fn a_limit_you_set_in_the_agent_itself_is_not_taken_for_its_head_start() {
        let mark = mark(&told(Some(400_000)), None).unwrap();
        assert_eq!(mark.tokens(), 400_000);
        assert_eq!(mark.at(300_000).limit(), ContextLimit::from_stored(300_000));
        assert_eq!(mark.at(800_000).tokens(), 800_000);
    }

    #[test]
    fn a_report_from_before_the_mark_moved_does_not_shift_it() {
        let source = MarkSource::NoSetting
            .learn(&told(Some(967_000)), None)
            .learn(&told(Some(967_000)), Some(433_000));
        assert_eq!(
            source.mark(WINDOW, Some(433_000)).unwrap().tokens(),
            400_000
        );
        assert_eq!(source.mark(WINDOW, None).unwrap().tokens(), 967_000);
    }

    #[test]
    fn the_mark_stays_between_what_the_agent_takes_and_its_window() {
        let mark = mark(&told(Some(967_000)), None).unwrap();
        assert_eq!(mark.at(3_000).tokens(), 100_000);
        assert_eq!(mark.at(2_000_000).tokens(), 967_000);
        assert_eq!(mark.at(400_000).a_step(Toward::Fewer).tokens(), 390_000);
        assert_eq!(mark.a_step(Toward::More).tokens(), 967_000);
    }

    #[test]
    fn an_agent_that_never_says_shows_only_what_you_chose() {
        let quiet = ContextReport::NotReported;
        assert!(
            mark(&quiet, None)
                .unwrap()
                .words()
                .starts_with("Drag the mark")
        );
        assert_eq!(
            mark(&quiet, Some(400_000)).unwrap().words(),
            "Compacts by itself at 400k"
        );
    }

    #[test]
    fn an_agent_that_does_not_compact_by_itself_has_no_mark() {
        assert_eq!(mark(&told(None), None), None);
    }
}
