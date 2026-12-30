use serde::{Deserialize, Serialize};

use crate::{HelperKind, Provider, RequiredText, Timestamp};

pub const DEFAULT_REVIEW_INTERVAL: u8 = 1;
pub const DEFAULT_IMMUNE_TURNS: u8 = 3;
pub const DEFAULT_MAX_NOTES_PER_UPDATE: u8 = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AdvisorLooks {
    #[default]
    AfterEveryStep,
    WhenTaskEnds,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AdvisorWatches {
    #[default]
    Chat,
    Builders,
    ChatAndBuilders,
}

impl AdvisorWatches {
    pub fn includes_chat(self) -> bool {
        self != AdvisorWatches::Builders
    }

    pub fn includes_builders(self) -> bool {
        self != AdvisorWatches::Chat
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AdvisorHelpers {
    #[default]
    None,
    Readers,
    Reviewers,
    ReadersAndReviewers,
}

impl AdvisorHelpers {
    pub fn includes_readers(self) -> bool {
        matches!(
            self,
            AdvisorHelpers::Readers | AdvisorHelpers::ReadersAndReviewers
        )
    }

    pub fn includes_reviewers(self) -> bool {
        matches!(
            self,
            AdvisorHelpers::Reviewers | AdvisorHelpers::ReadersAndReviewers
        )
    }

    pub fn with_readers(self, on: bool) -> Self {
        match (on, self.includes_reviewers()) {
            (true, true) => AdvisorHelpers::ReadersAndReviewers,
            (true, false) => AdvisorHelpers::Readers,
            (false, true) => AdvisorHelpers::Reviewers,
            (false, false) => AdvisorHelpers::None,
        }
    }

    pub fn with_reviewers(self, on: bool) -> Self {
        match (self.includes_readers(), on) {
            (true, true) => AdvisorHelpers::ReadersAndReviewers,
            (true, false) => AdvisorHelpers::Readers,
            (false, true) => AdvisorHelpers::Reviewers,
            (false, false) => AdvisorHelpers::None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdvisorSettings {
    pub is_on: bool,
    pub looks: AdvisorLooks,
    pub watches: AdvisorWatches,
    #[serde(default)]
    pub also_watches: AdvisorHelpers,
    #[serde(default = "default_review_interval")]
    pub review_interval: u8,
    #[serde(default = "default_continue_severity")]
    pub continue_severity: AdviceWeight,
    #[serde(default = "default_immune_turns")]
    pub immune_turns: u8,
    #[serde(default = "default_max_notes_per_update")]
    pub max_notes_per_update: u8,
}

fn default_review_interval() -> u8 {
    DEFAULT_REVIEW_INTERVAL
}

fn default_continue_severity() -> AdviceWeight {
    AdviceWeight::Concern
}

fn default_immune_turns() -> u8 {
    DEFAULT_IMMUNE_TURNS
}

fn default_max_notes_per_update() -> u8 {
    DEFAULT_MAX_NOTES_PER_UPDATE
}

impl Default for AdvisorSettings {
    fn default() -> Self {
        AdvisorSettings {
            is_on: false,
            looks: AdvisorLooks::default(),
            watches: AdvisorWatches::default(),
            also_watches: AdvisorHelpers::default(),
            review_interval: default_review_interval(),
            continue_severity: default_continue_severity(),
            immune_turns: default_immune_turns(),
            max_notes_per_update: default_max_notes_per_update(),
        }
    }
}

impl AdvisorSettings {
    pub fn watches_helper(self, kind: HelperKind) -> bool {
        match kind {
            HelperKind::Builder => self.watches.includes_builders(),
            HelperKind::Reader => self.also_watches.includes_readers(),
            HelperKind::Reviewer => self.also_watches.includes_reviewers(),
            HelperKind::Advisor => false,
        }
    }

    pub fn validate(self) -> Result<(), &'static str> {
        if !(1..=10).contains(&self.review_interval) {
            return Err("The advisor looks after every 1 to 10 steps.");
        }
        if self.immune_turns > 5 {
            return Err("The advisor rests for at most 5 steps after it speaks up.");
        }
        if !(1..=5).contains(&self.max_notes_per_update) {
            return Err("The advisor says 1 to 5 things at a time.");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AdviceWeight {
    Note,
    Concern,
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum AdvisorStatus {
    Watching {
        provider: Provider,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<RequiredText>,
    },
    CannotWatch {
        provider: Provider,
        why: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<Timestamp>,
    },
    Away,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetChatAdvisor {
    pub is_on: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatAdvisor {
    pub is_on: bool,
    pub status: AdvisorStatus,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn settings_saved_before_the_new_choices_get_their_defaults() {
        let saved = json!({ "isOn": true, "looks": "afterEveryStep", "watches": "chat" });
        let settings: AdvisorSettings = serde_json::from_value(saved).unwrap();
        assert_eq!(
            settings,
            AdvisorSettings {
                is_on: true,
                looks: AdvisorLooks::AfterEveryStep,
                watches: AdvisorWatches::Chat,
                also_watches: AdvisorHelpers::None,
                review_interval: 1,
                continue_severity: AdviceWeight::Concern,
                immune_turns: 3,
                max_notes_per_update: 4,
            }
        );
        assert_eq!(
            AdvisorSettings::default(),
            AdvisorSettings {
                is_on: false,
                ..settings
            }
        );
    }

    #[test]
    fn only_choices_within_their_bounds_are_valid() {
        let with = |review_interval, immune_turns, max_notes_per_update| AdvisorSettings {
            review_interval,
            immune_turns,
            max_notes_per_update,
            ..AdvisorSettings::default()
        };
        for valid in [with(1, 0, 1), with(10, 5, 5), AdvisorSettings::default()] {
            assert_eq!(valid.validate(), Ok(()), "{valid:?}");
        }
        for invalid in [
            with(0, 3, 4),
            with(11, 3, 4),
            with(1, 6, 4),
            with(1, 3, 0),
            with(1, 3, 6),
        ] {
            assert!(invalid.validate().is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn each_kind_of_helper_is_watched_only_when_chosen() {
        for watches in [
            AdvisorWatches::Chat,
            AdvisorWatches::Builders,
            AdvisorWatches::ChatAndBuilders,
        ] {
            for (readers, reviewers, also_watches) in [
                (false, false, AdvisorHelpers::None),
                (true, false, AdvisorHelpers::Readers),
                (false, true, AdvisorHelpers::Reviewers),
                (true, true, AdvisorHelpers::ReadersAndReviewers),
            ] {
                let settings = AdvisorSettings {
                    watches,
                    also_watches,
                    ..AdvisorSettings::default()
                };
                assert_eq!(
                    HelperKind::ALL.map(|kind| settings.watches_helper(kind)),
                    [readers, watches.includes_builders(), reviewers, false],
                    "{settings:?}"
                );
            }
        }
    }

    #[test]
    fn choosing_one_kind_of_helper_keeps_the_other() {
        for start in [
            AdvisorHelpers::None,
            AdvisorHelpers::Readers,
            AdvisorHelpers::Reviewers,
            AdvisorHelpers::ReadersAndReviewers,
        ] {
            for on in [false, true] {
                let readers = start.with_readers(on);
                assert_eq!(readers.includes_readers(), on);
                assert_eq!(readers.includes_reviewers(), start.includes_reviewers());
                let reviewers = start.with_reviewers(on);
                assert_eq!(reviewers.includes_reviewers(), on);
                assert_eq!(reviewers.includes_readers(), start.includes_readers());
            }
        }
    }
}
