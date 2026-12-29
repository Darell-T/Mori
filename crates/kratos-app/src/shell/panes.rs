use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext, Context, DispatchPhase, Div, Entity, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    Point, ScrollHandle, SharedString, Size, Styled, Window, canvas, div, px, size,
};
use gpui_base::input::Position;

use super::{
    Shell,
    regions::{Region, Regions},
    side_chat::SideBox,
    sidebar_edge::within_limits,
};
use crate::{
    branch_pull::BranchPull,
    code::CodeStyle,
    file_link::{FileLink, LinksByFolder},
    files_tab::{self, FileView},
    git_tab::{GitEvent, GitTab},
    lift::{Motion, Tall, lift_across, lift_view},
    motion::{Glide, Presence},
    open_in::OpenIn,
    project_search::ProjectSearch,
    saved::{Saved, SessionCard},
    session_card,
    side_panel::{self, PanelAct, PanelSize, PanelTab, PanelView, SidePanel, Views},
    terminal_panel::{self, TerminalEvent, TerminalPanel},
    theme,
    threads::Place,
    title_bar,
};

pub(super) const PANE_GAP: f32 = 10.;
const PANE_RADIUS: f32 = 12.;
const MIN_CONTENT_WIDTH: f32 = 480.;
const MAX_CONVERSATION_WIDTH: f32 = 768.;
const CARD_ROOM: f32 = session_card::WIDTH + PANE_GAP * 2.;
const RESIZE_HANDLE_WIDTH: f32 = 8.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OpenPanel {
    size: PanelSize,
    view: PanelView,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ColumnContent {
    Panel(OpenPanel),
    Terminal,
    Both(OpenPanel),
}

impl ColumnContent {
    fn panel(&self) -> Option<&OpenPanel> {
        match self {
            Self::Panel(panel) | Self::Both(panel) => Some(panel),
            Self::Terminal => None,
        }
    }

    fn panel_mut(&mut self) -> Option<&mut OpenPanel> {
        match self {
            Self::Panel(panel) | Self::Both(panel) => Some(panel),
            Self::Terminal => None,
        }
    }

    fn has_terminal(&self) -> bool {
        matches!(self, Self::Terminal | Self::Both(_))
    }

    fn is_full_panel(&self) -> bool {
        self.panel()
            .is_some_and(|panel| panel.size == PanelSize::Full)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum RightDock {
    #[default]
    Closed,
    Column(ColumnContent),
}

impl RightDock {
    fn panel(&self) -> Option<&OpenPanel> {
        match self {
            Self::Closed => None,
            Self::Column(content) => content.panel(),
        }
    }

    fn panel_mut(&mut self) -> Option<&mut OpenPanel> {
        match self {
            Self::Closed => None,
            Self::Column(content) => content.panel_mut(),
        }
    }

    pub(super) fn view(&self) -> Option<&PanelView> {
        self.panel().map(|panel| &panel.view)
    }

    pub(super) fn is_panel_open(&self) -> bool {
        self.panel().is_some()
    }

    pub(super) fn is_terminal_open(&self) -> bool {
        matches!(self, Self::Column(content) if content.has_terminal())
    }

    pub(super) fn is_full_panel(&self) -> bool {
        matches!(self, Self::Column(content) if content.is_full_panel())
    }

    pub(super) fn open_panel(&mut self, view: PanelView) {
        if let Some(panel) = self.panel_mut() {
            panel.view = view;
            return;
        }
        let panel = OpenPanel {
            size: PanelSize::Beside,
            view,
        };
        *self = Self::Column(if self.is_terminal_open() {
            ColumnContent::Both(panel)
        } else {
            ColumnContent::Panel(panel)
        });
    }

    pub(super) fn leave_helpers(&mut self) {
        if let Some(panel) = self.panel_mut() {
            panel.view = PanelView::Tabs;
        }
    }

    pub(super) fn close_panel(&mut self) {
        *self = if self.is_terminal_open() {
            Self::Column(ColumnContent::Terminal)
        } else {
            Self::Closed
        };
    }

    pub(super) fn unfull_panel(&mut self) {
        if let Some(panel) = self.panel_mut() {
            panel.size = PanelSize::Beside;
        }
    }

    pub(super) fn toggle_panel_full(&mut self) {
        if let Some(panel) = self.panel_mut() {
            panel.size = match panel.size {
                PanelSize::Beside => PanelSize::Full,
                PanelSize::Full => PanelSize::Beside,
            };
        }
    }

    pub(super) fn open_terminal(&mut self) {
        *self = Self::Column(match self.panel().cloned() {
            Some(panel) => ColumnContent::Both(panel),
            None => ColumnContent::Terminal,
        });
    }

    fn close_terminal(&mut self) {
        *self = match self.panel().cloned() {
            Some(panel) => Self::Column(ColumnContent::Panel(panel)),
            None => Self::Closed,
        };
    }
}

#[derive(Clone, Copy)]
pub(super) enum ResizeTarget {
    SidebarWidth,
    ColumnWidth,
    TerminalHeight,
}

#[derive(Clone, Copy)]
struct ResizeDrag {
    target: ResizeTarget,
    start_pos: Pixels,
    start_size: f32,
}

#[derive(Clone, Copy, Default)]
enum DragState {
    #[default]
    Idle,
    Active(ResizeDrag),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum CardOverChat {
    #[default]
    Closed,
    Open,
}

impl CardOverChat {
    fn toggled(self) -> Self {
        match self {
            Self::Closed => Self::Open,
            Self::Open => Self::Closed,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CardPlace {
    Away,
    BesideChat,
    OverChat,
}

pub(super) struct PaneState {
    pub(super) folder: PathBuf,
    pub(super) file_links: LinksByFolder,
    pub(super) dock: RightDock,
    pub(super) panel: SidePanel,
    pub(super) file: Option<FileView>,
    pub(super) git: Entity<GitTab>,
    pub(super) terminal: Entity<TerminalPanel>,
    pub(super) terminal_height: f32,
    pub(super) column_width: f32,
    pub(super) sidebar_width: f32,
    chat_widths: (f32, f32),
    pub(super) covered_right: f32,
    drag: DragState,
    pub(super) open_in: Entity<OpenIn>,
    pub(super) open_folder_in: Entity<OpenIn>,
    pub(super) branch_pull: Entity<BranchPull>,
    pub(super) search: Entity<ProjectSearch>,
    pub(super) file_scroll: Glide,
    pub(super) plan_scroll: ScrollHandle,
    pub(super) side_box: SideBox,
    pub(super) helper_scroll: Glide,
    pub(super) card_over_chat: CardOverChat,
    card_motion: Presence,
    column_motion: Presence,
    last_column: ColumnContent,
    pub(super) layout: PaneLayout,
    git_edition: usize,
}

impl PaneState {
    pub(super) fn drawn_view(&self) -> &PanelView {
        self.dock
            .view()
            .or_else(|| self.last_column.panel().map(|panel| &panel.view))
            .unwrap_or(&PanelView::Tabs)
    }

    pub(super) fn is_resizing(&self) -> bool {
        matches!(self.drag, DragState::Active(_))
    }

    pub(super) fn grab(&mut self, target: ResizeTarget, start_size: f32, at: Point<Pixels>) {
        let start_pos = match target {
            ResizeTarget::SidebarWidth | ResizeTarget::ColumnWidth => at.x,
            ResizeTarget::TerminalHeight => at.y,
        };
        self.drag = DragState::Active(ResizeDrag {
            target,
            start_pos,
            start_size,
        });
    }

    pub(super) fn new(
        project: &Path,
        saved: &Saved,
        code_style: &CodeStyle,
        window: &mut Window,
        cx: &mut Context<Shell>,
    ) -> Self {
        let search = cx.new(|cx| ProjectSearch::new(project, window, cx));
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        let terminal = cx.new(|cx| {
            let mut panel = TerminalPanel::new(project.to_path_buf(), code_style, cx);
            if let Some(index) = panel
                .shell_names()
                .iter()
                .position(|name| Some(*name) == saved.shell.as_deref())
            {
                panel.set_default(index);
            }
            panel
        });
        cx.subscribe_in(
            &terminal,
            window,
            |shell, _, event: &TerminalEvent, window, cx| match event {
                TerminalEvent::Empty => shell.hide_terminal(window, cx),
                TerminalEvent::Open(link) => shell.open_link(link.clone(), cx),
                TerminalEvent::Close => shell.hide_terminal(window, cx),
                TerminalEvent::SetUpEnded(set_up) => {
                    let ended = *set_up;
                    shell
                        .connect
                        .update(cx, |connect, cx| connect.finished(ended, cx));
                }
                TerminalEvent::SendToChat(text) => shell.quote_in_message(text, window, cx),
            },
        )
        .detach();
        let git = cx.new(|cx| GitTab::new(project.to_path_buf(), code_style, window, cx));
        cx.subscribe_in(&git, window, |shell, _, event: &GitEvent, window, cx| {
            shell.hear_changes_tab(event, window, cx);
        })
        .detach();
        cx.observe(&git, |shell, git, cx| {
            let edition = git.read(cx).edition();
            if shell.panes.git_edition != edition {
                shell.panes.git_edition = edition;
                cx.notify();
            }
        })
        .detach();
        let branch_pull = cx.new(|_| BranchPull::default());
        cx.observe(&branch_pull, |_, _, cx| cx.notify()).detach();
        Self {
            folder: project.to_path_buf(),
            file_links: LinksByFolder::at(project.to_path_buf()),
            dock: RightDock::Closed,
            panel: SidePanel::default(),
            file: None,
            git,
            terminal,
            terminal_height: saved.layout.terminal_height,
            column_width: saved.layout.column_width,
            sidebar_width: within_limits(saved.layout.sidebar_width),
            chat_widths: (0., 0.),
            covered_right: 0.,
            drag: DragState::Idle,
            open_in: cx.new(|_| OpenIn::new()),
            open_folder_in: cx.new(|_| OpenIn::at_folder(project.to_path_buf())),
            branch_pull,
            search,
            file_scroll: Glide::new(),
            plan_scroll: ScrollHandle::new(),
            side_box: SideBox::default(),
            helper_scroll: Glide::new(),
            card_over_chat: CardOverChat::default(),
            card_motion: Presence::new(true),
            column_motion: Presence::new(false),
            last_column: ColumnContent::Panel(OpenPanel {
                size: PanelSize::Beside,
                view: PanelView::Tabs,
            }),
            layout: PaneLayout::default(),
            git_edition: 0,
        }
    }
}

impl Shell {
    pub(super) fn open_link(&mut self, link: FileLink, cx: &mut Context<Self>) {
        match link.line {
            Some(line) => self.open_line(link.path, line, cx),
            None => self.open_file(link.path, cx),
        }
    }

    fn open_line(&mut self, path: SharedString, line: u32, cx: &mut Context<Self>) {
        self.open_at(path, Some(line), cx);
        let top_line = line.saturating_sub(6) as f32;
        self.panes
            .file_scroll
            .jump_to(top_line * self.code_style.line_height());
    }

    pub(super) fn open_file(&mut self, path: SharedString, cx: &mut Context<Self>) {
        self.open_at(path, None, cx);
        self.panes.file_scroll.jump_to(0.);
    }

    fn open_at(&mut self, path: SharedString, line: Option<u32>, cx: &mut Context<Self>) {
        let file = FileView::open(path.clone(), line, &self.panes.folder);
        let target = self.panes.folder.join(path.as_ref());
        let target_line = file.line();
        self.panes
            .open_in
            .update(cx, |open_in, _| open_in.aim(target, target_line));
        self.tree.reveal(&path);
        self.panes.file = Some(file);
        self.show_tab(PanelTab::Files);
        cx.notify();
    }

    fn file_actions(cx: &Context<Self>) -> files_tab::Actions {
        files_tab::Actions {
            open: Self::callback(cx, |shell, path, _, cx| shell.open_file(path, cx)),
            open_line: Self::callback2(cx, |shell, path, line, _, cx| {
                shell.open_line(path, line, cx);
            }),
            folder: Self::callback(cx, |shell, path: SharedString, _, cx| {
                shell.tree.toggle(&path);
                cx.notify();
            }),
            pick: Self::callback2(cx, |shell, line, extend, _, cx| {
                if let Some(file) = shell.panes.file.as_mut() {
                    file.pick(line, extend);
                }
                cx.notify();
            }),
            choose_folder: Self::action(cx, |shell, _, cx| shell.choose_folder(cx)),
            add_to_chat: Self::action(cx, |shell, window, cx| {
                if let Some(lines) = shell.panes.file.as_mut().and_then(FileView::take_picked) {
                    shell.attach_lines(lines, window, cx);
                }
            }),
        }
    }

    pub(super) fn attach_lines(
        &mut self,
        lines: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.attached_files_mut().push(lines);
        self.active_input()
            .clone()
            .update(cx, |input, cx| crate::text_box::type_in(input, window, cx));
    }

    fn quote_in_message(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.add_to_message(&format!("```\n{text}\n```\n"), window, cx);
    }

    pub(super) fn add_to_message(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = self.active_input().clone();
        input.update(cx, |input, cx| {
            let written = input.value();
            let start = if written.is_empty() { "" } else { "\n\n" };
            input.set_cursor_position(end_of(&written), window, cx);
            input.insert(format!("{start}{text}"), window, cx);
            crate::text_box::type_in(input, window, cx);
        });
        self.keep_draft(cx);
        cx.notify();
    }

    pub(super) fn toggle_panel(&mut self) {
        if self.panes.dock.is_panel_open() {
            self.panes.dock.close_panel();
        } else {
            self.panes.dock.open_panel(PanelView::Tabs);
        }
    }

    pub(super) fn show_tab(&mut self, tab: PanelTab) {
        self.panes.panel.show(tab);
        self.panes.dock.open_panel(PanelView::Tabs);
    }

    pub(super) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes.dock.is_terminal_open() {
            self.hide_terminal(window, cx);
        } else {
            self.panes.dock.open_terminal();
            self.panes
                .terminal
                .update(cx, |terminal, cx| terminal.open(window, cx));
        }
        cx.notify();
    }

    fn hide_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panes.dock.close_terminal();
        let input = self.active_input().clone();
        input.update(cx, |state, cx| crate::text_box::type_in(state, window, cx));
        cx.notify();
    }

    pub(super) fn resize_follower(cx: &Context<Self>) -> impl IntoElement + use<> {
        let shell = cx.entity();
        canvas(
            |_, _, _| {},
            move |_, (), window, _| {
                let moved = shell.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && moved.read(cx).panes.is_resizing() {
                        moved.update(cx, |shell, cx| shell.follow_resize(event, window, cx));
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    let is_release =
                        phase == DispatchPhase::Capture && event.button == MouseButton::Left;
                    if is_release && shell.read(cx).panes.is_resizing() {
                        shell.update(cx, Self::end_resize);
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    fn follow_resize(&mut self, event: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.end_resize(cx);
            return;
        }
        self.resize_pane(event.position, window);
        cx.notify();
    }

    fn end_resize(&mut self, cx: &mut Context<Self>) {
        self.panes.drag = DragState::Idle;
        self.schedule_save(cx);
        cx.notify();
    }

    fn resize_pane(&mut self, cursor: Point<Pixels>, window: &Window) {
        let DragState::Active(drag) = self.panes.drag else {
            return;
        };
        let panel = panel_size(window, self.panel_left(window));
        let max_width = f32::from(panel.width) - MIN_CONTENT_WIDTH - PANE_GAP * 2.;
        match drag.target {
            ResizeTarget::SidebarWidth => {
                self.drag_sidebar_to(px(drag.start_size) + cursor.x - drag.start_pos);
            }
            ResizeTarget::ColumnWidth => {
                let width = drag.start_size + f32::from(drag.start_pos - cursor.x);
                self.panes.dock.unfull_panel();
                self.panes.column_width =
                    width.clamp(side_panel::NARROWEST, max_width.max(side_panel::NARROWEST));
            }
            ResizeTarget::TerminalHeight => {
                let height = drag.start_size + f32::from(drag.start_pos - cursor.y);
                let max_height = f32::from(panel.height) - PANE_GAP * 2. - 160.;
                self.panes.terminal_height = height.clamp(
                    terminal_panel::LOWEST,
                    max_height.max(terminal_panel::LOWEST),
                );
            }
        }
    }

    fn start_resize(
        target: ResizeTarget,
        start_size: f32,
        cx: &Context<Self>,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |shell, event: &MouseDownEvent, _, cx| {
            shell.panes.grab(target, start_size, event.position);
            cx.stop_propagation();
        })
    }

    fn panel_view(
        &self,
        tab: PanelTab,
        width: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        match tab {
            PanelTab::Plan => self
                .plan_view(cx)
                .unwrap_or_else(|| div().into_any_element()),
            PanelTab::SideChat => self
                .side_chat_view(window, cx)
                .unwrap_or_else(|| div().into_any_element()),
            PanelTab::Changes => self.panes.git.clone().into_any_element(),
            PanelTab::Files => {
                let git = self.panes.git.read(cx);
                files_tab::files_tab(
                    &files_tab::Contents {
                        view: self.panes.file.as_ref(),
                        rows: self.tree.rows(),
                        change_to: &|path| git.counts_of(path),
                        search: self.panes.search.read(cx),
                        scroll: &self.panes.file_scroll,
                        open_in: self.panes.open_in.clone(),
                        width,
                    },
                    &self.code_style,
                    &Self::file_actions(cx),
                )
                .into_any_element()
            }
        }
    }

    fn side_panel(
        &self,
        width: f32,
        content: &ColumnContent,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let frame = div()
            .debug_selector(|| "side-panel".to_owned())
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col();
        if let Some(helpers) = self.helpers_view(window, cx) {
            return frame.child(helpers);
        }
        let panel = self.panes.panel;
        let second = panel.second();
        let view_width = if second.is_some() { width / 2. } else { width };
        let header = side_panel::Header {
            panel,
            plan: self.thread_plan(),
            side_chat: self.side_chat_tab(),
            changed: self.panes.git.read(cx).count().unwrap_or(0),
            size: if content.is_full_panel() {
                PanelSize::Full
            } else {
                PanelSize::Beside
            },
            width,
        };
        let actions = side_panel::Actions {
            act: Self::callback(cx, |shell, act, _, cx| {
                shell.panes.panel.act(act);
                cx.notify();
            }),
            toggle_full: Self::action(cx, |shell, _, _| {
                shell.panes.panel.act(PanelAct::CloseTools);
                shell.panes.dock.toggle_panel_full();
            }),
            close: Self::action(cx, |shell, _, _| shell.panes.dock.close_panel()),
        };
        frame
            .child(side_panel::header(&header, actions))
            .child(side_panel::body(
                self.panel_view(panel.tab, view_width, window, cx),
                second.map(|tab| self.panel_view(tab, view_width, window, cx)),
            ))
    }

    fn terminal(&self, content: &ColumnContent, cx: &Context<Self>) -> Div {
        let height = self.panes.terminal_height;
        let terminal = div().debug_selector(|| "terminal".to_owned());
        let grid = lift_view(&self.panes.terminal, Tall::Filling);
        if content.panel().is_none() {
            return terminal.flex_1().min_h_0().child(grid);
        }
        let shell = cx.entity();
        let edge = lift_across(px(RESIZE_HANDLE_WIDTH), move |_, cx| {
            shell.update(cx, |_, cx| Self::terminal_edge(height, cx))
        });
        terminal
            .relative()
            .h(px(height))
            .flex_none()
            .border_t_1()
            .border_color(theme::divider())
            .child(grid)
            .child(
                div()
                    .absolute()
                    .top(px(-RESIZE_HANDLE_WIDTH / 2.))
                    .left_0()
                    .w_full()
                    .child(edge),
            )
    }

    fn terminal_edge(height: f32, cx: &Context<Self>) -> AnyElement {
        div()
            .id("terminal-edge")
            .debug_selector(|| "terminal-edge".to_owned())
            .occlude()
            .size_full()
            .cursor_row_resize()
            .on_mouse_down(
                MouseButton::Left,
                Self::start_resize(ResizeTarget::TerminalHeight, height, cx),
            )
            .into_any_element()
    }

    pub(super) fn column(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let Column { shows, width, .. } = &self.panes.layout.column;
        div()
            .size_full()
            .flex()
            .flex_col()
            .rounded(px(PANE_RADIUS))
            .border_1()
            .border_color(theme::ink(0.1))
            .bg(theme::surface(1.))
            .overflow_hidden()
            .when(shows.panel().is_some(), |frame| {
                frame.child(self.side_panel(*width, shows, window, cx))
            })
            .when(shows.has_terminal(), |frame| {
                frame.child(self.terminal(shows, cx))
            })
            .into_any_element()
    }

    fn right_column(&self, regions: &Regions, window: &Window, cx: &Context<Self>) -> Div {
        let Column {
            width, progress, ..
        } = &self.panes.layout.column;
        let column = regions
            .of(Region::Column)
            .draw(Motion::at(*progress), window);
        div()
            .occlude()
            .absolute()
            .top(px(PANE_GAP))
            .bottom(px(PANE_GAP))
            .right(px(PANE_GAP - 24. * (1. - progress)))
            .w(px(*width))
            .opacity(*progress)
            .child(column)
            .child(
                div()
                    .id("column-edge")
                    .debug_selector(|| "column-edge".to_owned())
                    .occlude()
                    .absolute()
                    .top_0()
                    .left(px(-RESIZE_HANDLE_WIDTH / 2.))
                    .w(px(RESIZE_HANDLE_WIDTH))
                    .h_full()
                    .cursor_col_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        Self::start_resize(ResizeTarget::ColumnWidth, *width, cx),
                    ),
            )
    }

    fn narrowest_column(&self, content: &ColumnContent) -> f32 {
        match self.panes.panel.views {
            Views::Two if content.panel().is_some() => side_panel::NARROWEST_WITH_TWO_VIEWS,
            Views::One | Views::Two => side_panel::NARROWEST,
        }
    }

    fn width_of(&self, column: &ColumnContent, panel_width: f32) -> f32 {
        let narrowest = self.narrowest_column(column);
        column_width(
            panel_width,
            (self.panes.column_width.max(narrowest), narrowest),
            column.is_full_panel(),
        )
    }

    pub(super) fn card_place(&self, window: &Window) -> CardPlace {
        let Some(thread) = self.current() else {
            return CardPlace::Away;
        };
        let panel_width = f32::from(panel_size(window, self.panel_left(window)).width);
        let has_room = self.has_room_for_card(panel_width);
        match (has_room, thread.session_card, self.panes.card_over_chat) {
            (true, SessionCard::Shown, _) => CardPlace::BesideChat,
            (false, _, CardOverChat::Open) => CardPlace::OverChat,
            (true, SessionCard::Hidden, _) | (false, _, CardOverChat::Closed) => CardPlace::Away,
        }
    }

    pub(super) fn toggle_session_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel_width = f32::from(panel_size(window, self.panel_left(window)).width);
        let has_room = self.has_room_for_card(panel_width);
        if has_room {
            if let Some(thread) = self.current_mut() {
                thread.session_card = thread.session_card.toggled();
                let id = thread.id;
                self.remember_look(id, cx);
            }
        } else {
            self.panes.card_over_chat = self.panes.card_over_chat.toggled();
        }
        cx.notify();
    }

    fn has_room_for_card(&self, panel_width: f32) -> bool {
        self.panes.dock == RightDock::Closed && panel_width >= MIN_CONTENT_WIDTH + CARD_ROOM
    }

    pub(super) fn is_chat_covered(&self, window: &Window) -> bool {
        let RightDock::Column(column) = &self.panes.dock else {
            return false;
        };
        let panel_width = f32::from(panel_size(window, self.panel_left(window)).width);
        self.width_of(column, panel_width) + PANE_GAP * 2. >= panel_width
    }

    pub(super) fn chat_width(&self, window: &Window) -> f32 {
        let panel_width = f32::from(panel_size(window, self.panel_left(window)).width);
        match &self.panes.dock {
            RightDock::Closed => panel_width,
            RightDock::Column(column) => panel_width - self.width_of(column, panel_width),
        }
    }

    pub(super) fn has_room_for_updates(&self, window: &Window) -> bool {
        self.place() == Place::Home && !self.is_chat_covered(window)
    }

    fn keep_chats_at_end(&mut self, widths: (f32, f32)) {
        if self.panes.chat_widths == widths {
            return;
        }
        self.panes.chat_widths = widths;
        for thread in [self.current(), self.chat_in_panel()].into_iter().flatten() {
            if thread.transcript.is_at_end() {
                thread.transcript.scroll_to_bottom();
            }
        }
    }

    pub(super) fn lay_out_panes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let column_visible = if let RightDock::Column(content) = &self.panes.dock {
            self.panes.last_column = content.clone();
            true
        } else {
            false
        };
        self.panes.column_motion.set_visible(column_visible);
        let progress = self.panes.column_motion.progress(window);
        let panel_width = f32::from(panel_size(window, self.panel_left(window)).width);
        let last_column = self.panes.last_column.clone();
        let width = self.width_of(&last_column, panel_width);
        let changes_width = match self.panes.panel.views {
            Views::One => width,
            Views::Two => width / 2.,
        };
        self.panes
            .git
            .update(cx, |git, cx| git.set_width(changes_width, cx));
        let covered_right = (width + PANE_GAP * 2.) * progress;
        self.panes.covered_right = covered_right;
        let card_place = self.card_place(window);
        if card_place != CardPlace::OverChat {
            self.panes.card_over_chat = CardOverChat::Closed;
        }
        self.panes
            .card_motion
            .set_visible(card_place == CardPlace::BesideChat);
        let card_shown = match self.place() {
            Place::Thread(_) => self.panes.card_motion.progress(window),
            Place::Home | Place::Settings | Place::PullRequests | Place::PullRequest(_) => 0.,
        };
        let covered_right = covered_right.max(CARD_ROOM * card_shown);
        let (left_inset, right_inset) =
            content_insets(panel_width, max_content_width(self.place()), covered_right);
        self.keep_chats_at_end((panel_width - left_inset - right_inset, width));
        self.panes.layout = PaneLayout {
            column: Column {
                shows: last_column,
                width,
                progress,
            },
            card_shown,
            left_inset,
            right_inset,
            coverage: if covered_right >= panel_width {
                Coverage::Covered
            } else {
                Coverage::InView
            },
        };
    }

    pub(super) fn card_on_show(&self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        match self.card_place(window) {
            CardPlace::OverChat => self.card_over_chat(window, cx),
            CardPlace::BesideChat | CardPlace::Away => {
                self.card_beside_chat(self.panes.layout.card_shown, cx)
            }
        }
    }

    pub(super) fn with_panes(
        &self,
        regions: &Regions,
        entering: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let layout = &self.panes.layout;
        let coverage = layout.coverage;
        let is_over_chat = self.card_place(window) == CardPlace::OverChat;
        let card = |shown: f32| {
            let card = regions
                .of(Region::SessionCard)
                .draw(Motion::at(shown), window);
            div().absolute().inset_0().child(card)
        };
        div()
            .absolute()
            .size_full()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .pl(px(layout.left_inset))
                    .pr(px(layout.right_inset))
                    .when(coverage == Coverage::Covered, |chat| chat.invisible())
                    .child(self.screen_or_chat(regions, (entering, coverage), window)),
            )
            .when(!is_over_chat && layout.card_shown > 0., |panel| {
                panel.child(card(layout.card_shown))
            })
            .when(layout.column.progress > 0., |panel| {
                panel.child(self.right_column(regions, window, cx))
            })
            .when(is_over_chat, |panel| panel.child(card(1.)))
    }
}

struct Column {
    shows: ColumnContent,
    width: f32,
    progress: f32,
}

impl Default for Column {
    fn default() -> Self {
        Self {
            shows: ColumnContent::Terminal,
            width: 0.,
            progress: 0.,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Coverage {
    #[default]
    InView,
    Covered,
}

#[derive(Default)]
pub(super) struct PaneLayout {
    column: Column,
    card_shown: f32,
    pub(super) left_inset: f32,
    right_inset: f32,
    coverage: Coverage,
}

pub(super) const FRAME_MARGIN: f32 = 8.;

pub(super) fn panel_origin(left: f32) -> Point<Pixels> {
    gpui::point(px(left), px(title_bar::HEIGHT))
}

pub(super) fn panel_size(window: &Window, left: f32) -> Size<Pixels> {
    let viewport = window.viewport_size();
    let origin = panel_origin(left);
    size(
        viewport.width - origin.x - px(FRAME_MARGIN),
        viewport.height - origin.y - px(FRAME_MARGIN),
    )
}

fn max_content_width(place: Place) -> f32 {
    match place {
        Place::PullRequests | Place::PullRequest(_) | Place::Settings => f32::INFINITY,
        Place::Home => crate::home::MAX_PANEL_WIDTH,
        Place::Thread(_) => MAX_CONVERSATION_WIDTH,
    }
}

fn content_insets(panel_width: f32, max_width: f32, covered_right: f32) -> (f32, f32) {
    let centered_margin = ((panel_width - max_width) / 2.).max(0.);
    if panel_width - covered_right < MIN_CONTENT_WIDTH {
        return (centered_margin, centered_margin);
    }
    let right_inset = covered_right.max(centered_margin);
    let left_inset = centered_margin
        .min(panel_width - right_inset - MIN_CONTENT_WIDTH)
        .max(0.);
    (left_inset, right_inset)
}

fn column_width(panel_width: f32, (preferred, min_width): (f32, f32), full_width: bool) -> f32 {
    let beside_width = preferred.min(panel_width - MIN_CONTENT_WIDTH - PANE_GAP * 2.);
    if full_width || beside_width < min_width {
        panel_width - PANE_GAP * 2.
    } else {
        beside_width
    }
}

fn end_of(text: &str) -> Position {
    let last_line = u32::try_from(text.matches('\n').count()).unwrap_or(u32::MAX);
    Position::new(last_line, u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversation_keeps_left_edge_while_pane_opens() {
        let panel_width = 1600.;
        let (left, right) = content_insets(panel_width, MAX_CONVERSATION_WIDTH, 0.);
        assert_eq!((left, right), (416., 416.));
        for covered in [200., 416., 560., 704.] {
            let (left, right) = content_insets(panel_width, MAX_CONVERSATION_WIDTH, covered);
            assert_eq!(left, 416.);
            assert_eq!(right, covered.max(416.));
        }
    }

    #[test]
    fn conversation_shifts_left_only_at_minimum_readable_width() {
        let panel_width = 1400.;
        let (left, right) = content_insets(panel_width, MAX_CONVERSATION_WIDTH, 800.);
        assert_eq!(right, 800.);
        assert_eq!(left, 120.);
        assert_eq!(panel_width - left - right, MIN_CONTENT_WIDTH);
    }

    #[test]
    fn oversized_pane_overlays_centered_conversation() {
        assert_eq!(
            content_insets(900., MAX_CONVERSATION_WIDTH, 500.),
            (66., 66.)
        );
    }

    #[test]
    fn pull_requests_and_settings_fill_panel_while_conversation_centers() {
        for place in [Place::PullRequests, Place::Settings] {
            assert_eq!(
                content_insets(1600., max_content_width(place), 0.),
                (0., 0.)
            );
        }
        assert_eq!(
            content_insets(1600., max_content_width(Place::Thread(1)), 0.),
            (416., 416.)
        );
    }

    #[test]
    fn home_screen_allows_full_composer_width_with_padding() {
        let panel_width = 1600.;
        let (left, right) = content_insets(panel_width, max_content_width(Place::Home), 0.);
        assert_eq!(panel_width - left - right, crate::home::MAX_PANEL_WIDTH);
    }

    #[test]
    fn column_fills_panel_when_fullscreen_or_too_narrow_beside_conversation() {
        let panel_width = 1600.;
        let preferred = (700., side_panel::NARROWEST);
        assert_eq!(column_width(panel_width, preferred, false), 700.);
        assert_eq!(
            column_width(panel_width, preferred, true),
            panel_width - PANE_GAP * 2.
        );
        let narrow = MIN_CONTENT_WIDTH + PANE_GAP * 2. + side_panel::NARROWEST - 1.;
        assert_eq!(
            column_width(narrow, preferred, false),
            narrow - PANE_GAP * 2.
        );
    }
}
