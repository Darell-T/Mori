use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, Window, div, px,
};

pub(crate) mod launcher;
pub(crate) mod presets;
pub(crate) mod strip;
mod tabs;

pub(crate) use tabs::{CloseOutcome, FileKeep, Launcher, PanelTab, SidePanel, TabSlot};

use crate::{
    assets::Icon, file_icon::FileIcon, provider::ModelIcon, saved::PanelAction, theme,
    ui::WindowAction,
};

pub(crate) const WIDTH: f32 = 620.;
pub(crate) const NARROWEST: f32 = 340.;
pub(crate) const NARROWEST_WITH_TWO_VIEWS: f32 = 600.;
const DOT: f32 = 7.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PanelAct {
    Show(PanelTab),
    Beside(PanelTab),
    Close(PanelTab),
    Launch(Launcher),
    Unpair,
    OpenTerminal,
    Action(ActionAct),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActionAct {
    Run(usize),
    Remove(usize),
    PutBack,
    Write,
    Keep(PanelAction),
    KeepWritten,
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
}

impl Actions {
    fn press(&self, to: PanelAct) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<> {
        let act = self.act.clone();
        move |_, window, cx| act(to.clone(), window, cx)
    }

    fn press_inside(&self, to: PanelAct) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<> {
        let act = self.act.clone();
        move |_, window, cx| {
            cx.stop_propagation();
            act(to.clone(), window, cx);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    Icon(Icon),
    Model(ModelIcon),
    File(SharedString),
}

impl Mark {
    fn render(&self, size: f32, color: gpui::Rgba) -> AnyElement {
        match self {
            Self::Icon(icon) => icon.render(size, color).into_any_element(),
            Self::Model(icon) => icon.logo(size),
            Self::File(name) => FileIcon::file(name).render(size).into_any_element(),
        }
    }
}

impl PanelTab {
    pub(crate) fn label(&self) -> SharedString {
        match self {
            Self::Plan => "Plan".into(),
            Self::Changes => "Changes".into(),
            Self::Files => "Files".into(),
            Self::SideChat => "Side chat".into(),
            Self::Helpers => "Helpers".into(),
            Self::Helper(_) => "Helper".into(),
            Self::Follow => "Follow".into(),
            Self::File { path, .. } => path.rsplit('/').next().unwrap_or(path).to_owned().into(),
        }
    }

    pub(crate) fn mark(&self) -> Mark {
        Mark::Icon(match self {
            Self::File { .. } => return Mark::File(self.label()),
            Self::Plan => Icon::PLAN,
            Self::Changes => Icon::DIFF,
            Self::Files => Icon::FOLDER,
            Self::SideChat => Icon::THOUGHT,
            Self::Helpers | Self::Helper(_) => Icon::USERS,
            Self::Follow => Icon::EYE,
        })
    }

    fn id(&self) -> String {
        match self {
            Self::File { path, .. } => format!("panel-file-{path}"),
            Self::Helper(id) => format!("panel-helper-{}", id.as_str()),
            _ => format!("panel-{}", self.label().to_lowercase().replace(' ', "-")),
        }
    }
}

pub(crate) fn needs_you_dot() -> Div {
    dot(theme::orange())
}

fn dot(color: gpui::Rgba) -> Div {
    div().size(px(DOT)).flex_none().rounded_full().bg(color)
}

pub(crate) fn body(first: AnyElement, second: Option<AnyElement>) -> Div {
    let view = |id, content: AnyElement| {
        div()
            .id(id)
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(content)
    };
    div()
        .size_full()
        .flex()
        .child(view("panel-left", first))
        .children(second.map(|second| {
            view("panel-right", second)
                .border_l_1()
                .border_color(theme::divider())
        }))
}
