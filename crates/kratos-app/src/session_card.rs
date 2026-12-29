use std::rc::Rc;

use chrono::{DateTime, Local};
use gpui::{
    App, Div, ElementId, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::{
    assets::Icon,
    context_panel::CompactNow,
    diff,
    frost::{drop_shadow, floating_card},
    git_tab::{ChatFile, lines_changed, status_badge},
    open_in::OpenIn,
    pulls::PullRequest,
    pulls_page::{state_mark, state_name},
    ring, theme,
    ui::{self, WindowAction, hint},
    usage::{FIVE_HOURS, Limit, Subscription, WEEKLY},
};

pub(crate) const WIDTH: f32 = 252.;
const RADIUS: f32 = 12.;
const ROW: f32 = 28.;
const FILE_ROW: f32 = 24.;
const FILE_INDENT: f32 = 29.;
const MOST_FILES: usize = 6;
const SEGMENTS: usize = 10;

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

pub(crate) struct ContextUse {
    pub(crate) used: Option<f32>,
    pub(crate) compact: CompactNow,
}

pub(crate) struct Contents<'a> {
    pub(crate) project: Option<Project<'a>>,
    pub(crate) plan: Option<Subscription>,
    pub(crate) context: ContextUse,
}

type ShowFile = Rc<dyn Fn(SharedString, &mut Window, &mut App)>;

pub(crate) struct Actions {
    pub(crate) open_pull: WindowAction,
    pub(crate) show_changes: WindowAction,
    pub(crate) show_file: ShowFile,
    pub(crate) compact: WindowAction,
}

pub(crate) fn session_card(contents: Contents<'_>, actions: &Actions) -> impl IntoElement + use<> {
    let Contents {
        project,
        plan,
        context,
    } = contents;
    let has_project = project.is_some();
    let health = zone()
        .when(has_project, ruled_off)
        .children(plan.iter().flat_map(limit_rows))
        .child(context_row(&context, actions.compact.clone()));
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
                .children(project.map(|project| about_project(project, actions)))
                .child(health),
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

fn limit_rows(plan: &Subscription) -> impl Iterator<Item = Stateful<Div>> {
    let row_of = |(period, name, icon)| Some(limit_row(name, icon, plan.limit(period)?));
    [
        (FIVE_HOURS, "Session", Icon::CLOCK),
        (WEEKLY, "Weekly", Icon::CALENDAR),
    ]
    .into_iter()
    .filter_map(row_of)
}

fn limit_row(name: &'static str, icon: Icon, limit: &Limit) -> Stateful<Div> {
    let now: DateTime<Local> = Local::now();
    let color = if limit.is_low() {
        theme::orange()
    } else {
        theme::text()
    };
    row(format!("card-{}", name.to_lowercase()))
        .tooltip(hint(limit.title(&now)))
        .child(icon.render(13., theme::text_muted()))
        .child(words(name))
        .child(
            figures()
                .flex()
                .gap(px(5.))
                .text_color(color)
                .child(format!("{}%", limit.left_percent()))
                .child(div().text_color(theme::text_muted()).child("left")),
        )
}

fn context_row(context: &ContextUse, compact: WindowAction) -> impl IntoElement + use<> {
    let (percent, explained) = match context.used {
        Some(used) => {
            let percent = format!("{:.0}%", used.clamp(0., 1.) * 100.);
            let explained = format!("This chat fills {percent} of what the model can hold");
            (percent, explained)
        }
        None => (
            "–".to_owned(),
            "Measured after the agent's next reply".to_owned(),
        ),
    };
    row("card-context")
        .pr(px(4.))
        .child(Icon::GAUGE.render(13., theme::text_muted()))
        .child(div().flex_none().child("Context"))
        .child(segmented_bar(context.used.unwrap_or(0.)))
        .child(
            figures()
                .id("card-context-percent")
                .tooltip(hint(explained))
                .text_color(theme::text())
                .child(percent),
        )
        .child(compact_button(context.compact, compact))
}

fn segmented_bar(used: f32) -> Div {
    let filled = segments_filled(used);
    let segments = (0..SEGMENTS).map(|segment| {
        let color = if segment < filled {
            ring::fill(used)
        } else {
            ring::track()
        };
        div().flex_1().h_full().rounded(px(1.5)).bg(color)
    });
    div()
        .debug_selector(|| "card-context-bar".to_owned())
        .flex_1()
        .min_w_0()
        .h(px(5.))
        .flex()
        .gap(px(2.))
        .children(segments)
}

fn segments_filled(used: f32) -> usize {
    if used <= 0. {
        return 0;
    }
    ((used * SEGMENTS as f32).round() as usize).clamp(1, SEGMENTS)
}

fn compact_button(now: CompactNow, compact: WindowAction) -> impl IntoElement {
    let button = div()
        .id("card-compact")
        .debug_selector(|| "card-compact".to_owned())
        .size(px(20.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .bg(theme::on_glass());
    let dimmed = theme::text_faint();
    let (button, color, explained) = match now {
        CompactNow::Ready => (
            button
                .cursor_pointer()
                .hover(|style| style.bg(theme::hover()))
                .on_click(move |_, window, cx| compact(window, cx)),
            theme::text_soft(),
            "Compact this chat",
        ),
        CompactNow::WhenTurnEnds => (button, dimmed, "You can compact when this turn ends"),
        CompactNow::BeforeFirstReply => (
            button,
            dimmed,
            "You can compact after the agent's next reply",
        ),
    };
    button
        .tooltip(hint(explained))
        .child(Icon::MINIMIZE.render(11., color))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_shows_a_little_use_and_is_full_only_near_the_end() {
        for (used, filled) in [
            (0., 0),
            (0.01, 1),
            (0.16, 2),
            (0.94, 9),
            (0.95, 10),
            (2., 10),
        ] {
            assert_eq!(segments_filled(used), filled, "{used}");
        }
    }
}
