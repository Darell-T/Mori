use gpui::{
    Div, ElementId, InteractiveElement as _, ParentElement as _, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px,
};

use crate::{
    agent::Act,
    assets::Icon,
    markdown::{self, Scope},
    selection::TextId,
    theme,
};

const PILL_BUTTON_HEIGHT: f32 = 26.;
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

const LONGEST_LINE: usize = 72;
const TEXT: f32 = 13.;
const LINE: f32 = 20.;
const DETAILS_HEIGHT: f32 = 240.;

struct Known {
    signs: &'static [&'static str],
    title: &'static str,
    advice: &'static str,
}

const KNOWN: [Known; 7] = [
    Known {
        signs: &[
            "not signed in",
            "not logged in",
            "please run /login",
            "unauthorized",
            "invalid api key",
            "authentication_error",
            "status 401",
        ],
        title: "The agent isn't signed in",
        advice: "Sign in again, then send your message.",
    },
    Known {
        signs: &["overloaded", "at capacity", "status 503", "status 529"],
        title: "The agent's service is busy",
        advice: "Wait a minute, then send again.",
    },
    Known {
        signs: &[
            "rate limit",
            "rate_limit",
            "too many requests",
            "status 429",
        ],
        title: "Too many requests at once",
        advice: "Wait a minute, then send again.",
    },
    Known {
        signs: &[
            "prompt is too long",
            "context window",
            "context length",
            "context_length",
        ],
        title: "This chat is too long for the model",
        advice: "Compact it, or pick a model with more room.",
    },
    Known {
        signs: &["no such model", "model_not_found", "model is not supported"],
        title: "This model isn't available",
        advice: "Pick another model, then send again.",
    },
    Known {
        signs: &[
            "stream disconnected",
            "connection closed",
            "connection error",
            "error sending request",
            "enotfound",
            "econnrefused",
            "econnreset",
        ],
        title: "The connection dropped",
        advice: "Check your internet, then send again.",
    },
    Known {
        signs: &["sandbox failed"],
        title: "The sandbox couldn't start",
        advice: "",
    },
];

const UNKNOWN: &str = "The agent hit an error";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Trouble {
    pub(crate) title: &'static str,
    pub(crate) advice: SharedString,
    pub(crate) said: SharedString,
}

impl Trouble {
    pub(crate) fn new(title: &'static str, advice: impl Into<SharedString>) -> Self {
        Self {
            title,
            advice: advice.into(),
            said: SharedString::default(),
        }
    }

    pub(crate) fn not_sent(advice: impl Into<SharedString>) -> Self {
        Self::new("Message not sent", advice)
    }

    pub(crate) fn because(self, said: impl Into<SharedString>) -> Self {
        Self {
            said: said.into(),
            ..self
        }
    }

    pub(crate) fn of_the_agent(error: String) -> Self {
        let lower = error.to_lowercase();
        KNOWN
            .iter()
            .find(|known| known.signs.iter().any(|sign| lower.contains(sign)))
            .map_or_else(
                || Self::new(UNKNOWN, ""),
                |known| Self::new(known.title, known.advice),
            )
            .because(error)
    }

