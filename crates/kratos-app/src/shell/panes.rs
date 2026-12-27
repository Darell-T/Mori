use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ParentElement, Pixels, Point, SharedString, Size,
    StatefulInteractiveElement, Styled, Window, div, px, size,
};

use super::{
    Shell,
    git_link::{ChangesView, OpenDiff, Undo},
};
use crate::{
    code::{CodeStyle, Columns},
    diff::{self, Diff, Review, Shape},
    file_link::{FileLink, ProjectFileLinks},
    files_tab::{self, FileView},
    git_tab::{GitEvent, GitTab},
    motion::{Glide, Presence},
    open_in::OpenIn,
    project_search::ProjectSearch,
    saved::Saved,
    session::{self, Section},
    side_panel::{self, PanelAct, PanelSize, PanelTab, SidePanel, Views},
    sidebar,
    terminal_panel::{self, TerminalEvent, TerminalPanel},
    theme,
    threads::Place,
    title_bar,
    ui::{self, text_button},
};

const PANE_GAP: f32 = 10.;
const PANE_RADIUS: f32 = 12.;
const MIN_CONTENT_WIDTH: f32 = 480.;
const MAX_CONVERSATION_WIDTH: f32 = 768.;
const RESIZE_HANDLE_WIDTH: f32 = 8.;
const CHANGES_LIST_NARROWEST: f32 = 170.;
const CHANGES_LIST_WIDEST: f32 = 240.;
const CHANGES_LIST_SHARE: f32 = 0.3;
const CHANGES_NARROW: f32 = 460.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ColumnContent {
    Panel(PanelSize),
    Terminal,
    Both(PanelSize),
}

impl ColumnContent {
    fn has_panel(self) -> bool {
        matches!(self, Self::Panel(_) | Self::Both(_))
    }

    fn has_terminal(self) -> bool {
        matches!(self, Self::Terminal | Self::Both(_))
    }

    fn is_full_panel(self) -> bool {
        matches!(
            self,
            Self::Panel(PanelSize::Full) | Self::Both(PanelSize::Full)
        )
    }

    fn unfull(self) -> Self {
        match self {
            Self::Panel(_) => Self::Panel(PanelSize::Beside),
            Self::Both(_) => Self::Both(PanelSize::Beside),
            Self::Terminal => Self::Terminal,
        }
    }

