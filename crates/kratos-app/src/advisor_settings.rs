use gpui::{
    AnyElement, Div, InteractiveElement as _, IntoElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use kratos_protocol::{
    AdviceWeight, AdvisorHelpers, AdvisorLooks, AdvisorSettings, AdvisorWatches,
};

use crate::{
    helper_models::RunsOn,
    kept::Kept,
    settings_page::{Change, OnChange, on_pick, option_button, row, segmented},
    theme,
    ui::Fold,
    unfolding_row::UnfoldingRow,
};

const STEPS_BETWEEN_LOOKS: [u8; 5] = [1, 2, 3, 5, 10];
const QUIET_TURNS: [u8; 5] = [0, 1, 2, 3, 5];
const MOST_NOTES: [u8; 5] = [1, 2, 3, 4, 5];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Looks {
    Never,
    At(AdvisorLooks),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdvisorChange {
    OpenOrClose,
    Looks(Looks),
    Watches(AdvisorWatches),
    AlsoWatches(AdvisorHelpers),
    ReviewInterval(u8),
    ContinueSeverity(AdviceWeight),
    ImmuneTurns(u8),
    MaxNotesPerUpdate(u8),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AdvisorChoices {
    pub(crate) kept: Kept<AdvisorSettings>,
    fold: Fold,
}

impl AdvisorChoices {
    pub(crate) fn open_or_close(&mut self) {
        self.fold = self.fold.other();
    }

    pub(crate) fn problem(&self) -> Option<&SharedString> {
        self.kept.problem()
    }

    pub(crate) fn looks(&self) -> AdvisorLooks {
        self.kept
            .saved()
            .map(|saved| saved.looks)
            .unwrap_or_default()
    }

    pub(crate) fn wanted(&self, change: AdvisorChange) -> Option<AdvisorSettings> {
        let saved = *self.kept.saved()?;
        let wanted = match change {
            AdvisorChange::OpenOrClose => saved,
            AdvisorChange::Looks(Looks::Never) => AdvisorSettings {
                is_on: false,
                ..saved
            },
            AdvisorChange::Looks(Looks::At(looks)) => AdvisorSettings {
                is_on: true,
                looks,
                ..saved
            },
            AdvisorChange::Watches(watches) => AdvisorSettings { watches, ..saved },
            AdvisorChange::AlsoWatches(also_watches) => AdvisorSettings {
                also_watches,
                ..saved
            },
            AdvisorChange::ReviewInterval(review_interval) => AdvisorSettings {
                review_interval,
                ..saved
            },
            AdvisorChange::ContinueSeverity(continue_severity) => AdvisorSettings {
                continue_severity,
                ..saved
            },
            AdvisorChange::ImmuneTurns(immune_turns) => AdvisorSettings {
                immune_turns,
                ..saved
            },
            AdvisorChange::MaxNotesPerUpdate(max_notes_per_update) => AdvisorSettings {
                max_notes_per_update,
                ..saved
            },
        };
        (wanted != saved).then_some(wanted)
    }
}

fn after_a_click_on_chat(watches: AdvisorWatches) -> AdvisorWatches {
    match watches {
        AdvisorWatches::Builders => AdvisorWatches::ChatAndBuilders,
        AdvisorWatches::ChatAndBuilders => AdvisorWatches::Builders,
        AdvisorWatches::Chat => AdvisorWatches::Chat,
    }
}

fn after_a_click_on_builders(watches: AdvisorWatches) -> AdvisorWatches {
    match watches {
        AdvisorWatches::Chat => AdvisorWatches::ChatAndBuilders,
        AdvisorWatches::ChatAndBuilders => AdvisorWatches::Chat,
        AdvisorWatches::Builders => AdvisorWatches::Builders,
    }
}

pub(crate) fn advisor_row(
    advisor: &AdvisorChoices,
    runs_on: RunsOn,
    on_change: &OnChange,
) -> Option<AnyElement> {
    let saved = *advisor.kept.saved()?;
    let summary = if saved.is_on {
        runs_on.summary
    } else {
        "Off".into_any_element()
    };
    let mut rows = vec![when_row(saved, on_change)];
    if saved.is_on {
        rows.push(row("Runs on", "", runs_on.choices));
        rows.extend(watching_rows(saved, on_change));
    }
    let unfolding = UnfoldingRow {
        name: "advisor",
        title: "Advisor",
        detail: "Watches while the agent works and speaks up early.",
        summary,
        fold: advisor.fold,
        rows,
    };
    Some(unfolding.draw(on_pick(
        on_change,
        Change::Advisor(AdvisorChange::OpenOrClose),
    )))
}

fn when_row(saved: AdvisorSettings, on_change: &OnChange) -> AnyElement {
    let looks = if saved.is_on {
        Looks::At(saved.looks)
    } else {
        Looks::Never
    };
    let detail = match looks {
        Looks::At(AdvisorLooks::AfterEveryStep) => "This uses the most of your plan.",
        Looks::At(AdvisorLooks::WhenTaskEnds) | Looks::Never => "",
    };
    let choices = [
        (Looks::Never, "Off", "advisor-off"),
        (
            Looks::At(AdvisorLooks::WhenTaskEnds),
            "When a task ends",
            "advisor-task-ends",
        ),
        (
            Looks::At(AdvisorLooks::AfterEveryStep),
            "After every step",
            "advisor-every-step",
        ),
    ]
    .map(|(choice, words, name)| {
        option_button((name, 0), choice == looks, div().child(words))
            .debug_selector(|| name.to_owned())
            .on_click(on_pick(
                on_change,
                Change::Advisor(AdvisorChange::Looks(choice)),
            ))
            .into_any_element()
    });
    row("When it looks", detail, segmented(choices))
}

fn watching_rows(saved: AdvisorSettings, on_change: &OnChange) -> Vec<AnyElement> {
    let mut rows = vec![who_row(saved, on_change)];
    if saved.looks == AdvisorLooks::AfterEveryStep {
        let steps = numbers(
            ("advisor-interval", STEPS_BETWEEN_LOOKS),
            saved.review_interval,
            AdvisorChange::ReviewInterval,
            on_change,
        );
        rows.push(row("How often", "Steps between looks.", steps));
    }
    rows.push(restart_row(saved.continue_severity, on_change));
    let quiet = numbers(
        ("advisor-quiet", QUIET_TURNS),
        saved.immune_turns,
        AdvisorChange::ImmuneTurns,
        on_change,
    );
    rows.push(row(
        "Quiet after advice",
        "Steps the agent gets before it speaks up again.",
        quiet,
    ));
    let notes = numbers(
        ("advisor-notes", MOST_NOTES),
        saved.max_notes_per_update,
        AdvisorChange::MaxNotesPerUpdate,
        on_change,
    );
    rows.push(row(
        "Notes per look",
        "The most it says in one look.",
        notes,
    ));
    rows.push(rules_row());
    rows
}

fn who_row(saved: AdvisorSettings, on_change: &OnChange) -> AnyElement {
    let AdvisorSettings {
        watches,
        also_watches,
        ..
    } = saved;
    let (readers, reviewers) = (
        also_watches.includes_readers(),
        also_watches.includes_reviewers(),
    );
    let choices = [
        (
            "Chat",
            "advisor-watches-chat",
            watches.includes_chat(),
            AdvisorChange::Watches(after_a_click_on_chat(watches)),
        ),
        (
            "Builders",
            "advisor-watches-builders",
            watches.includes_builders(),
            AdvisorChange::Watches(after_a_click_on_builders(watches)),
        ),
        (
            "Readers",
            "advisor-watches-readers",
            readers,
            AdvisorChange::AlsoWatches(also_watches.with_readers(!readers)),
        ),
        (
            "Reviewers",
            "advisor-watches-reviewers",
            reviewers,
            AdvisorChange::AlsoWatches(also_watches.with_reviewers(!reviewers)),
        ),
    ]
    .map(|(words, name, is_watched, change)| {
        option_button((name, 0), is_watched, div().child(words))
            .debug_selector(|| name.to_owned())
            .on_click(on_pick(on_change, Change::Advisor(change)))
            .into_any_element()
    });
    row("Watches", "", segmented(choices))
}

fn restart_row(saved: AdviceWeight, on_change: &OnChange) -> AnyElement {
    let choices = [
        (AdviceWeight::Note, "Note", "advisor-restart-note"),
        (AdviceWeight::Concern, "Concern", "advisor-restart-concern"),
        (AdviceWeight::Stop, "Stop", "advisor-restart-stop"),
    ]
    .map(|(weight, words, name)| {
        option_button((name, 0), weight == saved, div().child(words))
            .debug_selector(|| name.to_owned())
            .on_click(on_pick(
                on_change,
                Change::Advisor(AdvisorChange::ContinueSeverity(weight)),
            ))
            .into_any_element()
    });
    row(
        "Restart on",
        "The mildest advice that restarts a finished agent.",
        segmented(choices),
    )
}

fn numbers(
    (name, choices): (&'static str, [u8; 5]),
    saved: u8,
    change: fn(u8) -> AdvisorChange,
    on_change: &OnChange,
) -> Div {
    segmented(choices.map(|number| {
        option_button(
            (name, usize::from(number)),
            number == saved,
            div().child(number.to_string()),
        )
        .debug_selector(|| format!("{name}-{number}"))
        .on_click(on_pick(on_change, Change::Advisor(change(number))))
        .into_any_element()
    }))
}

fn rules_row() -> AnyElement {
    row(
        "Rules file",
        "Loaded from your project, .mori/BABYSITTER.md, or your Kratos folder.",
        div()
            .debug_selector(|| "advisor-rules-file".to_owned())
            .font_family(theme::MONO_FONT)
            .text_size(px(12.5))
            .text_color(theme::text_muted())
            .child("BABYSITTER.md"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_always_watches_someone() {
        for start in [
            AdvisorWatches::Chat,
            AdvisorWatches::Builders,
            AdvisorWatches::ChatAndBuilders,
        ] {
            for after in [
                after_a_click_on_chat(start),
                after_a_click_on_builders(start),
            ] {
                assert!(after.includes_chat() || after.includes_builders());
            }
        }
        assert_eq!(
            after_a_click_on_builders(AdvisorWatches::Chat),
            AdvisorWatches::ChatAndBuilders
        );
        assert_eq!(
            after_a_click_on_chat(AdvisorWatches::ChatAndBuilders),
            AdvisorWatches::Builders
        );
    }

    #[test]
    fn turning_it_off_keeps_the_other_choices() {
        let on = AdvisorSettings {
            is_on: true,
            looks: AdvisorLooks::WhenTaskEnds,
            watches: AdvisorWatches::Builders,
            ..AdvisorSettings::default()
        };
        let mut advisor = AdvisorChoices::default();
        let off = AdvisorChange::Looks(Looks::Never);
        assert_eq!(advisor.wanted(off), None, "nothing was read yet");
        advisor.kept = Kept::Read(on);
        assert_eq!(
            advisor.wanted(off),
            Some(AdvisorSettings { is_on: false, ..on })
        );
        let same = AdvisorChange::Looks(Looks::At(AdvisorLooks::WhenTaskEnds));
        assert_eq!(advisor.wanted(same), None);
    }

    #[test]
    fn each_choice_changes_only_its_own_setting() {
        let on = AdvisorSettings {
            is_on: true,
            looks: AdvisorLooks::AfterEveryStep,
            watches: AdvisorWatches::Chat,
            also_watches: AdvisorHelpers::None,
            review_interval: 1,
            continue_severity: AdviceWeight::Concern,
            immune_turns: 3,
            max_notes_per_update: 1,
        };
        let advisor = AdvisorChoices {
            kept: Kept::Read(on),
            ..AdvisorChoices::default()
        };
        let both = AdvisorHelpers::None.with_readers(true).with_reviewers(true);
        for (change, wanted) in [
            (
                AdvisorChange::Watches(AdvisorWatches::ChatAndBuilders),
                AdvisorSettings {
                    watches: AdvisorWatches::ChatAndBuilders,
                    ..on
                },
            ),
            (
                AdvisorChange::AlsoWatches(both),
                AdvisorSettings {
                    also_watches: AdvisorHelpers::ReadersAndReviewers,
                    ..on
                },
            ),
            (
                AdvisorChange::ReviewInterval(5),
                AdvisorSettings {
                    review_interval: 5,
                    ..on
                },
            ),
            (
                AdvisorChange::ContinueSeverity(AdviceWeight::Stop),
                AdvisorSettings {
                    continue_severity: AdviceWeight::Stop,
                    ..on
                },
            ),
            (
                AdvisorChange::ImmuneTurns(0),
                AdvisorSettings {
                    immune_turns: 0,
                    ..on
                },
            ),
            (
                AdvisorChange::MaxNotesPerUpdate(4),
                AdvisorSettings {
                    max_notes_per_update: 4,
                    ..on
                },
            ),
        ] {
            assert_eq!(advisor.wanted(change), Some(wanted), "{change:?}");
        }
        for same in [
            AdvisorChange::Watches(on.watches),
            AdvisorChange::AlsoWatches(on.also_watches),
            AdvisorChange::ReviewInterval(on.review_interval),
            AdvisorChange::ContinueSeverity(on.continue_severity),
            AdvisorChange::ImmuneTurns(on.immune_turns),
            AdvisorChange::MaxNotesPerUpdate(on.max_notes_per_update),
        ] {
            assert_eq!(advisor.wanted(same), None, "{same:?}");
        }
    }
}
