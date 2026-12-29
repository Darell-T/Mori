use std::collections::BTreeSet;

use gpui::{
    AnyElement, App, Div, FontWeight, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Rgba, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, px,
};
use serde::{Deserialize, Serialize};

use crate::{
    assets::Icon,
    frost::{drop_shadow, floating_card},
    menu, theme,
};

const IN_TITLE_BAR_HEIGHT: f32 = 26.;
const IN_TITLE_BAR_MAX_WIDTH: f32 = 300.;
pub(crate) const ON_DESKTOP_HEIGHT: f32 = 44.;
const ON_DESKTOP_MARK: f32 = 16.;
const ON_DESKTOP_GAP: f32 = 10.;
const ON_DESKTOP_PADDING: f32 = 17.;
pub(crate) const ON_DESKTOP_TEXT: f32 = 14.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Headline {
    Finished,
    StoppedWithError,
    NeedsApproval,
    HasQuestion,
    HasPlan,
}

impl Headline {
    pub(crate) fn needs_you(self) -> bool {
        self != Self::Finished
    }

    fn mark(self) -> (Icon, Rgba) {
        match self {
            Self::Finished => (Icon::CHECK, theme::green()),
            Self::StoppedWithError => (Icon::ALERT, theme::coral()),
            Self::NeedsApproval => (Icon::SHIELD, theme::text()),
            Self::HasQuestion => (Icon::QUESTION, theme::text()),
            Self::HasPlan => (Icon::PLAN, theme::text()),
        }
    }

