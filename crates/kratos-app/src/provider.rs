use std::sync::{PoisonError, RwLock};

use gpui::{AnyElement, IntoElement as _, Rgba, SharedString, Transformation, radians};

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

    pub(crate) fn harness_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::OpenAi => "Codex",
            Self::Antigravity => "Antigravity",
            Self::GrokBuild => "Grok Build",
        }
    }

    pub(crate) const fn native_maker(self) -> Option<Maker> {
        match self {
            Self::Claude => Some(Maker::Claude),
            Self::OpenAi => Some(Maker::OpenAi),
            Self::Antigravity => None,
            Self::GrokBuild => Some(Maker::Grok),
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
        let called = |name: &str| self.find_model(|model| model.name == name);
        called(name).or_else(|| {
            let (_, now) = EARLIER_NAMES.iter().find(|(earlier, _)| *earlier == name)?;
            called(now)
        })
    }

    pub(crate) fn model_known_as(self, engine_name: &str) -> Model {
        self.custom_or_listed(engine_name, &readable_name(engine_name))
    }

    pub(crate) fn unlisted(self, engine_name: &str, effort: Option<Effort>) -> Model {
        self.custom_model(engine_name, &readable_name(engine_name), effort)
    }

    pub(crate) fn custom_or_listed(self, engine_name: &str, name: &str) -> Model {
        self.find_model(|known| known.engine_name == Some(engine_name))
            .unwrap_or_else(|| self.custom_model(engine_name, name, None))
    }

    fn custom_model(self, engine_name: &str, name: &str, effort: Option<Effort>) -> Model {
        let is_it = |model: &&Model| {
            model.identity() == (self, engine_name)
                && model.name == name
                && model.efforts == effort.as_slice()
        };
        let mut seen = CUSTOM_MODELS
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = seen.iter().find(is_it) {
            return *known;
        }
        let model = Model {
            subscription: self,
            maker: Maker::from_model_name(name, Some(engine_name)),
            name: name.to_owned().leak(),
            engine_name: Some(engine_name.to_owned().leak()),
            context: "",
            efforts: effort.as_slice().to_vec().leak(),
        };
        seen.push(model);
        model
    }

    pub(crate) fn icon(self) -> ModelIcon {
        self.native_maker()
            .map_or(ModelIcon::Harness(self), ModelIcon::Maker)
    }

    pub(crate) fn icon_running(self, model: Option<Model>) -> ModelIcon {
        model.map_or_else(|| self.icon(), |model| model.icon())
    }

    pub(crate) fn logo(self, size: f32) -> AnyElement {
        self.turned_logo(size, 0.)
    }

    pub(crate) fn turned_logo(self, size: f32, turn: f32) -> AnyElement {
        match self.native_maker() {
            Some(maker) => maker.turned_logo(size, turn),
            None => assets::antigravity_logo(size).into_any_element(),
        }
    }

    fn color(self) -> u32 {
        self.native_maker().map_or(0x6C9BF2, Maker::color)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Maker {
    Claude,
    OpenAi,
    Gemini,
    DeepSeek,
    Grok,
    Unknown,
}

const BRANDS: [(&str, Maker); 7] = [
    ("claude", Maker::Claude),
    ("openai", Maker::OpenAi),
    ("chatgpt", Maker::OpenAi),
    ("gpt", Maker::OpenAi),
    ("gemini", Maker::Gemini),
    ("deepseek", Maker::DeepSeek),
    ("grok", Maker::Grok),
];
const FAMILIES: [(&[&str], Maker); 3] = [
    (&["opus", "sonnet", "haiku", "fable"], Maker::Claude),
    (
        &["o1", "o3", "o4", "codex", "astra", "luna", "sol", "terra"],
        Maker::OpenAi,
    ),
    (&["neon", "carbon", "helium", "hydrogen"], Maker::Gemini),
];

impl Maker {
    pub(crate) fn from_model_name(name: &str, engine_name: Option<&str>) -> Self {
        engine_name
            .and_then(Self::named_in)
            .or_else(|| Self::named_in(name))
            .unwrap_or(Self::Unknown)
    }

    fn named_in(text: &str) -> Option<Self> {
        let text = text.to_lowercase();
        let words = || {
            text.split(|letter: char| !letter.is_alphanumeric())
                .filter(|word| !word.is_empty())
        };
        let branded = |word: &str| BRANDS.iter().find(|(brand, _)| word.starts_with(brand));
        let family = |word: &str| FAMILIES.iter().find(|(family, _)| family.contains(&word));
        words()
            .find_map(branded)
            .map(|(_, maker)| *maker)
            .or_else(|| words().find_map(family).map(|(_, maker)| *maker))
    }

    pub(crate) fn logo(self, size: f32) -> AnyElement {
        self.turned_logo(size, 0.)
    }

    fn turned_logo(self, size: f32, turn: f32) -> AnyElement {
        if self == Self::Gemini {
            return crate::assets::gemini_logo(size).into_any_element();
        }
        self.mark()
            .render(size, self.tint())
            .with_transformation(Transformation::rotate(radians(turn)))
            .into_any_element()
    }

    fn mark(self) -> Icon {
        match self {
            Self::Claude => Icon::CLAUDE,
            Self::OpenAi => Icon::OPENAI,
            Self::Gemini | Self::Unknown => Icon::MODEL,
            Self::DeepSeek => Icon::DEEPSEEK,
            Self::Grok => Icon::GROK,
        }
    }

    fn tint(self) -> Rgba {
        match self {
            Self::Claude => theme::claude_brand(),
            Self::OpenAi | Self::Grok => theme::text(),
            Self::Gemini => theme::dark_or_light(0x6C9BF2, 0x3B73E0),
            Self::DeepSeek => theme::dark_or_light(0x6D8BFF, 0x3A5AE0),
            Self::Unknown => theme::text_muted(),
        }
    }

    fn color(self) -> u32 {
        match self {
            Self::Claude => 0xD97757,
            Self::OpenAi => 0x19C37D,
            Self::Gemini => 0x6C9BF2,
            Self::DeepSeek => 0x6D8BFF,
            Self::Grok => 0xA99CF2,
            Self::Unknown => 0x9AA0AA,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModelIcon {
    Maker(Maker),
    Harness(Provider),
}

impl ModelIcon {
    pub(crate) fn logo(self, size: f32) -> AnyElement {
        match self {
            Self::Maker(maker) => maker.logo(size),
            Self::Harness(harness) => harness.logo(size),
        }
    }

    fn color(self) -> u32 {
        match self {
            Self::Maker(maker) => maker.color(),
            Self::Harness(harness) => harness.color(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Model {
    pub(crate) subscription: Provider,
    pub(crate) maker: Maker,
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

    pub(crate) fn is_listed(&self) -> bool {
        self.subscription
            .find_model(|model| model == self)
            .is_some()
    }

    fn is_the_harness_pick(&self) -> bool {
        *self == antigravity_models::AGY_PICKS
    }

    pub(crate) fn label(&self) -> SharedString {
        if self.is_the_harness_pick() {
            self.subscription.name().into()
        } else {
            self.name.into()
        }
    }

    pub(crate) fn max_context_tokens(&self) -> Option<i64> {
        let (number, scale) = if let Some(number) = self.context.strip_suffix(['k', 'K']) {
            (number, 1_000)
        } else {
            (self.context.strip_suffix(['m', 'M'])?, 1_000_000)
        };
        number.parse::<i64>().ok()?.checked_mul(scale)
    }

    pub(crate) fn icon(&self) -> ModelIcon {
        if self.is_the_harness_pick() {
            self.subscription.icon()
        } else {
            ModelIcon::Maker(self.maker)
        }
    }

    pub(crate) fn logo(&self, size: f32) -> AnyElement {
        self.icon().logo(size)
    }

    pub(crate) fn color(&self) -> u32 {
        self.icon().color()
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

static CUSTOM_MODELS: RwLock<Vec<Model>> = RwLock::new(Vec::new());
const READABLE_BRANDS: [(&str, &str); 3] = [
    ("deepseek", "DeepSeek"),
    ("gemini", "Gemini"),
    ("grok", "Grok"),
];

fn readable_name(engine_name: &str) -> String {
    claude_name(engine_name)
        .or_else(|| branded_name(engine_name))
        .unwrap_or_else(|| engine_name.to_owned())
}

fn claude_name(engine_name: &str) -> Option<String> {
    const DATE_DIGITS: usize = 8;
    let mut words = engine_name.strip_prefix("claude-")?.split('-');
    let family = capitalized(words.next()?);
    let is_version = |word: &&str| {
        !word.is_empty()
            && word.len() < DATE_DIGITS
            && word.bytes().all(|byte| byte.is_ascii_digit())
    };
    let version: Vec<&str> = words.take_while(is_version).collect();
    (!version.is_empty()).then(|| format!("{family} {}", version.join(".")))
}

fn branded_name(engine_name: &str) -> Option<String> {
    if engine_name.contains('/') {
        return None;
    }
    let mut words = engine_name.split('-');
    let first = words.next()?;
    let (_, brand) = READABLE_BRANDS.iter().find(|(id, _)| *id == first)?;
    let rest = words.map(capitalized);
    let name: Vec<String> = std::iter::once((*brand).to_owned()).chain(rest).collect();
    Some(name.join(" "))
}

fn capitalized(word: &str) -> String {
    word.split_at_checked(1).map_or_else(
        || word.to_owned(),
        |(first, rest)| format!("{}{rest}", first.to_uppercase()),
    )
}

const fn own(
    subscription: Provider,
    (name, engine_name): (&'static str, Option<&'static str>),
    context: &'static str,
    efforts: &'static [Effort],
) -> Model {
    Model {
        subscription,
        maker: match subscription.native_maker() {
            Some(maker) => maker,
            None => Maker::Unknown,
        },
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
    Model {
        maker: Maker::DeepSeek,
        ..own(
            Provider::GrokBuild,
            ("DeepSeek V4 Flash", None),
            "1M",
            UP_TO_XHIGH,
        )
    },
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

    fn shown(model: Model) -> (ModelIcon, String) {
        (model.icon(), model.label().to_string())
    }

    fn made_by(maker: Maker, label: &str) -> (ModelIcon, String) {
        (ModelIcon::Maker(maker), label.to_owned())
    }

    #[test]
    fn model_context_sizes_are_token_counts() {
        for (context, tokens) in [
            ("200k", Some(200_000)),
            ("272k", Some(272_000)),
            ("272K", Some(272_000)),
            ("500k", Some(500_000)),
            ("1M", Some(1_000_000)),
            ("", None),
            ("invalid", None),
        ] {
            let model = Model {
                context,
                ..Model::default()
            };
            assert_eq!(model.max_context_tokens(), tokens, "{context}");
        }
    }

    #[test]
    fn models_show_their_name_and_maker_across_harnesses() {
        let listed = |harness: Provider, name| harness.model_named(name).expect("it is listed");
        for (model, maker, label) in [
            (
                listed(Provider::Claude, "Opus 5.6"),
                Maker::Claude,
                "Opus 5.6",
            ),
            (
                listed(Provider::OpenAi, "GPT-6.3-Astra"),
                Maker::OpenAi,
                "GPT-6.3-Astra",
            ),
            (
                listed(Provider::GrokBuild, "Grok 4.7"),
                Maker::Grok,
                "Grok 4.7",
            ),
            (
                listed(Provider::GrokBuild, "DeepSeek V4 Flash"),
                Maker::DeepSeek,
                "DeepSeek V4 Flash",
            ),
            (
                Provider::Antigravity.model_known_as("claude-opus-5-5"),
                Maker::Claude,
                "Opus 5.5",
            ),
            (
                Provider::Antigravity.custom_or_listed("gemini-4-neon", "Gemini Neon"),
                Maker::Gemini,
                "Gemini Neon",
            ),
            (
                Provider::OpenAi.model_known_as("deepseek"),
                Maker::DeepSeek,
                "DeepSeek",
            ),
            (
                Provider::Claude.model_known_as("deepseek-v4"),
                Maker::DeepSeek,
                "DeepSeek V4",
            ),
            (
                Provider::OpenAi.model_known_as("my-local-model"),
                Maker::Unknown,
                "my-local-model",
            ),
        ] {
            assert_eq!(shown(model), made_by(maker, label));
        }
    }

    #[test]
    fn a_choice_left_to_antigravity_keeps_antigravitys_own_icon() {
        assert_eq!(
            shown(antigravity_models::AGY_PICKS),
            (
                ModelIcon::Harness(Provider::Antigravity),
                "Antigravity".to_owned()
            )
        );
    }

    #[test]
    fn every_listed_model_has_a_known_maker() {
        for model in [CLAUDE_MODELS, OPENAI_MODELS, GROK_BUILD_MODELS].concat() {
            let found = Maker::from_model_name(model.name, model.engine_name);
            assert_eq!(found, model.maker, "{}", model.name);
        }
    }

    #[test]
    fn the_maker_is_read_from_whole_words_and_the_engines_name_goes_first() {
        for (name, engine_name, maker) in [
            ("Work model", Some("claude-sonnet-5-5"), Maker::Claude),
            ("FABLE", None, Maker::Claude),
            ("o4-mini", None, Maker::OpenAi),
            ("openrouter/gpt4o", None, Maker::OpenAi),
            ("Helium", None, Maker::Gemini),
            ("deepseek-ai/DeepSeek-R1", None, Maker::DeepSeek),
            ("codex-deepseek", None, Maker::DeepSeek),
            ("GPT stand-in", Some("grok-4.7"), Maker::Grok),
            ("My DeepSeek", Some("local-1"), Maker::DeepSeek),
            ("solar-10b", None, Maker::Unknown),
            ("qwen-3", Some("qwen-3"), Maker::Unknown),
            ("my-local-llama", None, Maker::Unknown),
            ("", None, Maker::Unknown),
        ] {
            let found = Maker::from_model_name(name, engine_name);
            assert_eq!(found, maker, "{name} {engine_name:?}");
        }
    }

    #[test]
    fn each_maker_has_a_mark_of_its_own() {
        let makers = [Maker::Claude, Maker::OpenAi, Maker::DeepSeek, Maker::Grok];
        for (at, maker) in makers.iter().enumerate() {
            let others = &makers[at + 1..];
            assert!(others.iter().all(|other| other.mark() != maker.mark()));
        }
    }

    #[test]
    fn a_model_seen_twice_is_kept_once() {
        let first = Provider::OpenAi.unlisted("seen-twice", Some(Effort::High));
        let again = Provider::OpenAi.unlisted("seen-twice", Some(Effort::High));
        assert!(std::ptr::eq(first.name, again.name));
        assert_eq!(again.efforts, [Effort::High]);
    }
}
