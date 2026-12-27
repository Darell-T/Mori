use gpui::{AnyElement, IntoElement as _, Rgba, Transformation, radians, rgb};

use serde::{Deserialize, Serialize};

use crate::{
    antigravity_models,
    assets::{self, Icon},
    effort::{CLAUDE_ULTRA, Effort, OPENAI_ULTRA, UP_TO_MAX, UP_TO_XHIGH},
    theme,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Provider {
    #[default]
    Claude,
    OpenAi,
    Antigravity,
    GrokBuild,
}

impl Provider {
    pub(crate) const ALL: [Self; 4] = [
        Self::Claude,
        Self::OpenAi,
        Self::Antigravity,
        Self::GrokBuild,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::OpenAi => "ChatGPT",
            Self::Antigravity => "Antigravity",
            Self::GrokBuild => "Grok Build",
        }
    }

    pub(crate) fn models(self) -> &'static [Model] {
        match self {
            Self::Claude => CLAUDE_MODELS,
            Self::OpenAi => OPENAI_MODELS,
            Self::Antigravity => antigravity_models::listed(),
            Self::GrokBuild => GROK_BUILD_MODELS,
        }
    }

    pub(crate) fn default_model(self) -> Model {
        match self {
            Self::Antigravity => antigravity_models::usual(),
            Self::OpenAi => GPT_6_LUNA,
            Self::Claude | Self::GrokBuild => self.models()[0],
        }
    }

    pub(crate) fn find_model(self, is_wanted: impl Fn(&Model) -> bool) -> Option<Model> {
        let retired = match self {
            Self::OpenAi => RETIRED_OPENAI_MODELS,
            Self::Claude | Self::Antigravity | Self::GrokBuild => &[],
        };
        let mut known = self.models().iter().chain(retired);
        known.find(|model| is_wanted(model)).copied()
    }

    pub(crate) fn model_named(self, name: &str) -> Option<Model> {
        let renamed = EARLIER_NAMES.iter().find(|(earlier, _)| *earlier == name);
        let name = renamed.map_or(name, |(_, now)| *now);
        self.find_model(|model| model.name == name)
    }

    pub(crate) fn logo(self, size: f32) -> AnyElement {
        self.turned_logo(size, 0.)
    }

    pub(crate) fn turned_logo(self, size: f32, turn: f32) -> AnyElement {
        let icon = match self {
            Self::Claude => Icon::CLAUDE,
            Self::OpenAi => Icon::OPENAI,
            Self::Antigravity => return assets::antigravity_logo(size).into_any_element(),
            Self::GrokBuild => Icon::GROK,
        };
        icon.render(size, self.tint())
            .with_transformation(Transformation::rotate(radians(turn)))
            .into_any_element()
    }

    pub(crate) fn color(self) -> u32 {
        match self {
            Self::Claude => 0xD97757,
            Self::OpenAi => 0x19C37D,
            Self::Antigravity => 0x6C9BF2,
            Self::GrokBuild => 0xA99CF2,
        }
    }

    fn tint(self) -> Rgba {
        match self {
            Self::Claude => theme::claude_brand(),
            Self::OpenAi | Self::Antigravity | Self::GrokBuild => theme::text(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AgentColors([u32; Provider::ALL.len()]);

impl Default for AgentColors {
    fn default() -> Self {
        Self(Provider::ALL.map(Provider::color))
    }
}

impl AgentColors {
    pub(crate) fn get(self, provider: Provider) -> u32 {
        self.0[provider as usize]
    }

    pub(crate) fn rgb(self, provider: Provider) -> Rgba {
        rgb(self.get(provider))
    }

    pub(crate) fn set(&mut self, provider: Provider, color: u32) {
        self.0[provider as usize] = color;
    }
}

pub(crate) const SWATCHES: [u32; 8] = [
    0xD97757, 0x19C37D, 0xA99CF2, 0x5FC4D9, 0xE07A9A, 0x6C9BF2, 0xA6D26A, 0xE8E4DC,
];

#[derive(Clone, Copy, Debug)]
pub(crate) struct Model {
    pub(crate) subscription: Provider,
    pub(crate) maker: Provider,
    pub(crate) name: &'static str,
    pub(crate) engine_name: Option<&'static str>,
    pub(crate) context: &'static str,
    pub(crate) efforts: &'static [Effort],
}

impl Model {
    fn identity(&self) -> (Provider, &'static str) {
        (self.subscription, self.engine_name.unwrap_or(self.name))
    }

    pub(crate) fn as_listed(self) -> Self {
        let known = self.subscription.find_model(|model| *model == self);
        known.unwrap_or(self)
    }
}

impl PartialEq for Model {
    fn eq(&self, other: &Self) -> bool {
        self.identity() == other.identity()
    }
}

impl Eq for Model {}

impl Default for Model {
    fn default() -> Self {
        Provider::default().default_model()
    }
}

const fn own(
    subscription: Provider,
    (name, engine_name): (&'static str, Option<&'static str>),
    context: &'static str,
    efforts: &'static [Effort],
) -> Model {
    Model {
        subscription,
        maker: subscription,
        name,
        engine_name,
        context,
        efforts,
    }
}

const CLAUDE_MODELS: &[Model] = &[
    own(
        Provider::Claude,
        ("Opus 5.6", Some("opus")),
        "1M",
        CLAUDE_ULTRA,
    ),
    own(
        Provider::Claude,
        ("Fable 5.2", Some("fable")),
        "1M",
        CLAUDE_ULTRA,
    ),
    own(
        Provider::Claude,
        ("Sonnet 5.6", Some("sonnet")),
        "1M",
        CLAUDE_ULTRA,
    ),
    own(
        Provider::Claude,
        ("Haiku 5.5", Some("haiku")),
        "1M",
        UP_TO_MAX,
    ),
];
const GPT_6_LUNA: Model = own(
    Provider::OpenAi,
    ("GPT-6-Luna", Some("gpt-6-luna")),
    "272K",
    UP_TO_MAX,
);
const OPENAI_MODELS: &[Model] = &[
    own(
        Provider::OpenAi,
        ("GPT-6.3-Astra", Some("gpt-6.3-astra")),
        "272K",
        OPENAI_ULTRA,
    ),
    own(
        Provider::OpenAi,
        ("GPT-6.2-Astra", Some("gpt-6.2-astra")),
        "272K",
        OPENAI_ULTRA,
    ),
    own(
        Provider::OpenAi,
        ("GPT-6.2-Sol", Some("gpt-6.2-sol")),
        "500K",
        OPENAI_ULTRA,
    ),
    own(
        Provider::OpenAi,
        ("GPT-6.1-Terra", Some("gpt-6.1-terra")),
        "500K",
        OPENAI_ULTRA,
    ),
    own(
        Provider::OpenAi,
        ("GPT-6.1-Sol", Some("gpt-6.1-sol")),
        "500K",
        OPENAI_ULTRA,
    ),
    own(
        Provider::OpenAi,
        ("GPT-6-Astra", Some("gpt-6-astra")),
        "272K",
        OPENAI_ULTRA,
    ),
    own(
        Provider::OpenAi,
        ("GPT-6-Sol", Some("gpt-6-sol")),
        "272K",
        OPENAI_ULTRA,
    ),
    GPT_6_LUNA,
    own(
        Provider::OpenAi,
        ("GPT-5.6-Luna", Some("gpt-5.6-luna")),
        "272K",
        UP_TO_MAX,
    ),
];
const RETIRED_OPENAI_MODELS: &[Model] = &[own(
    Provider::OpenAi,
    ("GPT-5.6-Terra", Some("gpt-5.6-terra")),
    "272K",
    OPENAI_ULTRA,
)];
const EARLIER_NAMES: [(&str, &str); 2] = [("Opus 5.5", "Opus 5.6"), ("Sonnet 5.5", "Sonnet 5.6")];
const GROK_BUILD_MODELS: &[Model] = &[
    own(Provider::GrokBuild, ("Grok 4.7", None), "256K", UP_TO_XHIGH),
    own(
        Provider::GrokBuild,
        ("Grok 4.7 Build Fast", None),
        "256K",
        UP_TO_XHIGH,
    ),
    own(Provider::GrokBuild, ("Grok 4.6", None), "256K", UP_TO_XHIGH),
    own(Provider::GrokBuild, ("Grok 4.5", None), "256K", UP_TO_XHIGH),
    own(
        Provider::GrokBuild,
        ("DeepSeek V4 Flash", None),
        "1M",
        UP_TO_XHIGH,
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_copy_of_a_model_is_the_same_model_and_takes_the_listed_levels() {
        let listed = Provider::Claude.default_model();
        let stored = Model {
            name: "An older name",
            efforts: &[Effort::Low],
            ..listed
        };
        assert_eq!(stored, listed);
        assert_eq!(stored.as_listed().efforts, listed.efforts);
        assert_eq!(stored.as_listed().name, listed.name);
        assert_ne!(listed, Provider::Claude.models()[1]);
    }

    #[test]
    fn a_new_chatgpt_chat_starts_on_luna_wherever_luna_is_listed() {
        let usual = Provider::OpenAi.default_model();
        assert_eq!(usual.engine_name, Some("gpt-6-luna"));
        assert!(Provider::OpenAi.models().contains(&usual));
    }

    #[test]
    fn every_earlier_name_leads_to_a_model_on_offer() {
        for (earlier, now) in EARLIER_NAMES {
            let found = Provider::Claude.model_named(earlier);
            assert_eq!(found.map(|model| model.name), Some(now));
        }
    }
}
