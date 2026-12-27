use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Div, Entity, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
};
use kratos_protocol::{ChosenModel, HelperKind, HelperModel, HelperModels, RequiredText};

use crate::{
    advisor_settings::{AdvisorChoices, advisor_row},
    effort::{Colors, Effort},
    engine,
    picker::{Chip, ChipPlace, ModelPicker},
    provider::Model,
    reviewer_settings::{ReviewerSettings, reviewer_row},
    settings_page::{Change, OnChange, on_pick, option_button, row, section, segmented},
    theme,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SavedModels {
    Unavailable,
    NotLoaded {
        problem: SharedString,
    },
    Loaded(HelperModels),
    NotSaved {
        saved: HelperModels,
        problem: SharedString,
    },
}

impl SavedModels {
    pub(crate) fn fail(&mut self, problem: &str) {
        let problem = SharedString::from(problem.to_owned());
        *self = match self.models() {
            Some(saved) => Self::NotSaved {
                saved: saved.clone(),
                problem,
            },
            None => Self::NotLoaded { problem },
        };
    }

    pub(crate) fn expect(&mut self, kind: HelperKind, model: &HelperModel) {
        if let Self::Loaded(saved) | Self::NotSaved { saved, .. } = self {
            saved.of_mut(kind).clone_from(model);
        }
    }

    fn models(&self) -> Option<&HelperModels> {
        match self {
            Self::Loaded(saved) | Self::NotSaved { saved, .. } => Some(saved),
            Self::Unavailable | Self::NotLoaded { .. } => None,
        }
    }

    fn message(&self) -> Option<SharedString> {
        match self {
            Self::Unavailable => {
                Some("Kratos's engine isn't connected, so helpers can't be shown.".into())
            }
            Self::NotLoaded { problem } => Some(format!("Helpers didn't load: {problem}").into()),
            Self::NotSaved { problem, .. } => {
                Some(format!("That model wasn't saved: {problem}").into())
            }
            Self::Loaded(_) => None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct HelperSettings {
    pub(crate) saved: SavedModels,
    pub(crate) pickers: [(HelperKind, Entity<ModelPicker>); 4],
}

impl HelperSettings {
    pub(crate) fn sync(
        &self,
        usual: (Model, Effort),
        colors: Colors,
        (favorites, recent): (Vec<Model>, Vec<Model>),
        cx: &mut App,
    ) {
        for (kind, picker) in &self.pickers {
            let chosen = self
                .saved
                .models()
                .and_then(|saved| chosen(saved.of(*kind)));
            picker.update(cx, |picker, _| {
                picker.place = ChipPlace::Settings;
                picker.colors = colors;
                picker.favorites.clone_from(&favorites);
                picker.recent.clone_from(&recent);
                picker.current = chosen.unwrap_or(usual);
                picker.chip = if chosen.is_some() {
                    Chip::Picked
                } else {
                    Chip::NothingPicked
                };
            });
        }
    }
}

fn chosen(model: &HelperModel) -> Option<(Model, Effort)> {
    let HelperModel::Chosen(chosen) = model else {
        return None;
    };
    let model = engine::chosen_model(chosen.provider, chosen.model.as_ref(), chosen.effort);
    let effort = chosen.effort.map(Effort::from).unwrap_or_default();
    Some((model, effort.within(model)))
}

pub(crate) fn picked((model, effort): (Model, Effort)) -> Option<HelperModel> {
    Some(HelperModel::Chosen(ChosenModel {
        provider: kratos_protocol::Provider::try_from(model.subscription).ok()?,
        model: model.engine_name.and_then(RequiredText::new),
        effort: (!model.efforts.is_empty()).then(|| effort.within(model).into()),
    }))
}

fn summary(model: &HelperModel) -> AnyElement {
    let Some((model, effort)) = chosen(model) else {
        return "Same model as the chat".into_any_element();
    };
    let effort = (!model.efforts.is_empty()).then(|| effort.name());
    div()
        .flex()
        .items_center()
        .gap(px(7.))
        .child(model.subscription.logo(14.))
        .child(model.name)
        .children(effort)
        .into_any_element()
}

pub(crate) struct RunsOn {
    pub(crate) summary: AnyElement,
    pub(crate) choices: Div,
}

pub(crate) fn helpers_section(
    settings: &HelperSettings,
    (reviewer, advisor): (&ReviewerSettings, &AdvisorChoices),
    on_change: &OnChange,
) -> Div {
    let mut rows: Vec<AnyElement> = settings
        .saved
        .message()
        .into_iter()
        .chain(reviewer.problem().cloned())
        .chain(advisor.problem().cloned())
        .map(|message| {
            div()
                .text_color(theme::text_muted())
                .child(message)
                .into_any_element()
        })
        .collect();
    if let Some(saved) = settings.saved.models() {
        rows.extend(settings.pickers.iter().filter_map(|(kind, picker)| {
            let model = saved.of(*kind);
            let choices = choices(*kind, model, picker, on_change);
            let (title, detail) = match kind {
                HelperKind::Reader => ("Readers", "Look things up and report back."),
                HelperKind::Builder => {
                    ("Builders", "Change files in their own copy of the project.")
                }
                HelperKind::Advisor => {
                    let summary = summary(model);
                    return advisor_row(advisor, RunsOn { summary, choices }, on_change);
                }
                HelperKind::Reviewer => {
                    let summary = summary(model);
                    return reviewer_row(reviewer, RunsOn { summary, choices }, on_change);
                }
            };
            Some(row(title, detail, choices))
        }));
    }
    section(
        "Helpers",
        "Any chat can start helpers to share its work. Choose what they run on.",
        rows,
    )
}

fn choices(
    kind: HelperKind,
    model: &HelperModel,
    picker: &Entity<ModelPicker>,
    on_change: &OnChange,
) -> Div {
    let is_same = *model == HelperModel::SameAsChat;
    let same = option_button(
        ("helper-same-as-chat", kind as usize),
        is_same,
        div().child("Same model as the chat"),
    )
    .debug_selector(move || format!("{}-same-as-chat", kind.as_str()))
    .on_click(on_pick(on_change, Change::HelperSameAsChat(kind)))
    .into_any_element();
    let own = div()
        .id(("helper-own-model", kind as usize))
        .debug_selector(move || format!("{}-own-model", kind.as_str()))
        .rounded(px(7.))
        .when(!is_same, |own| own.bg(theme::hover()))
        .child(picker.clone())
        .into_any_element();
    segmented([same, own])
}
