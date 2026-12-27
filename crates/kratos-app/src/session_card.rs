use gpui::{
    Div, ElementId, Entity, InteractiveElement, IntoElement, ParentElement, Rgba, SharedString,
    Stateful, StatefulInteractiveElement, Styled, div, px,
};

use crate::{
    assets::Icon,
    frost::{drop_shadow, floating_card},
    open_in::OpenIn,
    pulls::{PullRequest, State},
    pulls_page::state_mark,
    ring::context_ring,
    theme,
    ui::{WindowAction, hint},
};

pub(crate) const WIDTH: f32 = 252.;
const RADIUS: f32 = 12.;
const ROW: f32 = 28.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorksIn {
    pub(crate) name: SharedString,
    pub(crate) explained: SharedString,
}

impl WorksIn {
    pub(crate) fn in_full(&self) -> String {
        format!("{}. {}", self.name, self.explained)
    }
}

pub(crate) struct Changed {
    pub(crate) added: u32,
    pub(crate) removed: u32,
}

pub(crate) struct Project {
    pub(crate) works_in: WorksIn,
    pub(crate) open_in: Entity<OpenIn>,
    pub(crate) changed: Changed,
    pub(crate) pull: Option<PullRequest>,
}

pub(crate) struct Contents {
    pub(crate) project: Option<Project>,
    pub(crate) context_used: Option<f32>,
}

pub(crate) struct Actions {
    pub(crate) open_pull: WindowAction,
    pub(crate) show_changes: WindowAction,
}

pub(crate) fn session_card(contents: Contents, actions: Actions) -> impl IntoElement {
    let Contents {
        project,
        context_used,
    } = contents;
    div()
        .debug_selector(|| "session-card".to_owned())
        .occlude()
        .w(px(WIDTH))
        .child(floating_card(
            RADIUS,
            drop_shadow(12., 32., 0.35),
            div()
                .w_full()
                .p(px(6.))
                .flex()
                .flex_col()
                .text_size(px(12.5))
                .text_color(theme::text_soft())
                .children(project.map(|project| about_project(project, actions)))
                .child(context_row(context_used)),
        ))
}

fn about_project(project: Project, actions: Actions) -> Div {
    let Project {
        works_in,
        open_in,
        changed,
        pull,
    } = project;
    div()
        .flex()
        .flex_col()
        .pb(px(5.))
        .mb(px(5.))
        .border_b_1()
        .border_color(theme::divider())
        .child(works_in_row(works_in))
        .children(changes_row(&changed, actions.show_changes))
        .children(pull.map(|pull| pull_row(&pull, actions.open_pull)))
        .child(open_in)
}

fn context_row(used: Option<f32>) -> impl IntoElement {
    row("card-context")
        .child(
            div()
                .w(px(13.))
                .flex_none()
                .child(context_ring(used.unwrap_or(0.))),
        )
        .child(div().flex_1().child("Context"))
        .child(match used.map(|used| used.clamp(0., 1.)) {
            Some(used) => amount(format!("{:.0}% used", used * 100.)),
            None => quiet("After the first reply"),
        })
}

fn quiet(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(11.5))
        .text_color(theme::text_muted())
        .child(text.into())
}

fn amount(text: impl Into<SharedString>) -> Div {
    quiet(text)
        .flex_none()
        .font_family(theme::MONO_FONT)
        .text_color(theme::text_soft())
}

fn row(id: impl Into<ElementId>) -> Stateful<Div> {
    let id = id.into();
    let name = id.to_string();
    div()
        .id(id)
        .debug_selector(move || name)
        .h(px(ROW))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(7.))
}

fn pressable(id: &'static str, press: WindowAction) -> Stateful<Div> {
    row(id)
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
        .on_click(move |_, window, cx| press(window, cx))
}

fn works_in_row(place: WorksIn) -> impl IntoElement {
    row("thread-works-in")
        .tooltip(hint(place.in_full()))
        .child(Icon::BRANCH.render(13., theme::text_muted()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(theme::MONO_FONT)
                .text_size(px(11.5))
                .text_color(theme::text())
                .child(place.name),
        )
}

fn pull_row(pull: &PullRequest, open: WindowAction) -> impl IntoElement + use<> {
    let (icon, _) = state_mark(pull);
    let state = match pull.state {
        State::Open if pull.draft => "Draft",
        State::Open => "Open",
        State::Merged => "Merged",
        State::Closed => "Closed",
    };
    pressable("thread-pull", open)
        .tooltip(hint(pull.title.clone()))
        .child(icon.render(13., theme::text_muted()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(format!("Pull request #{}", pull.number)),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(11.5))
                .text_color(theme::text_muted())
                .child(state),
        )
}

fn changes_row(changed: &Changed, show: WindowAction) -> Option<impl IntoElement + use<>> {
    let count = |sign: &str, lines: u32, color: Rgba| {
        (lines > 0).then(|| div().text_color(color).child(format!("{sign}{lines}")))
    };
    (changed.added + changed.removed > 0).then(|| {
        pressable("thread-changes", show)
            .tooltip(hint("Lines added and removed since the last commit"))
            .child(Icon::PEN.render(13., theme::text_muted()))
            .child(div().flex_1().min_w_0().truncate().child("Changes"))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(px(6.))
                    .font_family(theme::MONO_FONT)
                    .text_size(px(11.5))
                    .children(count("+", changed.added, theme::green()))
                    .children(count("\u{2212}", changed.removed, theme::coral())),
            )
    })
}
