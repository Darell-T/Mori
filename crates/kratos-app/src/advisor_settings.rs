use gpui::{
    AnyElement, InteractiveElement as _, IntoElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, div,
};
use kratos_protocol::{AdvisorLooks, AdvisorSettings, AdvisorWatches};

use crate::{
    helper_models::RunsOn,
    kept::Kept,
    settings_page::{Change, OnChange, on_pick, option_button, row, segmented},
    ui::Fold,
    unfolding_row::UnfoldingRow,
};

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
        rows.push(who_row(saved.watches, on_change));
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

fn who_row(watches: AdvisorWatches, on_change: &OnChange) -> AnyElement {
    let choices = [
        (
            "The chat",
            "advisor-watches-chat",
            watches.includes_chat(),
            after_a_click_on_chat(watches),
        ),
        (
            "Builders",
            "advisor-watches-builders",
            watches.includes_builders(),
            after_a_click_on_builders(watches),
        ),
    ]
    .map(|(words, name, is_watched, after)| {
        option_button((name, 0), is_watched, div().child(words))
            .debug_selector(|| name.to_owned())
            .on_click(on_pick(
                on_change,
                Change::Advisor(AdvisorChange::Watches(after)),
            ))
            .into_any_element()
    });
    row("Who it watches", "", segmented(choices))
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
}
