use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, App, Div, InteractiveElement, IntoElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, Window, div, point, px,
};

use kratos_protocol::HelperId;

use crate::{
    assets::Icon,
    menu, theme,
    ui::{self, WindowAction, hint},
};

pub(crate) const WIDTH: f32 = 620.;
pub(crate) const NARROWEST: f32 = 340.;
pub(crate) const NARROWEST_WITH_TWO_VIEWS: f32 = 600.;
const HEADER: f32 = 38.;
const HEADER_BUTTON: f32 = 26.;
const PLAN_TAB_WIDTH: f32 = 56.;
const SIDE_CHAT_TAB_WIDTH: f32 = 84.;
const FOLLOW_HINT: &str = "Show each file as the agent edits it";
const SPLIT_HINT: &str = "Show two tabs next to each other";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PanelTab {
    Plan,
    Changes,
    Files,
    SideChat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SideChatTab {
    Hidden,
    InUse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThreadPlan {
    None,
    Written,
}

impl PanelTab {
    fn label(self) -> &'static str {
        match self {
            Self::Plan => "Plan",
            Self::Changes => "Changes",
            Self::Files => "Files",
            Self::SideChat => "Side chat",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Plan => "panel-plan",
            Self::Changes => "panel-changes",
            Self::Files => "panel-files",
            Self::SideChat => "panel-side-chat",
        }
    }

    fn companion(self) -> Self {
        match self {
            Self::Changes => Self::Files,
            Self::Plan | Self::Files | Self::SideChat => Self::Changes,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PanelView {
    Tabs,
    AllHelpers,
    Helper(HelperId),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Views {
    #[default]
    One,
    Two,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FollowAgent {
    #[default]
    On,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ToolsMenu {
    #[default]
    Closed,
    Open,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SidePanel {
    pub(crate) tab: PanelTab,
    pub(crate) views: Views,
    pub(crate) follow: FollowAgent,
    pub(crate) tools: ToolsMenu,
}

impl Default for SidePanel {
    fn default() -> Self {
        Self {
            tab: PanelTab::Changes,
            views: Views::default(),
            follow: FollowAgent::default(),
            tools: ToolsMenu::default(),
        }
    }
}

impl SidePanel {
    pub(crate) fn second(self) -> Option<PanelTab> {
        match self.views {
            Views::One => None,
            Views::Two => Some(self.tab.companion()),
        }
    }

    pub(crate) fn shows(self, tab: PanelTab) -> bool {
        self.tab == tab || self.second() == Some(tab)
    }

    pub(crate) fn show(&mut self, tab: PanelTab) {
        if !self.shows(tab) {
            self.tab = tab;
        }
    }

    pub(crate) fn follows_agent(self) -> bool {
        self.follow == FollowAgent::On && !self.shows(PanelTab::SideChat)
    }

    pub(crate) fn leave_side_chat(&mut self) {
        if self.tab == PanelTab::SideChat {
            self.tab = PanelTab::Changes;
        }
    }

    pub(crate) fn keep_to(&mut self, plan: ThreadPlan) {
        if self.tab == PanelTab::Plan && plan == ThreadPlan::None {
            self.tab = PanelTab::Changes;
        }
    }

    pub(crate) fn act(&mut self, act: PanelAct) {
        self.tools = match (act, self.tools) {
            (PanelAct::ToggleTools, ToolsMenu::Closed) => ToolsMenu::Open,
            _ => ToolsMenu::Closed,
        };
        match act {
            PanelAct::ToggleTools | PanelAct::CloseTools => {}
            PanelAct::Show(tab) => self.tab = tab,
            PanelAct::ToggleSplit => {
                self.views = match self.views {
                    Views::One => Views::Two,
                    Views::Two => Views::One,
                };
            }
            PanelAct::ToggleFollow => {
                self.follow = match self.follow {
                    FollowAgent::On => FollowAgent::Off,
                    FollowAgent::Off => FollowAgent::On,
                };
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PanelAct {
    Show(PanelTab),
    ToggleSplit,
    ToggleFollow,
    ToggleTools,
    CloseTools,
}

pub(crate) struct Header {
    pub(crate) panel: SidePanel,
    pub(crate) plan: ThreadPlan,
    pub(crate) side_chat: SideChatTab,
    pub(crate) changed: usize,
    pub(crate) size: PanelSize,
    pub(crate) width: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PanelSize {
    Beside,
    Full,
}

type OnPanelAct = Rc<dyn Fn(PanelAct, &mut Window, &mut App)>;

pub(crate) struct Actions {
    pub(crate) act: OnPanelAct,
    pub(crate) toggle_full: WindowAction,
    pub(crate) close: WindowAction,
}

impl Header {
    fn has_room_for_words(&self) -> bool {
        let plan = match self.plan {
            ThreadPlan::Written => PLAN_TAB_WIDTH,
            ThreadPlan::None => 0.,
        };
        let side_chat = match self.side_chat {
            SideChatTab::InUse => SIDE_CHAT_TAB_WIDTH,
            SideChatTab::Hidden => 0.,
        };
        self.width >= NARROWEST + plan + side_chat
    }
}

pub(crate) fn header(header: &Header, actions: Actions) -> impl IntoElement {
    let panel = header.panel;
    let tab = |tab: PanelTab, count: usize| {
        let act = actions.act.clone();
        tab_button(tab, panel.shows(tab), count)
            .on_click(move |_, window, cx| act(PanelAct::Show(tab), window, cx))
    };
    let has_words = header.has_room_for_words();
    let tabs = div()
        .h_full()
        .flex()
        .flex_none()
        .items_center()
        .when(has_words, |tabs| tabs.gap(px(4.)))
        .when(header.plan == ThreadPlan::Written, |tabs| {
            tabs.child(tab(PanelTab::Plan, 0))
        })
        .child(tab(PanelTab::Changes, header.changed))
        .child(tab(PanelTab::Files, 0))
        .when(header.side_chat == SideChatTab::InUse, |tabs| {
            tabs.child(tab(PanelTab::SideChat, 0))
        });
    let close = actions.close.clone();
    div()
        .h(px(HEADER))
        .flex_none()
        .px(px(6.))
        .flex()
        .items_center()
        .gap(px(4.))
        .border_b_1()
        .border_color(theme::divider())
        .text_size(px(12.5))
        .child(tabs)
        .child(div().flex_1())
        .map(|header_row| {
            if has_words {
                header_row.children(tools(header, &actions))
            } else {
                header_row.child(tools_menu(header, &actions))
            }
        })
        .child(
            icon_button("close-panel", Icon::X)
                .tooltip(hint("Close the panel (Esc)"))
                .on_click(move |_, window, cx| close(window, cx)),
        )
}

fn resizing(size: PanelSize) -> (Icon, &'static str) {
    match size {
        PanelSize::Beside => (Icon::MAXIMIZE, "Fill the window"),
        PanelSize::Full => (Icon::MINIMIZE, "Back beside the chat"),
    }
}

fn tools(header: &Header, actions: &Actions) -> [AnyElement; 3] {
    let panel = header.panel;
    let press = |to: PanelAct| {
        let act = actions.act.clone();
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| act(to, window, cx)
    };
    let (resize_icon, resize_hint) = resizing(header.size);
    let toggle_full = actions.toggle_full.clone();
    [
        word_toggle("follow-agent", "Follow", panel.follow == FollowAgent::On)
            .tooltip(hint(FOLLOW_HINT))
            .on_click(press(PanelAct::ToggleFollow))
            .into_any_element(),
        word_toggle("split-panel", "Split", panel.views == Views::Two)
            .tooltip(hint(SPLIT_HINT))
            .on_click(press(PanelAct::ToggleSplit))
            .into_any_element(),
        icon_button("resize-panel", resize_icon)
            .tooltip(hint(resize_hint))
            .on_click(move |_, window, cx| toggle_full(window, cx))
            .into_any_element(),
    ]
}

fn tools_menu(header: &Header, actions: &Actions) -> impl IntoElement {
    let panel = header.panel;
    let press = |to: PanelAct| {
        let act = actions.act.clone();
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| act(to, window, cx)
    };
    let (resize_icon, resize_words) = resizing(header.size);
    let toggle_full = actions.toggle_full.clone();
    let close = actions.act.clone();
    let follow = menu::choice(
        "follow-agent",
        None,
        "Follow the agent",
        panel.follow == FollowAgent::On,
    )
    .debug_selector(|| "follow-agent".to_owned())
    .on_click(press(PanelAct::ToggleFollow));
    let split = menu::choice(
        "split-panel",
        None,
        "Show two tabs",
        panel.views == Views::Two,
    )
    .debug_selector(|| "split-panel".to_owned())
    .on_click(press(PanelAct::ToggleSplit));
    let resize = menu::item("resize-panel")
        .debug_selector(|| "resize-panel".to_owned())
        .on_click(move |_, window, cx| toggle_full(window, cx))
        .child(resize_words)
        .child(div().flex_1())
        .child(resize_icon.render(13., theme::text_muted()));
    div()
        .relative()
        .flex_none()
        .child(
            icon_button("panel-tools", Icon::MORE)
                .tooltip(hint("More for this panel"))
                .on_click(press(PanelAct::ToggleTools)),
        )
        .when(panel.tools == ToolsMenu::Open, |button| {
            button.child(menu::corner_popover(
                "panel-tools-menu",
                Anchor::TopRight,
                point(px(0.), px(30.)),
                200.,
                move |_, window, cx| close(PanelAct::CloseTools, window, cx),
                [
                    follow.into_any_element(),
                    split.into_any_element(),
                    resize.into_any_element(),
                ],
            ))
        })
}

pub(crate) fn body(first: AnyElement, second: Option<AnyElement>) -> Div {
    let view = |content: AnyElement| div().flex_1().min_w_0().min_h_0().child(content);
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .child(view(first))
        .children(second.map(|second| view(second).border_l_1().border_color(theme::divider())))
}

fn tab_button(tab: PanelTab, shown: bool, count: usize) -> Stateful<Div> {
    div()
        .id(tab.id())
        .debug_selector(move || tab.id().to_owned())
        .h_full()
        .px(px(7.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .border_b_2()
        .border_color(if shown {
            theme::text()
        } else {
            gpui::transparent_black().into()
        })
        .text_color(if shown {
            theme::text()
        } else {
            theme::text_muted()
        })
        .cursor_pointer()
        .hover(|style| style.text_color(theme::text()))
        .child(tab.label())
        .when(count > 0, |tab| {
            tab.child(
                div()
                    .font_family(theme::MONO_FONT)
                    .text_size(px(10.5))
                    .text_color(theme::text_faint())
                    .child(count.to_string()),
            )
        })
}

fn word_toggle(id: &'static str, label: &'static str, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .h(px(24.))
        .px(px(8.))
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(6.))
        .text_size(px(12.))
        .cursor_pointer()
        .map(|button| {
            if on {
                button.bg(theme::on_glass()).text_color(theme::text())
            } else {
                button.text_color(theme::text_muted())
            }
        })
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
        .child(label)
}

fn icon_button(id: &'static str, icon: Icon) -> Stateful<Div> {
    ui::icon_button(id, HEADER_BUTTON, 6.)
        .debug_selector(move || id.to_owned())
        .child(icon.render(13., theme::text_muted()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_never_shows_more_than_two_panes() {
        let every_act = [
            PanelAct::Show(PanelTab::Files),
            PanelAct::ToggleSplit,
            PanelAct::Show(PanelTab::Changes),
            PanelAct::Show(PanelTab::Plan),
            PanelAct::Show(PanelTab::SideChat),
            PanelAct::ToggleFollow,
            PanelAct::Show(PanelTab::Files),
            PanelAct::ToggleSplit,
        ];
        let mut panel = SidePanel::default();
        for act in every_act {
            panel.act(act);
            let tabs = [
                PanelTab::Plan,
                PanelTab::Changes,
                PanelTab::Files,
                PanelTab::SideChat,
            ];
            let shown = tabs.into_iter().filter(|tab| panel.shows(*tab)).count();
            let expected = match panel.views {
                Views::One => 1,
                Views::Two => 2,
            };
            assert_eq!(shown, expected, "after {act:?}");
            assert_ne!(panel.second(), Some(panel.tab), "one tab never shows twice");
        }
    }

    #[test]
    fn split_puts_the_changes_beside_the_plan() {
        let mut panel = SidePanel::default();
        panel.act(PanelAct::Show(PanelTab::Plan));
        panel.act(PanelAct::ToggleSplit);
        assert_eq!(panel.tab, PanelTab::Plan);
        assert_eq!(panel.second(), Some(PanelTab::Changes));
    }

    #[test]
    fn asking_for_a_tab_already_on_screen_moves_nothing() {
        let mut panel = SidePanel {
            views: Views::Two,
            ..SidePanel::default()
        };
        let before = panel;
        panel.show(PanelTab::Files);
        assert_eq!(panel, before);
    }
}
