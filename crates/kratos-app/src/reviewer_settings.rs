use std::path::Path;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Div, InteractiveElement as _, IntoElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use kratos_protocol::{
    AfterReview, MostRounds, RequiredText, ReviewOverview, ReviewSettings, ReviewWhen, WorkspaceId,
};

use crate::{
    helper_models::RunsOn,
    kept::Kept,
    settings_page::{Change, OnChange, label, on_pick, option_button, row, segmented},
    theme, ui,
    ui::Fold,
    unfolding_row::UnfoldingRow,
};

const TOLD_HEIGHT: f32 = 320.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReviewerChange {
    OpenOrClose,
    When(ReviewWhen),
    After(AfterReview),
    Rounds(MostRounds),
    ChooseFile,
    RemoveFile,
    ShowOrHideTold,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Shows {
    #[default]
    Summary,
    Choices,
    ChoicesAndTold,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReviewerSettings {
    reviews: Kept<ReviewOverview>,
    shows: Shows,
}

impl ReviewerSettings {
    pub(crate) fn show(&mut self, overview: ReviewOverview) {
        self.reviews = Kept::Read(overview);
    }

    pub(crate) fn fail(&mut self, problem: SharedString) {
        self.reviews.fail(problem);
    }

    fn overview(&self) -> Option<&ReviewOverview> {
        self.reviews.saved()
    }

    pub(crate) fn problem(&self) -> Option<&SharedString> {
        self.reviews.problem()
    }

    pub(crate) fn reviews_by_itself(&self) -> bool {
        self.overview()
            .is_some_and(|saved| saved.settings.when == ReviewWhen::FilesChanged)
    }

    pub(crate) fn most_rounds(&self) -> Option<MostRounds> {
        self.overview().map(|saved| saved.settings.most_rounds)
    }

    pub(crate) fn file_of(&self, project: &WorkspaceId) -> Option<&str> {
        let files = &self.overview()?.project_files;
        let own = files.iter().find(|file| file.workspace_id == *project)?;
        Some(own.file.as_str())
    }

    pub(crate) fn open_or_close(&mut self) {
        self.shows = match self.shows {
            Shows::Summary => Shows::Choices,
            Shows::Choices | Shows::ChoicesAndTold => Shows::Summary,
        };
    }

    pub(crate) fn show_or_hide_told(&mut self) {
        self.shows = match self.shows {
            Shows::ChoicesAndTold => Shows::Choices,
            Shows::Summary | Shows::Choices => Shows::ChoicesAndTold,
        };
    }

    pub(crate) fn wanted(&self, change: ReviewerChange) -> Option<ReviewSettings> {
        let saved = &self.overview()?.settings;
        let mut wanted = saved.clone();
        match change {
            ReviewerChange::When(when) => wanted.when = when,
            ReviewerChange::After(after) => wanted.after = after,
            ReviewerChange::Rounds(rounds) => wanted.most_rounds = rounds,
            ReviewerChange::RemoveFile => wanted.file = None,
            ReviewerChange::OpenOrClose
            | ReviewerChange::ChooseFile
            | ReviewerChange::ShowOrHideTold => {}
        }
        (wanted != *saved).then_some(wanted)
    }

    pub(crate) fn with_file(&self, file: RequiredText) -> Option<ReviewSettings> {
        let saved = &self.overview()?.settings;
        Some(ReviewSettings {
            file: Some(file),
            ..saved.clone()
        })
    }
}

const LONGEST_NAME_IN_A_SENTENCE: usize = 32;

pub(crate) fn is_missing_words(path: &str) -> SharedString {
    let name = file_label(path);
    if name.chars().count() > LONGEST_NAME_IN_A_SENTENCE {
        "Your review file is missing".into()
    } else {
        format!("{name} is missing").into()
    }
}

pub(crate) fn file_label(file: &str) -> SharedString {
    ui::file_name(Path::new(file))
}

pub(crate) fn reviewer_row(
    reviewer: &ReviewerSettings,
    runs_on: RunsOn,
    on_change: &OnChange,
) -> Option<AnyElement> {
    let saved = reviewer.overview()?;
    let settings = &saved.settings;
    let fold = match reviewer.shows {
        Shows::Summary => Fold::Folded,
        Shows::Choices | Shows::ChoicesAndTold => Fold::Open,
    };
    let summary = match settings.when {
        ReviewWhen::Never => "Off".into_any_element(),
        ReviewWhen::Asked | ReviewWhen::FilesChanged => runs_on.summary,
    };
    let unfolding = UnfoldingRow {
        name: "reviewer",
        title: "Reviewer",
        detail: "Checks finished work.",
        summary,
        fold,
        rows: choices(reviewer, saved, runs_on.choices, on_change),
    };
    Some(unfolding.draw(on_pick(
        on_change,
        Change::Reviewer(ReviewerChange::OpenOrClose),
    )))
}

fn choices(
    reviewer: &ReviewerSettings,
    saved: &ReviewOverview,
    runs_on: Div,
    on_change: &OnChange,
) -> Vec<AnyElement> {
    let settings = &saved.settings;
    let pick = |change| on_pick(on_change, Change::Reviewer(change));
    let when = [
        (ReviewWhen::Never, "Off", "review-off"),
        (ReviewWhen::Asked, "Only when I ask", "review-asked"),
        (
            ReviewWhen::FilesChanged,
            "When a task changed files",
            "review-files-changed",
        ),
    ]
    .map(|(when, words, name)| {
        option_button((name, 0), when == settings.when, div().child(words))
            .debug_selector(|| name.to_owned())
            .on_click(pick(ReviewerChange::When(when)))
            .into_any_element()
    });
    let mut rows = vec![row("When", "", segmented(when))];
    if settings.when == ReviewWhen::Never {
        return rows;
    }
    let after = [
        (AfterReview::ShowFirst, "Show me first", "review-show-first"),
        (
            AfterReview::FixAutomatically,
            "Fix automatically",
            "review-fix",
        ),
    ]
    .map(|(after, words, name)| {
        option_button((name, 0), after == settings.after, div().child(words))
            .debug_selector(|| name.to_owned())
            .on_click(pick(ReviewerChange::After(after)))
            .into_any_element()
    });
    rows.push(row("Runs on", "", runs_on));
    rows.push(file_row(settings.file.as_ref(), on_change));
    rows.push(row("When it finds something", "", segmented(after)));
    if settings.after == AfterReview::FixAutomatically {
        rows.push(row(
            "Most rounds",
            "Then it stops and tells you what is left.",
            rounds(settings.most_rounds, on_change),
        ));
    }
    rows.push(told(reviewer.shows, &saved.instructions, on_change).into_any_element());
    rows
}

fn file_row(file: Option<&RequiredText>, on_change: &OnChange) -> AnyElement {
    let pick = |change| on_pick(on_change, Change::Reviewer(change));
    match file {
        Some(file) => {
            let path = SharedString::from(file.as_str().to_owned());
            let name = div()
                .id("review-file")
                .debug_selector(|| "review-file".to_owned())
                .min_w_0()
                .truncate()
                .font_family(theme::MONO_FONT)
                .text_size(px(12.5))
                .tooltip(ui::hint(path))
                .child(file_label(file.as_str()));
            let remove = ui::text_button("remove-review-file", "Remove")
                .debug_selector(|| "remove-review-file".to_owned())
                .flex_none()
                .tab_index(0)
                .on_click(pick(ReviewerChange::RemoveFile));
            let control = div()
                .max_w_full()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(name)
                .child(remove);
            row(
                "Your review file",
                "What you care about, in your own words.",
                control,
            )
        }
        None => row(
            "Your review file",
            "Optional. It always checks the change against what you asked for.",
            ui::quiet_button("choose-review-file", "Add a file")
                .debug_selector(|| "choose-review-file".to_owned())
                .tab_index(0)
                .on_click(pick(ReviewerChange::ChooseFile)),
        ),
    }
}

fn rounds(most: MostRounds, on_change: &OnChange) -> Div {
    let step = |name: &'static str, sign: &'static str, wanted: Option<u8>| {
        let wanted = wanted.and_then(|rounds| MostRounds::try_from(rounds).ok());
        ui::icon_button(name, 28., 7.)
            .debug_selector(|| name.to_owned())
            .child(sign)
            .map(|button| match wanted {
                Some(rounds) => button.tab_index(0).on_click(on_pick(
                    on_change,
                    Change::Reviewer(ReviewerChange::Rounds(rounds)),
                )),
                None => button.cursor_default().opacity(0.35),
            })
    };
    div()
        .flex()
        .items_center()
        .gap(px(4.))
        .child(step("fewer-rounds", "−", most.get().checked_sub(1)))
        .child(
            div()
                .w(px(20.))
                .flex()
                .justify_center()
                .child(most.get().to_string()),
        )
        .child(step("more-rounds", "+", most.get().checked_add(1)))
}

fn told(shows: Shows, instructions: &str, on_change: &OnChange) -> Div {
    let is_shown = shows == Shows::ChoicesAndTold;
    let (detail, words) = if is_shown {
        ("", "Hide")
    } else {
        ("Its exact instructions.", "Show")
    };
    let button = ui::quiet_button("reviewer-told", words)
        .debug_selector(|| "reviewer-told".to_owned())
        .tab_index(0)
        .on_click(on_pick(
            on_change,
            Change::Reviewer(ReviewerChange::ShowOrHideTold),
        ));
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(row("What it will be told", detail, button))
        .when(is_shown, |told| {
            told.child(
                div()
                    .id("reviewer-instructions")
                    .debug_selector(|| "reviewer-instructions".to_owned())
                    .max_h(px(TOLD_HEIGHT))
                    .overflow_y_scroll()
                    .p(px(13.))
                    .rounded(px(9.))
                    .bg(theme::on_glass())
                    .font_family(theme::MONO_FONT)
                    .text_size(px(12.))
                    .text_color(theme::text_soft())
                    .child(SharedString::from(instructions.to_owned())),
            )
        })
}

pub(crate) fn project_file_row(index: usize, own: Option<&str>, on_change: &OnChange) -> Div {
    let pick = |change| on_pick(on_change, Change::Project(change));
    let same = option_button(
        ("review-file-same", index),
        own.is_none(),
        div().child("Same as other projects"),
    )
    .debug_selector(|| "review-file-same".to_owned())
    .on_click(pick(crate::projects::ProjectChange::SharedReviewFile))
    .into_any_element();
    let words = own.map_or_else(|| "Its own file".into(), file_label);
    let full_path = own.map(|path| SharedString::from(path.to_owned()));
    let own = option_button(
        ("review-file-own", index),
        own.is_some(),
        div().min_w_0().truncate().child(words),
    )
    .max_w_full()
    .when_some(full_path, |button, path| button.tooltip(ui::hint(path)))
    .debug_selector(|| "review-file-own".to_owned())
    .on_click(pick(crate::projects::ProjectChange::ChooseReviewFile))
    .into_any_element();
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(10.))
        .child(label(
            "Review file",
            "What the reviewer looks for in this project.",
        ))
        .child(segmented([same, own]).max_w_full())
}

#[cfg(test)]
pub(crate) mod samples {
    use super::*;

    pub(crate) fn overview(when: ReviewWhen) -> ReviewOverview {
        ReviewOverview {
            settings: ReviewSettings {
                when,
                ..ReviewSettings::default()
            },
            project_files: Vec::new(),
            instructions: "Check if this change does what was asked.".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{samples::overview, *};

    #[test]
    fn a_missing_file_is_named_only_when_its_name_is_short() {
        assert_eq!(is_missing_words("docs/REVIEW.md"), "REVIEW.md is missing");
        let long = format!("docs/{}.md", "care-".repeat(12));
        assert_eq!(is_missing_words(&long), "Your review file is missing");
    }

    #[test]
    fn a_choice_changes_only_its_own_setting() {
        let mut reviewer = ReviewerSettings::default();
        let asked = ReviewerChange::When(ReviewWhen::Asked);
        assert_eq!(reviewer.wanted(asked), None, "nothing was read yet");
        reviewer.show(overview(ReviewWhen::Never));
        let wanted = reviewer.wanted(asked).expect("news");
        assert_eq!(
            wanted,
            ReviewSettings {
                when: ReviewWhen::Asked,
                ..ReviewSettings::default()
            }
        );
        let same = ReviewerChange::When(ReviewWhen::Never);
        assert_eq!(reviewer.wanted(same), None);
    }

    #[test]
    fn a_choice_that_was_not_saved_goes_back_and_says_why() {
        let mut reviewer = ReviewerSettings::default();
        reviewer.show(overview(ReviewWhen::FilesChanged));
        reviewer.fail("Not saved: the engine is off".into());
        assert!(reviewer.reviews_by_itself());
        assert!(reviewer.problem().is_some());
        reviewer.show(overview(ReviewWhen::Asked));
        assert!(!reviewer.reviews_by_itself() && reviewer.problem().is_none());
    }
}
