use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Div, Entity, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
};
use kratos_protocol::{
    ChosenModel, CodeWriter, HelperKind, HelperModel, HelperModels, RequiredText,
};

use crate::{
    advisor_settings::{AdvisorChoices, advisor_row},
    effort::{Colors, Effort},
    engine,
    kept::Kept,
    picker::{Chip, ChipPlace, ModelPicker},
    provider::Model,
    reviewer_settings::{ReviewerSettings, reviewer_row},
    settings_page::{Change, OnChange, on_pick, option_button, row, section, segmented},
    theme,
};

impl Kept<HelperModels> {
    fn message(&self) -> Option<SharedString> {
        match self {
            Self::NotRead => {
                Some("Kratos's engine isn't connected, so helpers can't be shown.".into())
            }
            Self::CouldNotRead(problem) => Some(format!("Helpers didn't load: {problem}").into()),
            Self::NotSaved { problem, .. } => {
                Some(format!("That choice wasn't saved: {problem}").into())
            }
            Self::Read(_) => None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct HelperSettings {
    pub(crate) models: Kept<HelperModels>,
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
                .models
                .saved()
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
                    Chip::Says("Pick a model")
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
        .child(model.logo(14.))
        .child(model.label())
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
        .models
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
    if let Some(saved) = settings.models.saved() {
        rows.push(code_writer_row(saved.code_writer, on_change));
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

fn code_writer_row(saved: CodeWriter, on_change: &OnChange) -> AnyElement {
    let choices = [
        (
            CodeWriter::LeadDecides,
            "Lead decides",
            "code-writer-lead-decides",
        ),
        (CodeWriter::Builders, "Builders", "code-writer-builders"),
    ]
    .map(|(writer, words, name)| {
        option_button((name, 0), writer == saved, div().child(words))
            .debug_selector(|| name.to_owned())
            .on_click(on_pick(on_change, Change::CodeWriter(writer)))
            .into_any_element()
    });
    row(
        "Who writes the code?",
        "Lead decides handles small or coupled work directly. Builders delegates coding edits over ~30 lines.",
        segmented(choices),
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
        .when(is_same, |own| own.text_color(theme::text_muted()))
        .child(picker.clone())
        .into_any_element();
    segmented([same, own])
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use gpui::{Context, IntoElement, Modifiers, Render, TestAppContext, Window};

    use super::*;

    struct Writer(CodeWriter, OnChange);

    impl Render for Writer {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(code_writer_row(self.0, &self.1))
        }
    }

    #[gpui::test]
    fn each_side_of_who_writes_the_code_asks_for_itself(cx: &mut TestAppContext) {
        let heard: Rc<RefCell<Vec<Change>>> = Rc::default();
        let on_change: OnChange = {
            let heard = heard.clone();
            Rc::new(move |change, _, _| heard.borrow_mut().push(change))
        };
        let (_, cx) = cx.add_window_view(|_, _| Writer(CodeWriter::LeadDecides, on_change));
        for name in ["code-writer-builders", "code-writer-lead-decides"] {
            let button = cx.debug_bounds(name).expect("the button");
            cx.simulate_click(button.center(), Modifiers::none());
        }
        assert_eq!(
            *heard.borrow(),
            [
                Change::CodeWriter(CodeWriter::Builders),
                Change::CodeWriter(CodeWriter::LeadDecides),
            ]
        );
    }
}