    pub(crate) fn in_full(&self) -> SharedString {
        [self.title, &self.advice, &self.said]
            .into_iter()
            .filter(|words| !words.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
            .into()
    }

    pub(crate) fn line(&self) -> Option<SharedString> {
        if !self.advice.is_empty() {
            return Some(self.advice.clone());
        }
        let said = readable(&self.said);
        let fits = !said.is_empty() && !said.contains('\n') && said.chars().count() <= LONGEST_LINE;
        fits.then_some(said)
    }

    fn details(&self) -> Option<SharedString> {
        let said = readable(&self.said);
        (!said.is_empty() && self.line().as_ref() != Some(&said)).then_some(said)
    }

    pub(crate) fn words(
        &self,
        fold: Fold,
        (entry, part): (usize, usize),
    ) -> Vec<(TextId, SharedString)> {
        let details = self.details().filter(|_| fold == Fold::Open);
        [Some(self.title.into()), self.line(), details]
            .into_iter()
            .enumerate()
            .filter_map(|(line, words)| {
                let id = TextId {
                    entry,
                    part,
                    block: 0,
                    line,
                };
                Some((id, words?))
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fold {
    Folded,
    Open,
}

impl Fold {
    pub(crate) fn of(is_open: bool) -> Self {
        if is_open { Self::Open } else { Self::Folded }
    }
}

fn readable(said: &str) -> SharedString {
    let said = said.trim();
    let message = said
        .find('{')
        .and_then(|start| serde_json::from_str::<serde_json::Value>(&said[start..]).ok())
        .and_then(|reply| {
            ["/error/message", "/message", "/detail", "/error"]
                .iter()
                .find_map(|place| reply.pointer(place)?.as_str().map(str::to_owned))
        });
    message.unwrap_or_else(|| said.to_owned()).into()
}

pub(crate) fn trouble_pill(
    trouble: &Trouble,
    fold: Fold,
    (entry, shown, step): (usize, usize, usize),
    scope: &Scope,
) -> Div {
    let words = trouble.words(fold, (entry, shown));
    let words_at = |line: usize| {
        let (id, words) = words.iter().find(|(id, _)| id.line == line)?;
        Some(markdown::selectable(words.clone(), *id, scope))
    };
    let has_details = trouble.details().is_some();
    let act = scope.act.clone();
    let details_button = has_details.then(|| {
        let label = match fold {
            Fold::Folded => "Details",
            Fold::Open => "Hide",
        };
        pill_button(
            SharedString::from(format!("trouble-details-{entry}-{step}")),
            label.into(),
        )
        .debug_selector(|| "trouble-details".to_owned())
        .on_click(move |_, window, cx| act(entry, Act::Toggle(step), window, cx))
    });
    let pill = div()
        .debug_selector(|| "trouble".to_owned())
        .min_h(px(34.))
        .max_w_full()
        .pl(px(13.))
        .pr(px(if has_details { 4. } else { 15. }))
        .flex()
        .items_center()
        .gap(px(9.))
        .rounded(px(17.))
        .border_1()
        .border_color(theme::glass_rim())
        .bg(theme::floating())
        .child(
            div()
                .flex_none()
                .child(Icon::ALERT.render(15., theme::coral())),
        )
        .child(
            div()
                .min_w_0()
                .py(px(6.))
                .flex()
                .flex_wrap()
                .gap_x(px(8.))
                .children(words_at(0).map(|title| {
                    title
                        .debug_selector(|| "trouble-title".to_owned())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme::text())
                }))
                .children(words_at(1).map(|line| {
                    line.debug_selector(|| "trouble-line".to_owned())
                        .min_w_0()
                        .text_color(theme::text_soft())
                })),
        )
        .children(details_button);
    div()
        .py(px(4.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .text_size(px(TEXT))
        .line_height(px(LINE))
        .child(div().flex().child(pill))
        .when_some(words_at(2), |column, details| {
            column.child(
                div()
                    .id(SharedString::from(format!("trouble-said-{entry}-{step}")))
                    .debug_selector(|| "trouble-said".to_owned())
                    .max_h(px(DETAILS_HEIGHT))
                    .overflow_y_scroll()
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(theme::divider())
                    .text_color(theme::text_soft())
                    .child(details),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(error: &str) -> Trouble {
        Trouble::of_the_agent(error.to_owned())
    }

    #[test]
    fn common_errors_say_what_to_do_and_keep_the_agents_words() {
        for (error, title) in [
            ("Overloaded", "The agent's service is busy"),
            (
                "unexpected status 401 Unauthorized",
                "The agent isn't signed in",
            ),
            (
                "stream disconnected before completion",
                "The connection dropped",
            ),
            ("Prompt is too long", "This chat is too long for the model"),
            ("no such model", "This model isn't available"),
        ] {
            let trouble = agent(error);
            assert_eq!(trouble.title, title);
            assert!(!trouble.advice.is_empty());
            assert_eq!(trouble.details().as_deref(), Some(error));
        }
    }

    #[test]
    fn an_unknown_short_error_is_the_line_and_has_no_details() {
        let trouble = agent("The disk is full");
        assert_eq!(trouble.title, "The agent hit an error");
        assert_eq!(trouble.line().as_deref(), Some("The disk is full"));
        assert_eq!(trouble.details(), None);
    }

    #[test]
    fn a_long_error_waits_behind_the_button() {
        let long = "first\nsecond";
        let trouble = agent(long);
        assert_eq!(trouble.line(), None);
        assert_eq!(trouble.words(Fold::Folded, (0, 0)).len(), 1);
        let open = trouble.words(Fold::Open, (0, 0));
        assert_eq!(open.last().map(|(_, words)| words.as_ref()), Some(long));
    }

    #[test]
    fn the_message_is_read_out_of_an_api_reply() {
        let reply = r#"API Error: 400 {"error":{"type":"x","message":"Pick a shorter name"}}"#;
        assert_eq!(readable(reply), "Pick a shorter name");
        assert_eq!(readable("fn main() { broken"), "fn main() { broken");
        assert_eq!(
            agent(reply).in_full(),
            format!("The agent hit an error\n{reply}")
        );
    }
}
