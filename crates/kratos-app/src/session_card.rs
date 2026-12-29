use std::rc::Rc;

use gpui::{
    App, Div, ElementId, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, px,
};

use crate::{
    assets::Icon,
    diff,
    frost::{drop_shadow, floating_card},
    git_tab::{ChatFile, lines_changed, status_badge},
    open_in::OpenIn,
    pulls::PullRequest,
    pulls_page::{state_mark, state_name},
    theme,
    ui::{self, WindowAction, hint},
};

pub(crate) const WIDTH: f32 = 252.;
const RADIUS: f32 = 12.;
const ROW: f32 = 28.;
const FILE_ROW: f32 = 24.;
const FILE_INDENT: f32 = 29.;
const MOST_FILES: usize = 6;

pub(crate) struct WorksIn {
    pub(crate) name: &'static str,
    pub(crate) icon: Icon,
    pub(crate) explained: SharedString,
}

pub(crate) struct Branch {
    pub(crate) name: SharedString,
    pub(crate) pull: Option<PullRequest>,
}

pub(crate) enum Changed<'a> {
    NotKnown,
    Files(&'a [ChatFile]),
}

pub(crate) struct Project<'a> {
    pub(crate) name: SharedString,
    pub(crate) open_in: Entity<OpenIn>,
    pub(crate) works_in: WorksIn,
    pub(crate) branch: Option<Branch>,
    pub(crate) changed: Changed<'a>,
}

type ShowFile = Rc<dyn Fn(SharedString, &mut Window, &mut App)>;

pub(crate) struct Actions {
    pub(crate) open_pull: WindowAction,
    pub(crate) show_changes: WindowAction,
    pub(crate) show_file: ShowFile,
}

pub(crate) fn session_card(project: Project<'_>, actions: &Actions) -> impl IntoElement + use<> {
    let card = div()
        .id("session-card")
        .debug_selector(|| "session-card".to_owned())
        .w(px(WIDTH))
        .child(floating_card(
            RADIUS,
            drop_shadow(12., 32., 0.35),
            div()
                .w_full()
                .flex()
                .flex_col()
                .text_size(px(12.5))
                .text_color(theme::text_soft())
                .child(about_project(project, actions)),
        ));
    crate::motion::passes_scroll_on(card)
}

fn zone() -> Div {
    div().p(px(6.)).flex().flex_col()
}

fn ruled_off(zone: Div) -> Div {
    zone.border_t_1().border_color(theme::divider())
}

fn about_project(project: Project<'_>, actions: &Actions) -> Div {
    let workspace = ruled_off(zone())
        .child(works_in_row(project.works_in))
        .children(
            project
                .branch
                .map(|branch| branch_row(branch, actions.open_pull.clone())),
        )
        .child(changes_row(&project.changed, actions.show_changes.clone()))
        .children(changed_files(&project.changed, actions));
    div()
        .flex()
        .flex_col()
        .child(header(project.name, project.open_in))
        .child(workspace)
}

fn header(name: SharedString, open_in: Entity<OpenIn>) -> Div {
    div()
        .debug_selector(|| "card-project".to_owned())
        .h(px(40.))
        .pl(px(14.))
        .pr(px(6.))
        .flex()
        .items_center()
        .gap(px(8.))
        .child(Icon::FOLDER.render(13., theme::text_muted()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .child(name),
        )
        .child(open_in)
}

fn row(id: impl Into<ElementId>) -> Stateful<Div> {
    let id = id.into();
    let name = id.to_string();
    div()
        .id(id)
        .debug_selector(move || name)
        .h(px(ROW))
        .flex_none()
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(7.))
}

fn pressable(row: Stateful<Div>, press: WindowAction) -> Stateful<Div> {
    row.cursor_pointer()
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
        .on_click(move |_, window, cx| press(window, cx))
}

fn words(text: impl Into<SharedString>) -> Div {
    div().flex_1().min_w_0().truncate().child(text.into())
}

