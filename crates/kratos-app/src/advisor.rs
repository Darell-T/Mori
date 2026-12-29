use chrono::{DateTime, Local};
use gpui::{
    Anchor, Context, Div, EventEmitter, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, point, prelude::FluentBuilder as _, px,
};
use kratos_protocol::{AdvisorLooks, AdvisorStatus, ChatAdvisor, RequiredText};

use crate::{
    engine,
    escape::back_to_typing,
    menu::{self, MenuState},
    provider::{Model, ModelIcon, Provider},
    theme,
    threads::ThreadId,
    usage,
};

const TEXT: f32 = 12.5;

pub(crate) struct TurnAdvisorOff(pub(crate) ThreadId);

pub(crate) const ADVISOR: &str = "Advisor";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Switch {
    On,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Switched {
    #[default]
    NotLately,
    To(Switch),
    Failed,
}

impl Switched {
    pub(crate) fn hint(self) -> Option<&'static str> {
        match self {
            Self::NotLately => None,
            Self::To(Switch::On) => Some("The advisor is on in this chat"),
            Self::To(Switch::Off) => Some("The advisor is off in this chat"),
            Self::Failed => Some("The advisor wasn't changed, so try again"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AdvisorInChat {
    pub(crate) switch: Switch,
    pub(crate) status: AdvisorStatus,
    pub(crate) switched: Switched,
}

impl Default for AdvisorInChat {
    fn default() -> Self {
        Self {
            switch: Switch::Off,
            status: AdvisorStatus::Away,
            switched: Switched::default(),
        }
    }
}

impl AdvisorInChat {
    pub(crate) fn read(&mut self, saved: ChatAdvisor) {
        self.switch = if saved.is_on { Switch::On } else { Switch::Off };
        self.status = saved.status;
    }

    pub(crate) fn other(&self) -> Switch {
        match self.switch {
            Switch::On => Switch::Off,
            Switch::Off => Switch::On,
        }
    }

    pub(crate) fn runs_on(&self) -> Option<Provider> {
        match &self.status {
            AdvisorStatus::Watching { provider, .. }
            | AdvisorStatus::CannotWatch { provider, .. } => {
                Some(engine::subscription_of(*provider))
            }
            AdvisorStatus::Away => None,
        }
    }

    pub(crate) fn model_on(&self, agent: Provider) -> Option<Model> {
        match &self.status {
            AdvisorStatus::Watching {
                provider,
                model: Some(model),
            } if engine::subscription_of(*provider) == agent => {
                Some(agent.model_known_as(model.as_str()))
            }
            AdvisorStatus::Watching { .. }
            | AdvisorStatus::CannotWatch { .. }
            | AdvisorStatus::Away => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Work {
    Running,
    Over,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AdvisorIndicator {
    Watching,
    CannotWatch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AdvisorDisplay {
    indicator: AdvisorIndicator,
    icon: ModelIcon,
    words: SharedString,
    runs_on: SharedString,
    about: SharedString,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChatAdvisorDisplay {
    pub(crate) chat: ThreadId,
    pub(crate) display: AdvisorDisplay,
}

pub(crate) struct AdvisorLabel {
    shown: Option<ChatAdvisorDisplay>,
    menu: MenuState,
    rows: FocusHandle,
}

impl EventEmitter<TurnAdvisorOff> for AdvisorLabel {}

pub(crate) fn advisor_display(
    status: &AdvisorStatus,
    looks: AdvisorLooks,
    work: Work,
    now: &DateTime<Local>,
) -> Option<AdvisorDisplay> {
    if (looks, work) == (AdvisorLooks::AfterEveryStep, Work::Over) {
        return None;
    }
    match status {
        AdvisorStatus::Away => None,
        AdvisorStatus::Watching { provider, model } => {
            let agent = engine::subscription_of(*provider);
            Some(AdvisorDisplay {
                indicator: AdvisorIndicator::Watching,
                icon: agent.icon_running(
                    model
                        .as_ref()
                        .map(|model| agent.model_known_as(model.as_str())),
                ),
                words: "Advisor is watching".into(),
                runs_on: model_name(agent, model.as_ref()),
                about: "Reads along and speaks up only when something looks wrong.".into(),
            })
        }
        AdvisorStatus::CannotWatch {
            provider,
            why,
            until,
        } => {
            let agent = engine::subscription_of(*provider);
            let until = until
                .as_ref()
                .map(|until| DateTime::<Local>::from(until.instant()));
            let words = match until {
                Some(until) if until <= *now => return None,
                Some(until) => {
                    let time = usage::reset_time(&until, now);
                    format!("Advisor can't watch until {time}").into()
                }
                None => "Advisor can't watch".into(),
            };
            Some(AdvisorDisplay {
                indicator: AdvisorIndicator::CannotWatch,
                icon: agent.icon(),
                words,
                runs_on: agent.name().into(),
                about: why.clone().into(),
            })
        }
    }
}

pub(crate) fn mark(display: &AdvisorDisplay) -> Div {
    let color = match display.indicator {
        AdvisorIndicator::Watching => theme::text_muted(),
        AdvisorIndicator::CannotWatch => theme::orange(),
    };
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .text_color(color)
        .child(display.icon.logo(12.))
        .child(display.words.clone())
}

impl AdvisorLabel {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            shown: None,
            menu: MenuState::Closed,
            rows: cx.focus_handle(),
        }
    }

    pub(crate) fn show(&mut self, shown: Option<ChatAdvisorDisplay>) {
        if self.shown != shown {
            self.menu = MenuState::Closed;
            self.shown = shown;
        }
    }

    pub(crate) fn is_shown(&self) -> bool {
        self.shown.is_some()
    }

    fn turn_off(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = MenuState::Closed;
        if let Some(shown) = &self.shown {
            cx.emit(TurnAdvisorOff(shown.chat));
        }
        back_to_typing(window, cx);
        cx.notify();
    }
}

fn model_name(agent: Provider, model: Option<&RequiredText>) -> SharedString {
    model.map_or_else(
        || agent.name().into(),
        |model| agent.model_known_as(model.as_str()).label(),
    )
}

fn about(display: &AdvisorDisplay) -> Div {
    div()
        .px(px(9.))
        .py(px(7.))
        .flex()
        .flex_col()
        .gap(px(3.))
        .whitespace_normal()
        .child(
            div()
                .text_color(theme::text())
                .child(display.runs_on.clone()),
        )
        .child(
            div()
                .text_color(theme::text_muted())
                .child(display.about.clone()),
        )
}

impl Render for AdvisorLabel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(shown) = &self.shown else {
            return div();
        };
        let mark = mark(&shown.display).text_size(px(TEXT));
        let is_open = self.menu == MenuState::Open;
        let opening = cx.weak_entity();
        let button = div()
            .id("advisor-label")
            .debug_selector(|| "advisor-label".to_owned())
            .px(px(6.))
            .rounded(px(6.))
            .cursor_pointer()
            .when(is_open, |button| button.bg(theme::hover()))
            .hover(|style| style.bg(theme::hover()))
            .child(mark);
        let button = menu::opens_menu(button, is_open, &self.rows, move |_, cx| {
            opening
                .update(cx, |label, cx| {
                    label.menu = MenuState::Open;
                    cx.notify();
                })
                .ok();
        });
        let off = menu::choice("turn-advisor-off", None, "Turn off in this chat", false)
            .debug_selector(|| "turn-advisor-off".to_owned())
            .on_click(cx.listener(|label, _, window, cx| label.turn_off(window, cx)))
            .into_any_element();
        let menu = is_open.then(|| {
            let about = about(&shown.display).into_any_element();
            let rows = menu::arrow_key_rows(&self.rows, [off]);
            menu::corner_popover(
                "advisor-menu",
                Anchor::BottomRight,
                point(px(0.), px(-6.)),
                260.,
                cx.listener(|label, _, _, cx| {
                    label.menu = MenuState::Closed;
                    cx.notify();
                }),
                [about, rows],
            )
        });
        div().relative().flex_none().child(button).children(menu)
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;
    use kratos_protocol::Timestamp;

    use super::*;
    use crate::provider::Maker;

    fn cannot_watch(until: Option<&DateTime<Local>>) -> AdvisorStatus {
        AdvisorStatus::CannotWatch {
            provider: kratos_protocol::Provider::Codex,
            why: "Its plan is used up".into(),
            until: until.map(|until| {
                serde_json::from_value::<Timestamp>(serde_json::json!(
                    until.to_utc().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
                ))
                .expect("a time")
            }),
        }
    }

    #[test]
    fn it_speaks_only_while_it_watches_or_cannot() {
        use AdvisorLooks::{AfterEveryStep, WhenTaskEnds};
        let now = Local.with_ymd_and_hms(2026, 12, 26, 13, 0, 0).unwrap();
        let later = now + chrono::TimeDelta::minutes(200);
        let past = now - chrono::TimeDelta::minutes(5);
        let watching = AdvisorStatus::Watching {
            provider: kratos_protocol::Provider::Codex,
            model: None,
        };
        let (yes, no) = (Some("Advisor is watching"), Some("Advisor can't watch"));
        let until = Some("Advisor can't watch until 4:20 PM");
        for (status, looks, work, words) in [
            (AdvisorStatus::Away, AfterEveryStep, Work::Running, None),
            (AdvisorStatus::Away, WhenTaskEnds, Work::Over, None),
            (watching.clone(), AfterEveryStep, Work::Running, yes),
            (watching.clone(), AfterEveryStep, Work::Over, None),
            (watching, WhenTaskEnds, Work::Over, yes),
            (cannot_watch(None), AfterEveryStep, Work::Running, no),
            (cannot_watch(None), AfterEveryStep, Work::Over, None),
            (cannot_watch(Some(&later)), WhenTaskEnds, Work::Over, until),
            (cannot_watch(Some(&past)), WhenTaskEnds, Work::Over, None),
        ] {
            let shown = advisor_display(&status, looks, work, &now)
                .map(|display| display.words.to_string());
            assert_eq!(shown.as_deref(), words, "{status:?}, {looks:?}, {work:?}");
        }
    }

    #[test]
    fn a_model_kratos_does_not_know_keeps_its_own_name() {
        let model = RequiredText::new("gpt-9-unheard-of");
        assert_eq!(
            model_name(Provider::OpenAi, model.as_ref()),
            "gpt-9-unheard-of"
        );
        assert_eq!(model_name(Provider::OpenAi, None), Provider::OpenAi.name());
    }

    #[test]
    fn it_shows_who_made_the_model_it_runs_on() {
        let now = Local.with_ymd_and_hms(2026, 12, 26, 13, 0, 0).unwrap();
        let status = AdvisorStatus::Watching {
            provider: kratos_protocol::Provider::Antigravity,
            model: RequiredText::new("claude-opus-5-5"),
        };
        let shown = advisor_display(&status, AdvisorLooks::AfterEveryStep, Work::Running, &now)
            .expect("it watches");
        assert_eq!(shown.icon, ModelIcon::Maker(Maker::Claude));
        assert_eq!(shown.runs_on, "Opus 5.5 in Antigravity");
    }
}