    fn about_one(self) -> &'static str {
        match self {
            Self::Finished => "finished",
            Self::StoppedWithError => "stopped with an error",
            Self::NeedsApproval => "needs your approval",
            Self::HasQuestion => "has a question",
            Self::HasPlan => "has a plan to read",
        }
    }

    fn about_several(self) -> &'static str {
        match self {
            Self::Finished => "finished",
            Self::StoppedWithError => "stopped with an error",
            Self::NeedsApproval => "need your approval",
            Self::HasQuestion => "have a question",
            Self::HasPlan => "have a plan to read",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum NoticeSwitch {
    Finished,
    NeedsYou,
    Sound,
}

impl NoticeSwitch {
    const ALL: [Self; 3] = [Self::Finished, Self::NeedsYou, Self::Sound];

    pub(crate) fn offered() -> &'static [Self] {
        if cfg!(windows) {
            &Self::ALL
        } else {
            &Self::ALL[..2]
        }
    }

    pub(crate) fn saved_as(self) -> &'static str {
        match self {
            Self::Finished => "finished",
            Self::NeedsYou => "needsYou",
            Self::Sound => "sound",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Finished => "When an agent finishes",
            Self::NeedsYou => "When an agent needs you",
            Self::Sound => "Play a sound",
        }
    }

    pub(crate) fn detail(self) -> &'static str {
        match self {
            Self::Finished => "",
            Self::NeedsYou => "An approval, a question, a plan or an error.",
            Self::Sound => "Only when you're in another app.",
        }
    }

    fn covering(headline: Headline) -> Self {
        if headline.needs_you() {
            Self::NeedsYou
        } else {
            Self::Finished
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Vec<String>", into = "Vec<String>")]
pub(crate) struct NoticeSwitches(BTreeSet<NoticeSwitch>);

impl Default for NoticeSwitches {
    fn default() -> Self {
        Self([NoticeSwitch::Finished, NoticeSwitch::NeedsYou].into())
    }
}

impl From<Vec<String>> for NoticeSwitches {
    fn from(names: Vec<String>) -> Self {
        let is_named = |switch: &NoticeSwitch| names.iter().any(|name| name == switch.saved_as());
        Self(NoticeSwitch::ALL.into_iter().filter(is_named).collect())
    }
}

impl From<NoticeSwitches> for Vec<String> {
    fn from(switches: NoticeSwitches) -> Self {
        let name = |switch: NoticeSwitch| switch.saved_as().to_owned();
        switches.0.into_iter().map(name).collect()
    }
}

impl NoticeSwitches {
    pub(crate) fn is_on(&self, switch: NoticeSwitch) -> bool {
        self.0.contains(&switch)
    }

    pub(crate) fn toggle(&mut self, switch: NoticeSwitch) {
        if !self.0.remove(&switch) {
            self.0.insert(switch);
        }
    }

    pub(crate) fn tells(&self, headline: Headline) -> bool {
        self.is_on(NoticeSwitch::covering(headline))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Notice {
    pub(crate) headline: Headline,
    pub(crate) who: SharedString,
    pub(crate) what: SharedString,
}

impl Notice {
    pub(crate) fn about(headline: Headline, titles: &[SharedString]) -> Option<Self> {
        let (who, what) = match titles {
            [] => return None,
            [title] => (title.clone(), headline.about_one()),
            several => (
                format!("{} chats", several.len()).into(),
                headline.about_several(),
            ),
        };
        Some(Self {
            headline,
            who,
            what: what.into(),
        })
    }

    pub(crate) fn outside_kratos(self) -> Self {
        Self {
            what: format!("{} in Kratos", self.what).into(),
            ..self
        }
    }

    fn mark(&self, size: f32) -> AnyElement {
        let (icon, color) = self.headline.mark();
        icon.render(size, color).into_any_element()
    }
}

pub(crate) fn pill_words(mark: AnyElement, strong: SharedString, rest: SharedString) -> Div {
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

pub(crate) fn in_title_bar(
    notice: &Notice,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let words = pill_words(notice.mark(13.), notice.who.clone(), notice.what.clone())
        .h(px(IN_TITLE_BAR_HEIGHT))
        .max_w(px(IN_TITLE_BAR_MAX_WIDTH))
        .px(px(11.))
        .text_size(px(12.5));
    div()
        .id("notice")
        .debug_selector(|| "notice".to_owned())
        .occlude()
        .min_w_0()
        .mr(px(8.))
        .cursor_pointer()
        .on_click(move |_, window, cx| on_press(window, cx))
        .child(floating_card(
            IN_TITLE_BAR_HEIGHT / 2.,
            drop_shadow(2., 6., 0.2),
            words,
        ))
        .into_any_element()
}

pub(crate) fn desktop_width(who_and_what: f32) -> f32 {
    let around = ON_DESKTOP_PADDING * 2. + ON_DESKTOP_MARK + ON_DESKTOP_GAP * 2.;
    (who_and_what + around).ceil()
}

pub(crate) fn on_desktop(
    notice: &Notice,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    pill_words(
        notice.mark(ON_DESKTOP_MARK),
        notice.who.clone(),
        notice.what.clone(),
    )
    .id("desktop-notice")
    .debug_selector(|| "desktop-notice".to_owned())
    .size_full()
    .px(px(ON_DESKTOP_PADDING))
    .rounded_full()
    .border_1()
    .border_color(theme::glass_rim())
    .bg(menu::surface())
    .font_family(theme::UI_FONT)
    .text_size(px(ON_DESKTOP_TEXT))
    .cursor_pointer()
    .on_click(move |_, window, cx| on_press(window, cx))
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(headline: Headline, titles: &[&str]) -> Option<String> {
        let titles: Vec<SharedString> = titles
            .iter()
            .map(|title| (*title).to_owned().into())
            .collect();
        Notice::about(headline, &titles).map(|notice| format!("{} {}", notice.who, notice.what))
    }

    #[test]
    fn saved_switches_come_back_and_unknown_ones_are_skipped() {
        let mut switches = NoticeSwitches::default();
        switches.toggle(NoticeSwitch::Finished);
        switches.toggle(NoticeSwitch::Sound);
        let saved = serde_json::to_string(&switches).unwrap();
        assert_eq!(saved, r#"["needsYou","sound"]"#);
        assert_eq!(
            serde_json::from_str::<NoticeSwitches>(&saved).unwrap(),
            switches
        );
        let newer: NoticeSwitches = serde_json::from_str(r#"["sound","later"]"#).unwrap();
        assert!(newer.is_on(NoticeSwitch::Sound) && !newer.is_on(NoticeSwitch::Finished));
    }

    #[test]
    fn a_notice_names_one_chat_and_counts_several() {
        let one = said(Headline::NeedsApproval, &["Smaller rows"]);
        assert_eq!(one.as_deref(), Some("Smaller rows needs your approval"));
        let several = said(Headline::NeedsApproval, &["a", "b", "c"]);
        assert_eq!(several.as_deref(), Some("3 chats need your approval"));
        assert_eq!(said(Headline::Finished, &[]), None);
    }
}