fn figures() -> Div {
    div()
        .flex_none()
        .font_family(theme::MONO_FONT)
        .text_size(px(11.5))
}

fn works_in_row(place: WorksIn) -> impl IntoElement {
    row("thread-works-in")
        .tooltip(hint(place.explained))
        .text_color(theme::text_muted())
        .child(place.icon.render(13., theme::text_muted()))
        .child(words(place.name))
}

fn branch_row(branch: Branch, open_pull: WindowAction) -> impl IntoElement {
    row("thread-branch")
        .child(Icon::BRANCH.render(13., theme::text_muted()))
        .child(
            div()
                .id("thread-branch-name")
                .flex_1()
                .min_w_0()
                .truncate()
                .tooltip(hint(branch.name.clone()))
                .font_family(theme::MONO_FONT)
                .text_size(px(11.5))
                .text_color(theme::text())
                .child(branch.name),
        )
        .children(branch.pull.map(|pull| pull_badge(&pull, open_pull)))
}

fn pull_badge(pull: &PullRequest, open: WindowAction) -> impl IntoElement + use<> {
    let (icon, color) = state_mark(pull);
    figures()
        .id("thread-pull")
        .debug_selector(|| "thread-pull".to_owned())
        .h(px(20.))
        .px(px(6.))
        .flex()
        .items_center()
        .gap(px(4.))
        .rounded(px(5.))
        .bg(theme::on_glass())
        .text_color(theme::text_muted())
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
        .tooltip(hint(format!("{}. {}", state_name(pull), pull.title)))
        .on_click(move |_, window, cx| open(window, cx))
        .child(icon.render(11., color))
        .child(format!("#{}", pull.number))
}

fn changes_row(changed: &Changed<'_>, show: WindowAction) -> impl IntoElement + use<> {
    let total = match changed {
        Changed::NotKnown => None,
        Changed::Files([]) => Some(
            div()
                .debug_selector(|| "thread-changes-none".to_owned())
                .flex_none()
                .text_size(px(11.5))
                .text_color(theme::text_muted())
                .child("None"),
        ),
        Changed::Files(files) => {
            let (added, removed) = lines_changed(files);
            Some(
                diff::line_counts(added, removed)
                    .debug_selector(|| "thread-changes-lines".to_owned())
                    .text_size(px(11.5)),
            )
        }
    };
    pressable(row("thread-changes"), show)
        .tooltip(hint("What this chat changed"))
        .child(Icon::PEN.render(13., theme::text_muted()))
        .child(words("Changes"))
        .children(total)
}

fn changed_files(changed: &Changed<'_>, actions: &Actions) -> Vec<Stateful<Div>> {
    let Changed::Files(files) = changed else {
        return Vec::new();
    };
    let more = files.len().saturating_sub(MOST_FILES);
    let shown = files.iter().take(MOST_FILES).enumerate();
    shown
        .map(|(index, file)| file_row(index, file, actions))
        .chain((more > 0).then(|| {
            pressable(row("thread-more-files"), actions.show_changes.clone())
                .h(px(FILE_ROW))
                .pl(px(FILE_INDENT))
                .text_size(px(11.5))
                .text_color(theme::text_muted())
                .child(format!("{more} more"))
        }))
        .collect()
}

fn file_row(index: usize, file: &ChatFile, actions: &Actions) -> Stateful<Div> {
    let path = SharedString::from(file.diff.path.to_string());
    let show = actions.show_file.clone();
    let open: WindowAction = Rc::new(move |window, cx| show(path.clone(), window, cx));
    pressable(row(("thread-file", index)), open)
        .h(px(FILE_ROW))
        .pl(px(FILE_INDENT))
        .gap(px(7.))
        .tooltip(hint(file.explained()))
        .child(status_badge(file))
        .child(
            ui::name(file.name())
                .font_family(theme::MONO_FONT)
                .text_size(px(11.5)),
        )
        .child(
            diff::line_counts(file.added, file.removed)
                .gap(px(4.))
                .text_size(px(10.5)),
        )
}
