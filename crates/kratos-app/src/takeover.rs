use gpui::{
    AnyElement, App, Div, ElementId, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use kratos_protocol::{Provider as EngineProvider, RequiredText};

use crate::{
    engine,
    frost::{capsule_glass, drop_shadow},
    notifications::pill_words,
    provider::{Model, ModelIcon, Provider, readable_name},
    theme,
};

const PILL_HEIGHT: f32 = 34.;
const PILL_BUTTON_HEIGHT: f32 = 26.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentName {
    icon: ModelIcon,
    name: SharedString,
}

impl AgentName {
    pub(crate) fn of(provider: EngineProvider, model: Option<&RequiredText>) -> Self {
        let harness = engine::subscription_of(provider);
        let model = model.map(|model| harness.model_known_as(model.as_str()));
        let says_more_than_the_company =
            |model: &Model| model.is_listed() || Some(model.maker) != harness.native_maker();
        model.filter(says_more_than_the_company).map_or_else(
            || Self {
                icon: harness.icon(),
                name: harness.name().into(),
            },
            Self::from,
        )
    }
}

impl From<Model> for AgentName {
    fn from(model: Model) -> Self {
        Self {
            icon: model.icon(),
            name: model.label(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Takeover {
    AnotherModel {
        from: AgentName,
        to: AgentName,
    },
    SameModel {
        model: AgentName,
        from: Provider,
        to: Provider,
    },
}

type RunsOn<'a> = (EngineProvider, Option<&'a RequiredText>);

impl Takeover {
    pub(crate) fn between(before: RunsOn<'_>, after: RunsOn<'_>) -> Self {
        Self::AnotherModel {
            from: AgentName::of(before.0, before.1),
            to: AgentName::of(after.0, after.1),
        }
    }

    pub(crate) fn of_a_helper(before: RunsOn<'_>, after: RunsOn<'_>) -> Self {
        let name = |(_, model): RunsOn<'_>| model.map(|model| readable_name(model.as_str()));
        let (from, to) = (
            engine::subscription_of(before.0),
            engine::subscription_of(after.0),
        );
        match (name(before), after.1) {
            (Some(name_before), Some(model)) if name(after).as_ref() == Some(&name_before) => {
                Self::SameModel {
                    model: AgentName {
                        icon: to.model_known_as(model.as_str()).icon(),
                        name: name_before.into(),
                    },
                    from,
                    to,
                }
            }
            _ => Self::between(before, after),
        }
    }

    pub(crate) fn headline(&self) -> SharedString {
        match self {
            Self::AnotherModel { from, to } => {
                format!("{} took over from {}", to.name, from.name).into()
            }
            Self::SameModel { model, from, to } => format!(
                "Continued with {} on {} after {} hit its limit",
                model.name,
                to.name(),
                from.name()
            )
            .into(),
        }
    }

    fn icon(&self) -> ModelIcon {
        match self {
            Self::AnotherModel { to: agent, .. } | Self::SameModel { model: agent, .. } => {
                agent.icon
            }
        }
    }
}

pub(crate) fn takeover_line(takeover: &Takeover) -> impl IntoElement + use<> {
    let rule = || div().flex_1().h(px(1.)).bg(theme::divider());
    div()
        .debug_selector(|| "takeover".to_owned())
        .h(px(26.))
        .flex()
        .items_center()
        .gap(px(12.))
        .text_size(px(13.))
        .text_color(theme::text_soft())
        .child(rule())
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .child(takeover.icon().logo(13.))
                .child(takeover.headline()),
        )
        .child(rule())
}

pub(crate) struct NextAgent {
    pub(crate) model: Model,
    pub(crate) when: SharedString,
    pub(crate) button: SharedString,
}

pub(crate) fn next_agent_pill(
    next: NextAgent,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let button = pill_button("takeover-button", next.button)
        .debug_selector(|| "takeover-button".to_owned())
        .on_click(move |_, window, cx| on_press(window, cx));
    let words = pill_words(next.model.logo(14.), next.model.label(), next.when);
    above_message_box(words.pr(px(4.)).child(button))
}

pub(crate) fn pill_button(id: impl Into<ElementId>, label: SharedString) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(PILL_BUTTON_HEIGHT))
        .px(px(11.))
        .ml(px(4.))
        .flex()
        .flex_none()
        .items_center()
        .rounded_full()
        .cursor_pointer()
        .bg(theme::ink(0.1))
        .text_color(theme::text())
        .hover(|style| style.bg(theme::ink(0.14)))
        .child(label)
}

fn above_message_box(words: Div) -> AnyElement {
    let pill = words
        .debug_selector(|| "takeover-pill".to_owned())
        .h(px(PILL_HEIGHT))
        .pl(px(13.))
        .text_size(px(13.));
    div()
        .flex()
        .justify_center()
        .child(capsule_glass(
            PILL_HEIGHT / 2.,
            pill.rounded(px(PILL_HEIGHT / 2.))
                .border_1()
                .border_color(theme::glass_rim())
                .shadow(vec![drop_shadow(6., 18., 0.3)]),
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::Maker;

    #[test]
    fn a_model_kratos_does_not_know_goes_by_its_company() {
        let name = |provider, model: Option<&str>| {
            let model = model.and_then(RequiredText::new);
            AgentName::of(provider, model.as_ref()).name
        };
        assert_eq!(name(EngineProvider::Claude, Some("opus")), "Opus 5.6");
        assert_eq!(
            name(EngineProvider::Codex, Some("gpt-6-luna")),
            "GPT-6-Luna"
        );
        assert_eq!(name(EngineProvider::Codex, Some("gpt-2")), "ChatGPT");
        assert_eq!(name(EngineProvider::Claude, None), "Claude");
    }

    #[test]
    fn a_takeover_names_both_models_without_their_harnesses() {
        let [opus, deepseek] = ["claude-opus-5-5", "deepseek"].map(RequiredText::new);
        let takeover = Takeover::of_a_helper(
            (EngineProvider::Antigravity, opus.as_ref()),
            (EngineProvider::Codex, deepseek.as_ref()),
        );
        assert_eq!(takeover.headline(), "DeepSeek took over from Opus 5.5");
        assert_eq!(takeover.icon(), ModelIcon::Maker(Maker::DeepSeek));
    }

    #[test]
    fn the_same_model_elsewhere_says_which_limit_was_hit() {
        let [thinking, opus] =
            ["claude-opus-4-6-thinking", "claude-opus-4-6"].map(RequiredText::new);
        let takeover = Takeover::of_a_helper(
            (EngineProvider::Antigravity, thinking.as_ref()),
            (EngineProvider::Claude, opus.as_ref()),
        );
        assert_eq!(
            takeover.headline(),
            "Continued with Opus 4.6 on Claude after Antigravity hit its limit"
        );
        assert_eq!(takeover.icon(), ModelIcon::Maker(Maker::Claude));
    }
}
