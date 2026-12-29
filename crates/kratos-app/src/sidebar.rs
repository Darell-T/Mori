mod hover_card;
mod second_line;
mod thread_list;

use std::{path::PathBuf, rc::Rc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnimationExt as _, AnyElement, App, Div, Entity, FontWeight, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Rgba, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Transformation, Window, div, percentage, point, px,
    transparent_black,
};
use gpui_base::input::TextareaState;

pub(crate) use hover_card::{HoverCard, News};
use second_line::SecondLine;
use thread_list::Group;
pub(crate) use thread_list::next_waiting;

use crate::{
    agent::Answer,
    assets::Icon,
    deleted::{UndoAction, UndoCard, undo_card},
    loading_animation::grid,
    menu,
    motion::{self, Glide},
    project_block::ProjectBlocks,
    provider::Provider,
    text_box::TextBox,
    theme,
    threads::{Place, ThreadId},
    ui::{file_name, hint, icon_button},
};

pub(crate) const WIDTH: f32 = 248.;
pub(crate) const NARROWEST: f32 = 200.;
pub(crate) const WIDEST: f32 = 420.;
const SPINNER: f32 = 12.;
const DOT: f32 = 7.;
const AGENT_ICON: f32 = 14.;
const ICON_GAP: f32 = 8.;
const ROW_PADDING: f32 = 8.;
const NEWS_WHEN_FOLDED: usize = 3;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RowActivity {
    Resting,
    Working(Work),
    Finished,
    NeedsYou(Need),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Work {
    pub(crate) color: Rgba,
    pub(crate) doing: SharedString,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Need {
    Approval,
    Answer,
    PlanReading,
    ErrorReading,
}

impl Need {
    fn words(self) -> &'static str {
        match self {
            Self::Approval => "Approve",
            Self::Answer => "Answer",
            Self::PlanReading => "Read the plan",
            Self::ErrorReading => "Error",
        }
    }

    fn color(self) -> Rgba {
        match self {
            Self::Approval | Self::Answer | Self::PlanReading => theme::orange(),
            Self::ErrorReading => theme::coral(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowSelection {
    Normal,
    Active,
    Leaving,
}

#[cfg_attr(test, derive(Clone))]
pub(crate) struct ThreadRow {
    pub(crate) id: ThreadId,
    pub(crate) title: SharedString,
    pub(crate) activity: RowActivity,
    pub(crate) pinned: bool,
    pub(crate) selected: RowSelection,
    pub(crate) folder: PathBuf,
    pub(crate) agent: Provider,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointedAt {
    Row(ThreadId),
    Card(ThreadId),
}

impl PointedAt {
    pub(crate) fn thread(self) -> ThreadId {
        match self {
            Self::Row(id) | Self::Card(id) => id,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pointer {
    Arrived(PointedAt),
    Left(PointedAt),
}

impl Pointer {
    fn new(at: PointedAt, hovered: bool) -> Self {
        if hovered {
            Self::Arrived(at)
        } else {
            Self::Left(at)
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ThreadAction {
    OpenMenu(ThreadId),
    CloseMenu,
    Pin(ThreadId),
    Rename(ThreadId),
    Delete(ThreadId),
    Answer(ThreadId, Answer),
    Choose(ThreadId, usize),
}

#[derive(Clone, Debug)]
pub(crate) enum SidebarAction {
    Search,
    Go(Place),
    ToggleSection(Section),
    ToggleOlder(Section),
    Point(Pointer),
    NextWaiting,
    NewThreadInProject(PathBuf),
    Thread(ThreadAction),
    Undo(UndoAction),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Section {
    Pinned,
    Threads,
    Project(PathBuf),
}

impl Section {
    fn key(&self) -> SharedString {
        match self {
            Self::Pinned => "section-pinned".into(),
            Self::Threads => "section-threads".into(),
            Self::Project(path) => format!("section-project-{}", path.display()).into(),
        }
    }

    fn title(&self) -> SharedString {
        match self {
            Self::Pinned => "Pinned".into(),
            Self::Threads => "Threads".into(),
            Self::Project(folder) => file_name(folder),
        }
    }

    fn new_thread_folder(&self) -> Option<PathBuf> {
        match self {
            Self::Pinned => None,
            Self::Threads => Some(PathBuf::new()),
            Self::Project(folder) => Some(folder.clone()),
        }
    }
}

pub(crate) type OnSidebarAction = Rc<dyn Fn(SidebarAction, &mut Window, &mut App)>;

pub(crate) enum RowMode<'a> {
    Normal,
    Menu(ThreadId),
    Renaming(ThreadId, &'a Entity<TextareaState>),
}

pub(crate) struct SidebarProps<'a> {
    pub(crate) width: f32,
    pub(crate) rows: Vec<ThreadRow>,
    pub(crate) mode: RowMode<'a>,
    pub(crate) project_folder: PathBuf,
    pub(crate) scroll: &'a Glide,
    pub(crate) blocks: &'a ProjectBlocks,
    pub(crate) engine: EngineLink,
    pub(crate) folded: &'a [Section],
    pub(crate) expanded: &'a [Section],
    pub(crate) card: Option<HoverCard>,
    pub(crate) undo: Option<UndoCard>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EngineLink {
    Looking,
    Restarting,
    On,
    Off(SharedString),
}

pub(crate) fn sidebar(props: &SidebarProps<'_>, on_action: &OnSidebarAction) -> Div {
    let groups = thread_list::groups(&props.rows, &props.project_folder, props.expanded);
    let panel = div()
        .flex_1()
        .min_w_0()
        .flex()
        .rounded(px(12.))
        .bg(theme::sidebar_tint());
    div()
        .debug_selector(|| "sidebar".to_owned())
        .w(px(props.width))
        .flex_none()
        .flex()
        .pl(px(8.))
        .pr(px(6.))
        .pb(px(8.))
        .child(
            panel.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme::ink(0.07))
                    .bg(theme::ink(0.025))
                    .overflow_hidden()
                    .p(px(6.))
                    .child(top_nav(on_action))
                    .child(
                        props.scroll.over(
                            div()
                                .id("threads")
                                .track_scroll(&props.scroll.handle)
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .pb(px(8.))
                                .children(
                                    groups
                                        .iter()
                                        .map(|group| group_of_rows(group, props, on_action)),
                                ),
                        ),
                    )
                    .children(props.undo.as_ref().map(|card| undo_card(card, on_action)))
                    .children(waiting_pill(&props.rows, on_action))
                    .child(machine_footer(&props.engine, on_action.clone())),
            ),
        )
}

fn top_nav(on_action: &OnSidebarAction) -> Div {
    let nav_button = |icon, label: &'static str, action: SidebarAction| {
        let on_action = on_action.clone();
        nav_item(icon, label)
            .id(label)
            .debug_selector(move || format!("nav-{label}"))
            .flex_1()
            .cursor_pointer()
            .hover(|style| style.bg(theme::hover()))
            .active(|style| style.bg(theme::ink(0.08)))
            .on_click(move |_, window, cx| on_action(action.clone(), window, cx))
    };
    let search = on_action.clone();
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .gap(px(2.))
                .child(nav_button(
                    Icon::PEN,
                    "New thread",
                    SidebarAction::Go(Place::Home),
                ))
                .child(
                    icon_button("search", 30., 7.)
                        .debug_selector(|| "sidebar-search".to_owned())
                        .active(|style| style.bg(theme::ink(0.08)))
                        .tooltip(hint("Search"))
                        .on_click(move |_, window, cx| search(SidebarAction::Search, window, cx))
                        .child(Icon::SEARCH.render(15., theme::text_soft())),
                ),
        )
        .child(div().flex().child(nav_button(
            Icon::PULL_REQUEST,
            "Pull requests",
            SidebarAction::Go(Place::PullRequests),
        )))
}

fn waiting_words(count: usize) -> Option<SharedString> {
    match count {
        0 => None,
        1 => Some("1 chat needs you".into()),
        count => Some(format!("{count} chats need you").into()),
    }
}

fn waiting_pill(
    rows: &[ThreadRow],
    on_action: &OnSidebarAction,
) -> Option<impl IntoElement + use<>> {
    let words = waiting_words(rows.iter().filter(|row| row.needs_you()).count())?;
    let on_action = on_action.clone();
    Some(
        div()
            .id("next-waiting")
            .debug_selector(|| "next-waiting".to_owned())
            .mt(px(6.))
            .h(px(34.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(9.))
            .px(px(ROW_PADDING + 1.))
            .rounded(px(9.))
            .border_1()
            .border_color(theme::ink(0.08))
            .bg(theme::ink(0.05))
            .cursor_pointer()
            .text_size(px(13.))
            .text_color(theme::text())
            .hover(|style| style.bg(theme::ink(0.08)))
            .on_click(move |_, window, cx| on_action(SidebarAction::NextWaiting, window, cx))
            .child(dot(theme::orange()))
            .child(div().flex_1().min_w_0().truncate().child(words))
            .child(Icon::CHEVRON_DOWN.render(12., theme::text_faint()))
            .with_animation(
                "next-waiting-in",
                motion::appear(motion::QUICK_DURATION),
                |pill, shown| pill.opacity(shown),
            ),
    )
}

fn group_of_rows(
    group: &Group<'_>,
    props: &SidebarProps<'_>,
    on_action: &OnSidebarAction,
) -> impl IntoElement {
    let folded = props.folded.contains(&group.section);
    let is_first_run = props.rows.is_empty();
    div()
        .child(section_heading(group, folded, props.blocks, on_action))
        .when(!folded, |list| {
            list.children(group.shown.iter().enumerate().map(|(order, row)| {
                motion::rise_in(
                    div().child(thread_row(row, props, on_action)),
                    ("thread-row-in", row.id as usize),
                    order,
                )
            }))
            .children(older_line(group, props.expanded, on_action))
            .when(is_first_run, |list| {
                list.child(
                    div()
                        .px(px(ROW_PADDING))
                        .py(px(6.))
                        .text_size(px(12.5))
                        .text_color(theme::text_faint())
                        .child("No threads yet"),
                )
            })
        })
}

fn older_line(
    group: &Group<'_>,
    expanded: &[Section],
    on_action: &OnSidebarAction,
) -> Option<impl IntoElement + use<>> {
    let label: SharedString = if group.hidden > 0 {
        format!("{} more", group.hidden).into()
    } else if expanded.contains(&group.section) {
        "Show less".into()
    } else {
        return None;
    };
    let key = group.section.key();
    let section = group.section.clone();
    let on_action = on_action.clone();
    Some(
        div()
            .id(SharedString::from(format!("{key}-older")))
            .debug_selector(move || format!("{key}-older"))
            .h(px(26.))
            .pl(px(ROW_PADDING + 1. + AGENT_ICON + ICON_GAP))
            .flex()
            .items_center()
            .rounded(px(8.))
            .cursor_pointer()
            .text_size(px(12.5))
            .text_color(theme::text_faint())
            .hover(|style| style.text_color(theme::text_soft()))
            .on_click(move |_, window, cx| {
                on_action(SidebarAction::ToggleOlder(section.clone()), window, cx);
            })
            .child(label),
    )
}

fn new_thread_button(folder: PathBuf, on_action: &OnSidebarAction) -> Stateful<Div> {
    let on_action = on_action.clone();
    let id: SharedString = if folder.as_os_str().is_empty() {
        "new-thread-in-project".into()
    } else {
        format!("new-thread-{}", folder.display()).into()
    };
    icon_button(id, 22., 6.)
        .debug_selector(|| "new-thread-in-project".to_owned())
        .opacity(0.)
        .group_hover("section-heading", |style| style.opacity(1.))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_action(
                SidebarAction::NewThreadInProject(folder.clone()),
                window,
                cx,
            );
        })
        .child(Icon::PLUS.render(13., theme::text_faint()))
}

fn section_heading(
    group: &Group<'_>,
    folded: bool,
    blocks: &ProjectBlocks,
    on_action: &OnSidebarAction,
) -> Stateful<Div> {
    let section = group.section.clone();
    let key = section.key();
    let toggle = on_action.clone();
    let is_project = matches!(section, Section::Project(_));
    let news: Vec<AnyElement> = if folded {
        let marks = group.news().filter_map(status_mark);
        marks.take(NEWS_WHEN_FOLDED).collect()
    } else {
        Vec::new()
    };
    let new_thread = section
        .new_thread_folder()
        .map(|folder| new_thread_button(folder, on_action));
    div()
        .id(key.clone())
        .debug_selector({
            let key = key.clone();
            move || key.to_string()
        })
        .group("section-heading")
        .flex()
        .items_center()
        .gap(px(ICON_GAP))
        .mt(px(10.))
        .mb(px(1.))
        .px(px(ROW_PADDING + 1.))
        .h(px(26.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_muted())
        .hover(|style| style.text_color(theme::text_soft()).bg(theme::ink(0.03)))
        .when(is_project, |heading| {
            heading.child(blocks.block(group.state()))
        })
        .child(div().flex_1().min_w_0().truncate().child(section.title()))
        .children(new_thread)
        .when(!news.is_empty(), |heading| {
            let marks = div().flex_none().flex().items_center().gap(px(4.));
            heading.child(marks.children(news).debug_selector({
                let key = key.clone();
                move || format!("{key}-news")
            }))
        })
        .child(fold_arrow(&key, folded))
        .on_click(move |_, window, cx| {
            toggle(SidebarAction::ToggleSection(section.clone()), window, cx);
        })
}

fn fold_arrow(key: &str, folded: bool) -> impl IntoElement {
    let to = if folded { 0.75 } else { 1. };
    div()
        .when(!folded, |chevron| {
            chevron
                .invisible()
                .group_hover("section-heading", |style| style.visible())
        })
        .child(
            Icon::CHEVRON_DOWN
                .render(11., theme::text_faint())
                .with_animation(
                    SharedString::from(format!("{key}-{folded}")),
                    motion::appear(motion::QUICK_DURATION),
                    move |chevron, turned| {
                        chevron.with_transformation(Transformation::rotate(percentage(
                            1. + (to - 1.) * turned,
                        )))
                    },
                ),
        )
}

fn dot(color: Rgba) -> Div {
    div().size(px(DOT)).flex_none().rounded_full().bg(color)
}

fn list_row() -> Div {
    div()
        .h(px(30.))
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(8.))
        .rounded(px(7.))
        .text_size(px(13.5))
        .text_color(theme::text_soft())
}

fn nav_item(icon: Icon, label: &'static str) -> Div {
    list_row()
        .child(icon.render(15., theme::text_soft()))
        .child(div().flex_1().min_w_0().truncate().child(label))
}

fn tone(thread: &ThreadRow) -> Rgba {
    if thread.is_older() {
        theme::text_muted()
    } else {
        theme::text()
    }
}

fn status_mark(thread: &ThreadRow) -> Option<AnyElement> {
    let id = thread.id;
    let color = match &thread.activity {
        RowActivity::Resting => return None,
        RowActivity::Working(work) => return Some(grid(work.color, SPINNER).into_any_element()),
        RowActivity::Finished => theme::text(),
        RowActivity::NeedsYou(need) => need.color(),
    };
    Some(
        dot(color)
            .mr(px((SPINNER - DOT) / 2.))
            .debug_selector(move || format!("dot-{id}"))
            .into_any_element(),
    )
}

fn agent_icon(thread: &ThreadRow) -> impl IntoElement {
    div()
        .flex_none()
        .when(thread.is_older(), |icon| icon.opacity(0.55))
        .child(thread.agent.logo(AGENT_ICON))
}

fn thread_row(
    thread: &ThreadRow,
    props: &SidebarProps<'_>,
    on_action: &OnSidebarAction,
) -> AnyElement {
    let id = thread.id;
    if let RowMode::Renaming(renaming_id, input) = props.mode
        && renaming_id == id
    {
        return list_row()
            .gap(px(ICON_GAP))
            .bg(theme::hover())
            .child(agent_icon(thread))
            .child(div().flex_1().min_w_0().child(TextBox::new(input)))
            .into_any_element();
    }
    let group: SharedString = format!("thread-{id}").into();
    let menu_open = matches!(props.mode, RowMode::Menu(menu_id) if menu_id == id);
    let active = thread.selected == RowSelection::Active;
    let open_menu = on_action.clone();
    let select = on_action.clone();
    let point_at = on_action.clone();
    let line = div()
        .h(px(18.))
        .flex()
        .items_center()
        .gap(px(ICON_GAP))
        .child(agent_icon(thread))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(thread.activity == RowActivity::Finished, |title| {
                    title.font_weight(FontWeight::MEDIUM)
                })
                .child(thread.title.clone()),
        )
        .child(
            div()
                .flex_none()
                .when(!menu_open, |status| {
                    status.group_hover(group.clone(), Styled::invisible)
                })
                .when(menu_open, Styled::invisible)
                .children(status_mark(thread)),
        );
    let second_line = SecondLine {
        id,
        activity: thread.activity.clone(),
    };
    let card = props
        .card
        .as_ref()
        .filter(|card| card.id == id && !menu_open);
    div()
        .relative()
        .child(
            div()
                .id(("thread", id as usize))
                .debug_selector(move || format!("thread-{id}"))
                .group(group.clone())
                .relative()
                .flex()
                .flex_col()
                .px(px(ROW_PADDING))
                .py(px(4.))
                .rounded(px(8.))
                .text_size(px(13.))
                .text_color(tone(thread))
                .cursor_pointer()
                .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                .active(|style| style.bg(theme::ink(0.08)))
                .border_1()
                .border_color(transparent_black())
                .when(active || menu_open, |row| {
                    row.bg(theme::ink(0.07)).border_color(theme::ink(0.04))
                })
                .on_click(move |_, window, cx| {
                    select(SidebarAction::Go(Place::Thread(id)), window, cx)
                })
                .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                    open_menu(
                        SidebarAction::Thread(ThreadAction::OpenMenu(id)),
                        window,
                        cx,
                    );
                })
                .on_hover(move |hovered, window, cx| {
                    let pointer = Pointer::new(PointedAt::Row(id), *hovered);
                    point_at(SidebarAction::Point(pointer), window, cx);
                })
                .child(line)
                .child(second_line)
                .child(more_button(id, menu_open, group, on_action)),
        )
        .when(menu_open, |wrap| wrap.child(thread_menu(thread, on_action)))
        .children(card.map(|card| hover_card::beside_row(card, on_action)))
        .map(|row| {
            if thread.selected == RowSelection::Leaving {
                motion::fade_out(row, ("thread-leaves", id as usize)).into_any_element()
            } else {
                row.into_any_element()
            }
        })
}

fn more_button(
    id: ThreadId,
    menu_open: bool,
    group: SharedString,
    on_action: &OnSidebarAction,
) -> Stateful<Div> {
    let on_action = on_action.clone();
    icon_button(("thread-more", id as usize), 24., 6.)
        .absolute()
        .top(px(1.))
        .right(px(3.))
        .when(!menu_open, |button| {
            button
                .opacity(0.)
                .group_hover(group, |style| style.opacity(1.))
        })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_action(
                SidebarAction::Thread(ThreadAction::OpenMenu(id)),
                window,
                cx,
            );
        })
        .child(Icon::MORE.render(14., theme::text_soft()))
}

fn thread_menu(thread: &ThreadRow, on_action: &OnSidebarAction) -> impl IntoElement {
    let id = thread.id;
    let action_item =
        |label: &'static str, icon: Icon, action: ThreadAction, danger: Option<Rgba>| {
            let on_action = on_action.clone();
            menu::item(label)
                .when_some(danger, Styled::text_color)
                .on_click(move |_, window, cx| on_action(SidebarAction::Thread(action), window, cx))
                .child(icon.render(14., danger.unwrap_or(theme::text_muted())))
                .child(label)
                .into_any_element()
        };
    let dismiss = on_action.clone();
    menu::corner_popover(
        "thread-menu",
        Anchor::TopRight,
        point(px(-4.), px(32.)),
        180.,
        move |_, window, cx| dismiss(SidebarAction::Thread(ThreadAction::CloseMenu), window, cx),
        [
            action_item(
                if thread.pinned { "Unpin" } else { "Pin" },
                Icon::PIN,
                ThreadAction::Pin(id),
                None,
            ),
            action_item("Rename", Icon::PEN, ThreadAction::Rename(id), None),
            menu::separator().into_any_element(),
            action_item(
                "Delete",
                Icon::TRASH,
                ThreadAction::Delete(id),
                Some(theme::coral()),
            ),
        ],
    )
}

fn machine_footer(engine: &EngineLink, on_action: OnSidebarAction) -> impl IntoElement {
    let (status, color, problem) = match engine {
        EngineLink::Looking => ("finding the engine…", theme::text_muted(), None),
        EngineLink::Restarting => ("restarting…", theme::text_muted(), None),
        EngineLink::On => ("engine on", theme::text_muted(), None),
        EngineLink::Off(problem) => ("engine off", theme::coral(), Some(problem.clone())),
    };
    div()
        .flex()
        .items_center()
        .gap(px(9.))
        .px(px(6.))
        .pt(px(6.))
        .child(
            div()
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(theme::badge_border())
                .bg(theme::badge())
                .text_color(theme::text())
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .child("K"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap(px(5.))
                .text_size(px(13.))
                .child(div().font_weight(FontWeight::MEDIUM).child("Local"))
                .child(div().text_color(theme::text_faint()).child("·"))
                .child(
                    div()
                        .id("engine-status")
                        .truncate()
                        .text_color(color)
                        .when_some(problem, |status, problem| status.tooltip(hint(problem)))
                        .child(status),
                ),
        )
        .child(
            icon_button("settings", 28., 7.)
                .on_click(move |_, window, cx| {
                    on_action(SidebarAction::Go(Place::Settings), window, cx);
                })
                .child(Icon::SETTINGS.render(15., theme::text_muted())),
        )
}

#[cfg(test)]
fn sample_row(id: ThreadId, folder: &str, activity: RowActivity) -> ThreadRow {
    ThreadRow {
        id,
        title: "Port the thread list".into(),
        activity,
        pinned: false,
        selected: RowSelection::Normal,
        folder: PathBuf::from(folder),
        agent: Provider::Claude,
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, TestAppContext, VisualTestContext};

    use super::*;

    struct Host {
        scroll: Glide,
        blocks: ProjectBlocks,
        rows: Vec<ThreadRow>,
        folded: Vec<Section>,
        did: Rc<std::cell::RefCell<Vec<SidebarAction>>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let did = self.did.clone();
            let on_action: OnSidebarAction =
                Rc::new(move |action, _, _| did.borrow_mut().push(action));
            sidebar(
                &SidebarProps {
                    width: WIDTH,
                    rows: self.rows.clone(),
                    mode: RowMode::Normal,
                    project_folder: PathBuf::from("kratos"),
                    scroll: &self.scroll,
                    blocks: &self.blocks,
                    engine: EngineLink::On,
                    folded: &self.folded,
                    expanded: &[],
                    card: None,
                    undo: None,
                },
                &on_action,
            )
        }
    }

    fn show(
        cx: &mut TestAppContext,
        rows: Vec<ThreadRow>,
        folded: Vec<Section>,
    ) -> (Entity<Host>, &mut VisualTestContext) {
        cx.update(gpui_base::init);
        let (host, cx) = cx.add_window_view(|_, _| Host {
            scroll: Glide::new(),
            blocks: ProjectBlocks::default(),
            rows,
            folded,
            did: Rc::default(),
        });
        (host, cx)
    }

    fn working(doing: &'static str) -> RowActivity {
        RowActivity::Working(Work {
            color: theme::orange(),
            doing: doing.into(),
        })
    }

    fn height(name: &'static str, cx: &mut VisualTestContext) -> gpui::Pixels {
        cx.debug_bounds(name).expect("it is drawn").size.height
    }

    fn click(name: &'static str, cx: &mut VisualTestContext) {
        let place = cx.debug_bounds(name).expect("it is drawn").center();
        cx.simulate_click(place, gpui::Modifiers::none());
    }

    #[test]
    fn the_pill_counts_the_chats_that_wait() {
        assert_eq!(waiting_words(0), None);
        assert_eq!(waiting_words(1).as_deref(), Some("1 chat needs you"));
        assert_eq!(waiting_words(4).as_deref(), Some("4 chats need you"));
    }

    #[gpui::test]
    fn the_pill_shows_only_while_a_chat_waits_and_asks_for_the_next_one(cx: &mut TestAppContext) {
        let rows = vec![sample_row(1, "kratos", RowActivity::Finished)];
        let (host, cx) = show(cx, rows, vec![Section::Project("kratos".into())]);
        assert!(cx.debug_bounds("next-waiting").is_none());
        host.update(cx, |host, cx| {
            host.rows[0].activity = RowActivity::NeedsYou(Need::PlanReading);
            cx.notify();
        });
        cx.run_until_parked();
        click("next-waiting", cx);
        let did = host.read_with(cx, |host, _| host.did.take());
        assert!(matches!(did[..], [SidebarAction::NextWaiting]), "{did:?}");
    }

    #[gpui::test]
    fn search_sits_beside_new_thread(cx: &mut TestAppContext) {
        let (host, cx) = show(cx, Vec::new(), Vec::new());
        click("sidebar-search", cx);
        let did = host.read_with(cx, |host, _| host.did.take());
        assert!(matches!(did[..], [SidebarAction::Search]), "{did:?}");
    }

    #[gpui::test]
    fn a_working_chat_grows_a_line_that_says_what_it_does_and_shrinks_back(
        cx: &mut TestAppContext,
    ) {
        let rows = vec![
            sample_row(1, "kratos", RowActivity::Resting),
            sample_row(2, "kratos", RowActivity::Finished),
        ];
        let (host, cx) = show(cx, rows, Vec::new());
        let resting = height("thread-1", cx);
        assert_eq!(resting, height("thread-2", cx));
        let become_and_draw = |activity: RowActivity, cx: &mut VisualTestContext| {
            host.update(cx, |host, cx| {
                host.rows[0].activity = activity;
                cx.notify();
            });
            cx.run_until_parked();
            motion::advance(std::time::Duration::from_millis(100));
            cx.update(|window, cx| window.simulate_next_frame(cx));
            let halfway = height("thread-1", cx);
            motion::advance(std::time::Duration::from_secs(1));
            cx.update(|window, cx| window.simulate_next_frame(cx));
            (halfway, height("thread-1", cx))
        };
        let (growing, grown) = become_and_draw(working("Editing sidebar.rs"), cx);
        assert!(resting < growing && growing < grown, "{growing:?}");
        assert!(cx.debug_bounds("doing-1").is_some());
        let (shrinking, shrunk) = become_and_draw(RowActivity::Finished, cx);
        assert!(shrunk < shrinking && shrinking < grown, "{shrinking:?}");
        assert_eq!(shrunk, resting);
        assert!(cx.debug_bounds("doing-1").is_none());
    }

    #[gpui::test]
    fn a_waiting_chat_says_so_under_its_title_and_a_resting_one_stays_on_one_line(
        cx: &mut TestAppContext,
    ) {
        let rows = vec![
            sample_row(1, "kratos", RowActivity::NeedsYou(Need::Approval)),
            sample_row(2, "kratos", RowActivity::Resting),
        ];
        let (_, cx) = show(cx, rows, Vec::new());
        let waiting = cx.debug_bounds("thread-1").expect("the waiting chat");
        let resting = cx.debug_bounds("thread-2").expect("the resting chat");
        let need = cx.debug_bounds("need-1").expect("what it needs");
        assert!(waiting.contains(&need.center()));
        assert!(need.top() > waiting.top() + px(12.));
        assert!(waiting.size.height > resting.size.height);
        assert!(waiting.top() < resting.top());
        assert!(cx.debug_bounds("dot-1").is_some());
        assert!(cx.debug_bounds("need-2").is_none());
        assert!(cx.debug_bounds("dot-2").is_none());
    }

    #[gpui::test]
    fn a_folded_folder_still_marks_what_is_new_inside(cx: &mut TestAppContext) {
        let rows = vec![
            sample_row(1, "kratos", RowActivity::Finished),
            sample_row(2, "site", RowActivity::Resting),
        ];
        let folded = ["kratos", "site"].map(|name| Section::Project(name.into()));
        let (_, cx) = show(cx, rows, folded.to_vec());
        assert!(cx.debug_bounds("thread-1").is_none());
        assert!(cx.debug_bounds("section-project-kratos-news").is_some());
        assert!(cx.debug_bounds("section-project-site-news").is_none());
    }

    #[gpui::test]
    fn the_plus_on_the_project_heading_starts_a_thread_there(cx: &mut TestAppContext) {
        let rows = vec![sample_row(1, "kratos", RowActivity::Resting)];
        let (host, cx) = show(cx, rows, Vec::new());
        click("new-thread-in-project", cx);
        let did = host.read_with(cx, |host, _| host.did.take());
        assert!(
            matches!(&did[..], [SidebarAction::NewThreadInProject(folder)] if folder == &PathBuf::from("kratos")),
            "{did:?}"
        );
        assert!(
            cx.debug_bounds("thread-1").is_some(),
            "the click does not fold the section"
        );
    }
}