    fn toggle_full(self) -> Self {
        match self {
            Self::Panel(PanelSize::Beside) => Self::Panel(PanelSize::Full),
            Self::Panel(PanelSize::Full) => Self::Panel(PanelSize::Beside),
            Self::Both(PanelSize::Beside) => Self::Both(PanelSize::Full),
            Self::Both(PanelSize::Full) => Self::Both(PanelSize::Beside),
            Self::Terminal => Self::Terminal,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum RightDock {
    #[default]
    Closed,
    SessionCard,
    Column(ColumnContent),
}

impl RightDock {
    pub(super) fn is_panel_open(self) -> bool {
        matches!(self, Self::Column(content) if content.has_panel())
    }

    pub(super) fn is_terminal_open(self) -> bool {
        matches!(self, Self::Column(content) if content.has_terminal())
    }

    pub(super) fn is_full_panel(self) -> bool {
        matches!(self, Self::Column(content) if content.is_full_panel())
    }

    pub(super) fn open_panel(&mut self) {
        *self = match *self {
            Self::Closed | Self::SessionCard => {
                Self::Column(ColumnContent::Panel(PanelSize::Beside))
            }
            Self::Column(ColumnContent::Terminal) => {
                Self::Column(ColumnContent::Both(PanelSize::Beside))
            }
            Self::Column(content) => Self::Column(content),
        };
    }

    pub(super) fn close_panel(&mut self) {
        *self = match *self {
            Self::Column(ColumnContent::Both(_)) => Self::Column(ColumnContent::Terminal),
            Self::Column(ColumnContent::Panel(_)) => Self::Closed,
            other => other,
        };
    }

    pub(super) fn unfull_panel(&mut self) {
        if let Self::Column(content) = *self {
            *self = Self::Column(content.unfull());
        }
    }

    pub(super) fn toggle_panel_full(&mut self) {
        if let Self::Column(content) = *self {
            *self = Self::Column(content.toggle_full());
        }
    }

    pub(super) fn open_terminal(&mut self) {
        *self = match *self {
            Self::Closed | Self::SessionCard => Self::Column(ColumnContent::Terminal),
            Self::Column(ColumnContent::Panel(size)) => Self::Column(ColumnContent::Both(size)),
            Self::Column(content) => Self::Column(content),
        };
    }

    pub(super) fn close_terminal(&mut self) {
        *self = match *self {
            Self::Column(ColumnContent::Both(size)) => Self::Column(ColumnContent::Panel(size)),
            Self::Column(ColumnContent::Terminal) => Self::Closed,
            other => other,
        };
    }
}

#[derive(Clone, Copy)]
enum ResizeTarget {
    Card,
    ColumnWidth,
    TerminalHeight,
}

#[derive(Clone, Copy)]
pub(super) struct ResizeDrag {
    target: ResizeTarget,
    start_pos: Pixels,
    start_size: f32,
}

#[derive(Clone, Copy, Default)]
pub(super) enum DragState {
    #[default]
    Idle,
    Active(ResizeDrag),
}

pub(super) struct PaneState {
    pub(super) folder: PathBuf,
    pub(super) file_links: ProjectFileLinks,
    pub(super) dock: RightDock,
    pub(super) panel: SidePanel,
    pub(super) file: Option<FileView>,
    pub(super) changes: ChangesView,
    pub(super) git: Entity<GitTab>,
    pub(super) terminal: Entity<TerminalPanel>,
    pub(super) terminal_height: f32,
    collapsed_sections: Vec<Section>,
    pub(super) card_width: f32,
    pub(super) column_width: f32,
    chat_widths: (f32, f32),
    pub(super) drag: DragState,
    pub(super) open_in: Entity<OpenIn>,
    pub(super) search: Entity<ProjectSearch>,
    pub(super) file_scroll: Glide,
    card_motion: Presence,
    column_motion: Presence,
    last_column: ColumnContent,
}

impl PaneState {
    fn grab(&mut self, target: ResizeTarget, start_size: f32, at: Point<Pixels>) {
        let start_pos = match target {
            ResizeTarget::Card | ResizeTarget::ColumnWidth => at.x,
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
                TerminalEvent::Empty | TerminalEvent::Close => shell.hide_terminal(window, cx),
                TerminalEvent::Open(link) => shell.open_link(link.clone(), cx),
            },
        )
        .detach();
        let git = cx.new(|cx| GitTab::new(project.to_path_buf(), window, cx));
        cx.subscribe(&git, |shell, _, event: &GitEvent, cx| {
            shell.show_change(event, cx);
        })
        .detach();
        cx.observe(&git, |_, _, cx| cx.notify()).detach();
        Self {
            folder: project.to_path_buf(),
            file_links: ProjectFileLinks::new(project.to_path_buf()),
            dock: RightDock::Closed,
            panel: SidePanel::default(),
            file: None,
            changes: ChangesView::new(cx.new(|_| OpenIn::new())),
            git,
            terminal,
            terminal_height: saved.layout.terminal_height,
            collapsed_sections: Vec::new(),
            card_width: saved.layout.card_width,
            column_width: saved.layout.column_width,
            chat_widths: (0., 0.),
            drag: DragState::Idle,
            open_in: cx.new(|_| OpenIn::new()),
            search,
            file_scroll: Glide::new(),
            card_motion: Presence::new(false),
            column_motion: Presence::new(false),
            last_column: ColumnContent::Panel(PanelSize::Beside),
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
            .update(cx, |input, cx| input.focus(window, cx));
    }

    pub(super) fn toggle_panel(&mut self) {
        if self.panes.dock.is_panel_open() {
            self.panes.dock.close_panel();
        } else {
            self.panes.dock.open_panel();
        }
    }

    pub(super) fn show_tab(&mut self, tab: PanelTab) {
        self.panes.panel.show(tab);
        self.panes.dock.open_panel();
    }

    pub(super) fn is_card_visible(&self) -> bool {
        self.panes.dock == RightDock::SessionCard
    }

    pub(super) fn toggle_card(&mut self) {
        if self.current().is_none() {
            return;
        }
        self.panes.dock = if self.is_card_visible() {
            RightDock::Closed
        } else {
            RightDock::SessionCard
        };
    }

    fn toggle_section(&mut self, section: Section) {
        ui::toggle_item(&mut self.panes.collapsed_sections, section);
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
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub(super) fn resize_pane(&mut self, cursor: Point<Pixels>, window: &Window) {
        let DragState::Active(drag) = self.panes.drag else {
            return;
        };
        let panel = panel_size(window, self.sidebar_open());
        let max_width = f32::from(panel.width) - MIN_CONTENT_WIDTH - PANE_GAP * 2.;
        match drag.target {
            ResizeTarget::Card => {
                let width = drag.start_size + f32::from(drag.start_pos - cursor.x);
                self.panes.card_width = width.clamp(session::NARROWEST, session::WIDEST);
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

    fn changes_view(&self, width: f32, cx: &Context<Self>) -> AnyElement {
        let list = self.panes.git.clone();
        let Some(open) = self.panes.changes.open.as_ref() else {
            return div()
                .size_full()
                .min_h_0()
                .flex()
                .flex_col()
                .child(list)
                .into_any_element();
        };
        let is_narrow = width < CHANGES_NARROW;
        let list_side = div()
            .flex()
            .flex_none()
            .flex_col()
            .border_color(theme::divider());
        div()
            .size_full()
            .min_h_0()
            .flex()
            .map(|tab| {
                if is_narrow {
                    tab.flex_col()
                        .child(list_side.h(gpui::relative(0.4)).border_b_1().child(list))
                } else {
                    let list_width = (width * CHANGES_LIST_SHARE)
                        .clamp(CHANGES_LIST_NARROWEST, CHANGES_LIST_WIDEST);
                    tab.child(list_side.w(px(list_width)).border_r_1().child(list))
                }
            })
            .child(self.diff_pane(open, cx))
            .into_any_element()
    }

    fn diff_pane(&self, open: &OpenDiff, cx: &Context<Self>) -> Div {
        let shape = self.panes.changes.shape;
        let shown = open.shown();
        let undo = (open.undo == Undo::Offered).then(|| {
            Self::callback(cx, |shell, hunk, _, cx| {
                if let Some(open) = &shell.panes.changes.open {
                    let diff = open.diff.clone();
                    shell
                        .panes
                        .git
                        .update(cx, |git, cx| git.undo(diff, hunk, cx));
                }
            })
        });
        let mut under = |_| Vec::new();
        let review = Review {
            picked: open.picked(),
            pick: Self::callback2(cx, |shell, line, extend, _, cx| {
                if let Some(open) = shell.panes.changes.open.as_mut() {
                    open.pick(line, extend);
                }
                cx.notify();
            }),
            undo,
            show_more: Self::callback(cx, |shell, gap, _, cx| {
                if let Some(open) = shell.panes.changes.open.as_mut() {
                    open.show_more(gap);
                }
                cx.notify();
            }),
            file_length: open.file_length(),
            under: &mut under,
        };
        let scroll = &self.panes.changes.scroll;
        let content = match shape {
            Shape::Unified => scroll
                .over(diff::unified(&shown, &self.code_style, review).scrolling(&scroll.handle)),
            Shape::SideBySide => {
                let sides = diff::side_by_side(&shown, &self.code_style, review);
                scroll.over(Columns::beside(sides.old, sides.new, &scroll.handle))
            }
        };
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.diff_header(open, shape, cx))
            .child(content)
    }

    fn diff_header(&self, open: &OpenDiff, shape: Shape, cx: &Context<Self>) -> Div {
        let shape_button = |id: &'static str, label: &'static str, target: Shape| {
            let active = shape == target;
            div()
                .id(id)
                .h(px(24.))
                .px(px(8.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .text_size(px(12.))
                .cursor_pointer()
                .map(|button| {
                    if active {
                        button.bg(theme::on_glass()).text_color(theme::text())
                    } else {
                        button.text_color(theme::text_muted())
                    }
                })
                .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                .on_click(cx.listener(move |shell, _, _, cx| {
                    shell.panes.changes.shape = target;
                    cx.notify();
                }))
                .child(label)
        };
        let add_to_chat = open.picked().map(|_| {
            text_button("add-diff-to-chat", "Add to chat").on_click(cx.listener(
                |shell, _, window, cx| {
                    if let Some(lines) = shell
                        .panes
                        .changes
                        .open
                        .as_mut()
                        .and_then(OpenDiff::take_picked)
                    {
                        shell.attach_lines(lines, window, cx);
                    }
                },
            ))
        });
        div()
            .h(px(36.))
            .flex_none()
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(theme::divider())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .text_color(theme::text())
                    .child(SharedString::from(open.diff.path.as_ref().to_owned())),
            )
            .child(diff::counts(&open.diff))
            .children(add_to_chat)
            .child(shape_button("diff-unified", "Unified", Shape::Unified))
            .child(shape_button("diff-split", "Split", Shape::SideBySide))
            .child(self.panes.changes.open_in.clone())
    }

    fn panel_view(&self, tab: PanelTab, width: f32, cx: &Context<Self>) -> AnyElement {
        match tab {
            PanelTab::Changes => self.changes_view(width, cx),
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

    fn side_panel(&self, width: f32, content: ColumnContent, cx: &Context<Self>) -> Div {
        let panel = self.panes.panel;
        let second = panel.second();
        let view_width = if second.is_some() { width / 2. } else { width };
        let header = side_panel::Header {
            panel,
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
        div()
            .debug_selector(|| "side-panel".to_owned())
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(side_panel::header(&header, actions))
            .child(side_panel::body(
                self.panel_view(panel.tab, view_width, cx),
                second.map(|tab| self.panel_view(tab, view_width, cx)),
            ))
    }

    fn terminal(&self, content: ColumnContent, cx: &Context<Self>) -> Div {
        let height = self.panes.terminal_height;
        let terminal = div().debug_selector(|| "terminal".to_owned());
        if !content.has_panel() {
            return terminal
                .flex_1()
                .min_h_0()
                .child(self.panes.terminal.clone());
        }
        terminal
            .relative()
            .h(px(height))
            .flex_none()
            .border_t_1()
            .border_color(theme::divider())
            .child(self.panes.terminal.clone())
            .child(
                div()
                    .id("terminal-edge")
                    .debug_selector(|| "terminal-edge".to_owned())
                    .occlude()
                    .absolute()
                    .top(px(-RESIZE_HANDLE_WIDTH / 2.))
                    .left_0()
                    .w_full()
                    .h(px(RESIZE_HANDLE_WIDTH))
                    .cursor_row_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        Self::start_resize(ResizeTarget::TerminalHeight, height, cx),
                    ),
            )
    }

    fn right_column(
        &self,
        width: f32,
        progress: f32,
        content: ColumnContent,
        cx: &Context<Self>,
    ) -> Div {
        let frame = div()
            .size_full()
            .flex()
            .flex_col()
            .rounded(px(PANE_RADIUS))
            .border_1()
            .border_color(theme::ink(0.1))
            .bg(theme::surface(1.))
            .overflow_hidden()
            .when(content.has_panel(), |frame| {
                frame.child(self.side_panel(width, content, cx))
            })
            .when(content.has_terminal(), |frame| {
                frame.child(self.terminal(content, cx))
            });
        div()
            .occlude()
            .absolute()
            .top(px(PANE_GAP))
            .bottom(px(PANE_GAP))
            .right(px(PANE_GAP - 24. * (1. - progress)))
            .w(px(width))
            .opacity(progress)
            .child(frame)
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
                        Self::start_resize(ResizeTarget::ColumnWidth, width, cx),
                    ),
            )
    }

    fn narrowest_column(&self, content: ColumnContent) -> f32 {
        match self.panes.panel.views {
            Views::Two if content.has_panel() => side_panel::NARROWEST_WITH_TWO_VIEWS,
            Views::One | Views::Two => side_panel::NARROWEST,
        }
    }

    fn width_of(&self, column: ColumnContent, panel_width: f32) -> f32 {
        let narrowest = self.narrowest_column(column);
        column_width(
            panel_width,
            (self.panes.column_width.max(narrowest), narrowest),
            column.is_full_panel(),
        )
    }

    fn keep_chats_at_end(&mut self, widths: (f32, f32)) {
        if self.panes.chat_widths == widths {
            return;
        }
        self.panes.chat_widths = widths;
        if let Some(thread) = self.current()
            && thread.transcript.is_at_end()
        {
            thread.transcript.scroll_to_bottom();
        }
    }

    pub(super) fn lay_out_panes(&mut self, window: &mut Window) -> PaneLayout {
        let in_thread = self.current().is_some();
        if !in_thread {
            self.panes.card_motion = Presence::new(false);
        }
        self.panes
            .card_motion
            .set_visible(in_thread && self.is_card_visible());
        let column_visible = if let RightDock::Column(content) = self.panes.dock {
            self.panes.last_column = content;
            true
        } else {
            false
        };
        self.panes.column_motion.set_visible(column_visible);
        let card_progress = self.panes.card_motion.progress(window);
        let column_progress = self.panes.column_motion.progress(window);
        let panel_width = f32::from(panel_size(window, self.sidebar_open()).width);
        let last_column = self.panes.last_column;
        let col_width = self.width_of(last_column, panel_width);
        let covered_right = ((col_width + PANE_GAP * 2.) * column_progress)
            .max((self.panes.card_width + 24.) * card_progress);
        let (left_inset, right_inset) =
            content_insets(panel_width, max_content_width(self.place()), covered_right);
        self.keep_chats_at_end((panel_width - left_inset - right_inset, col_width));
        PaneLayout {
            column: Column {
                shows: last_column,
                width: col_width,
                progress: column_progress,
            },
            card_shown: card_progress,
            left_inset,
            right_inset,
            covers_chat: covered_right >= panel_width,
        }
    }

    pub(super) fn wrap_with_panes(
        &mut self,
        content: AnyElement,
        layout: &PaneLayout,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Column {
            shows,
            width,
            progress,
        } = &layout.column;
        let changes: [&'static Diff; 0] = [];
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .pl(px(layout.left_inset))
                    .pr(px(layout.right_inset))
                    .when(layout.covers_chat, |chat| chat.invisible())
                    .child(content),
            )
            .when(layout.card_shown > 0., |container| {
                container.child(self.session_card(layout.card_shown, &changes, cx))
            })
            .when(*progress > 0., |container| {
                container.child(self.right_column(*width, *progress, *shows, cx))
            })
            .into_any_element()
    }

    fn session_facts(&self, cx: &Context<Self>) -> session::Facts {
        let environment = self.environment.read(cx);
        let thread = self.current();
        let workspace = thread.map_or_else(
            || environment.workspace_target(),
            |thread| thread.workspace.clone(),
        );
        let defaults = thread.map_or(self.defaults, |thread| thread.defaults);
        session::Facts {
            project: workspace.project_label(),
            worktree: workspace.worktree_label(),
            model: defaults.model,
            effort: defaults.effort(),
            access: defaults.access,
        }
    }

    fn session_card(&self, progress: f32, changes: &[&'static Diff], cx: &Context<Self>) -> Div {
        let actions = session::Actions {
            open: Self::callback(cx, |shell, path, _, cx| shell.open_file(path, cx)),
            view_code: Self::action(cx, |shell, _, _| shell.show_tab(PanelTab::Files)),
            toggle: Self::callback(cx, |shell, section, _, cx| {
                shell.toggle_section(section);
                cx.notify();
            }),
        };
        let width = self.panes.card_width;
        div()
            .occlude()
            .absolute()
            .top(px(12.))
            .opacity(progress)
            .right(px(12. - 24. * (1. - progress)))
            .w(px(width + RESIZE_HANDLE_WIDTH))
            .flex()
            .child(
                div()
                    .id("card-edge")
                    .w(px(RESIZE_HANDLE_WIDTH))
                    .flex_none()
                    .cursor_col_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        Self::start_resize(ResizeTarget::Card, width, cx),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(session::card(
                        &session::Contents {
                            changes,
                            context_used: self
                                .current()
                                .and_then(|thread| thread.context.fraction()),
                            hidden: &self.panes.collapsed_sections,
                            facts: self.session_facts(cx),
                        },
                        &actions,
                    )),
            )
    }
}

pub(super) const FRAME_MARGIN: f32 = 8.;

pub(super) fn panel_origin(sidebar_open: bool) -> Point<Pixels> {
    let left = if sidebar_open {
        sidebar::WIDTH
    } else {
        FRAME_MARGIN
    };
    gpui::point(px(left), px(title_bar::HEIGHT))
}

pub(super) fn panel_size(window: &Window, sidebar_open: bool) -> Size<Pixels> {
    let viewport = window.viewport_size();
    let origin = panel_origin(sidebar_open);
    size(
        viewport.width - origin.x - px(FRAME_MARGIN),
        viewport.height - origin.y - px(FRAME_MARGIN),
    )
}

fn max_content_width(place: Place) -> f32 {
    match place {
        Place::PullRequests | Place::PullRequest(_) => f32::INFINITY,
        Place::Home => crate::home::MAX_PANEL_WIDTH,
        Place::Settings | Place::Thread(_) => MAX_CONVERSATION_WIDTH,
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

struct Column {
    shows: ColumnContent,
    width: f32,
    progress: f32,
}

pub(super) struct PaneLayout {
    column: Column,
    card_shown: f32,
    pub(super) left_inset: f32,
    right_inset: f32,
    covers_chat: bool,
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
    fn pull_requests_fill_panel_while_conversation_centers() {
        assert_eq!(
            content_insets(1600., max_content_width(Place::PullRequests), 0.),
            (0., 0.)
        );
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
