use gpui::{
    AnyElement, Div, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px,
};

use crate::{
    assets::Icon,
    theme,
    ui::{WindowAction, hint},
};

const WIDEST_FOLDER: f32 = 180.;
const NARROWEST_BRANCH: f32 = 64.;
const HEIGHT: f32 = 26.;

pub(crate) enum WorksOn {
    NoProject,
    ShownOnTheCard,
    Project {
        name: SharedString,
        path: SharedString,
        branch: Option<OnBranch>,
    },
}

pub(crate) struct OnBranch {
    pub(crate) name: SharedString,
    pub(crate) show_changes: WindowAction,
}

impl WorksOn {
    pub(crate) fn render(self) -> AnyElement {
        let row = div()
            .debug_selector(|| "reply-works-on".to_owned())
            .flex_1()
            .min_w_0()
            .h(px(HEIGHT))
            .overflow_hidden()
            .flex()
            .flex_wrap()
            .gap_x(px(4.));
        match self {
            Self::ShownOnTheCard => row,
            Self::NoProject => row.child(folder("No project".into())),
            Self::Project { name, path, branch } => row
                .child(folder(name).tooltip(hint(path)))
                .children(branch.map(on_branch)),
        }
        .into_any_element()
    }
}

fn folder(name: SharedString) -> Stateful<Div> {
    label("reply-folder", Icon::FOLDER, name).max_w(px(WIDEST_FOLDER))
}

fn on_branch(OnBranch { name, show_changes }: OnBranch) -> impl IntoElement {
    let shown = label("reply-branch", Icon::BRANCH, name.clone())
        .max_w_full()
        .rounded(px(7.))
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
        .tooltip(hint(name))
        .on_click(move |_, window, cx| show_changes(window, cx));
    div()
        .flex_1()
        .flex_basis(px(NARROWEST_BRANCH))
        .min_w(px(NARROWEST_BRANCH))
        .flex()
        .child(shown)
}

fn label(id: &'static str, icon: Icon, words: SharedString) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .min_w_0()
        .overflow_hidden()
        .h(px(HEIGHT))
        .px(px(7.))
        .flex()
        .items_center()
        .gap(px(6.))
        .text_color(theme::text_muted())
        .child(icon.render(13., theme::text_muted()).flex_none())
        .child(div().min_w_0().truncate().child(words))
}
