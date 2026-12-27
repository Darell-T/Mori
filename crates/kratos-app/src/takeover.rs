use gpui::{
    InteractiveElement as _, IntoElement, ParentElement as _, SharedString, Styled as _, div, px,
};
use kratos_protocol::{Provider as EngineProvider, RequiredText};

use crate::{
    engine,
    provider::{Model, Provider},
    theme,
};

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
