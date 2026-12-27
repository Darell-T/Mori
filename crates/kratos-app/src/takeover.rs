use gpui::{
    AnyElement, App, Div, ElementId, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
    Window, div, px,
};
use kratos_protocol::{Provider as EngineProvider, RequiredText};

use crate::{
    engine,
    frost::{drop_shadow, floating_card},
    provider::{Model, Provider},
    theme,
};

const PILL_HEIGHT: f32 = 34.;
const PILL_BUTTON_HEIGHT: f32 = 26.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentName {
    subscription: Provider,
    name: SharedString,
}

impl AgentName {
    pub(crate) fn of(provider: EngineProvider, model: Option<&RequiredText>) -> Self {
        let known = model.and_then(|model| engine::model_called(provider, model.as_str()));
        known.map_or_else(
            || {
                let subscription = engine::subscription_of(provider);
                Self {
                    subscription,
                    name: subscription.name().into(),
                }
            },
            Self::from,
        )
    }
}

impl From<Model> for AgentName {
    fn from(model: Model) -> Self {
        Self {
            subscription: model.subscription,
            name: model.name.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Takeover {
    pub(crate) from: AgentName,
    pub(crate) to: AgentName,
}

impl Takeover {
    pub(crate) fn headline(&self) -> SharedString {
        format!("{} took over from {}", self.to.name, self.from.name).into()
    }
}

pub(crate) fn takeover_line(takeover: &Takeover) -> impl IntoElement + use<> {
    let rule = || div().flex_1().h(px(1.)).bg(theme::divider());
    let new_agent = takeover.to.subscription;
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
                .child(new_agent.logo(13.))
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
    let maker = next.model.subscription;
    let button = pill_button("takeover-button", next.button)
        .debug_selector(|| "takeover-button".to_owned())
        .on_click(move |_, window, cx| on_press(window, cx));
    let mark = maker.logo(14.).into_any_element();
    let words = pill_words(mark, next.model.name.into(), next.when);
    above_message_box(words.pr(px(4.)).child(button))
}

fn pill_words(mark: AnyElement, strong: SharedString, rest: SharedString) -> Div {
    let words = div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .child(strong),
        )
        .children(
            (!rest.is_empty())
                .then(|| div().flex_none().text_color(theme::text_soft()).child(rest)),
        );
    div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(9.))
        .child(mark)
        .child(words)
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
        .child(floating_card(
            PILL_HEIGHT / 2.,
            drop_shadow(6., 18., 0.3),
            pill,
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
