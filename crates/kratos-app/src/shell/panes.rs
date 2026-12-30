use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext, Context, Corners, DispatchPhase, Div, Entity, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    Point, ScrollHandle, SharedString, Size, Styled, Window, canvas, div, px, size,
};
use gpui_base::input::Position;

use super::{
    Shell,
    helping::Steering,
    launcher::Launching,
    regions::{Region, Regions},
    side_chat::SideBox,
    sidebar_edge::within_limits,
};
use crate::{
    branch_pull::BranchPull,
    code::CodeStyle,
    composer::{PILL_ABOVE_EDGE, PromptSlot, ROOM_FOR_PILL, floating_reply},
    file_link::{FileLink, LinksByFolder},
    files_tab::{self, Document, FileView},
    frost,
    git_tab::{GitEvent, GitTab},
    lift::{Motion, lift_across, lift_view},
    motion::{Glide, Presence},
    open_in::OpenIn,
    project_search::ProjectSearch,
    saved::{Saved, SessionCard},
    session_card,
    side_panel::{
        self, CloseOutcome, FileKeep, Launcher, PanelSize, PanelTab, SidePanel, launcher,
        strip::Strip,
    },
    terminal_panel::{self, TerminalEvent, TerminalPanel},
    theme,
    threads::Place,
    title_bar,
};

pub(super) const PANE_GAP: f32 = 10.;
const PANE_RADIUS: f32 = 11.;
const SLIDE: f32 = 24.;
const MIN_CONTENT_WIDTH: f32 = 480.;
const MAX_CONVERSATION_WIDTH: f32 = 768.;
const CARD_ROOM: f32 = session_card::WIDTH + PANE_GAP * 2.;
const RESIZE_HANDLE_WIDTH: f32 = 8.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ColumnContent {
    Panel(PanelSize),
    Terminal,
    Both(PanelSize),
}

impl ColumnContent {
    fn panel(&self) -> Option<&PanelSize> {
        match self {
            Self::Panel(panel) | Self::Both(panel) => Some(panel),
            Self::Terminal => None,
        }
    }

    fn panel_mut(&mut self) -> Option<&mut PanelSize> {
        match self {
            Self::Panel(panel) | Self::Both(panel) => Some(panel),
            Self::Terminal => None,
        }
    }

    fn has_terminal(&self) -> bool {
        matches!(self, Self::Terminal | Self::Both(_))
    }

    fn is_full_panel(&self) -> bool {
        self.panel().is_some_and(|panel| *panel == PanelSize::Full)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum RightDock {
    #[default]
    Closed,
    Column(ColumnContent),
}

impl RightDock {
    fn panel(&self) -> Option<&PanelSize> {
        match self {
            Self::Closed => None,
            Self::Column(content) => content.panel(),
        }
    }

    fn panel_mut(&mut self) -> Option<&mut PanelSize> {
        match self {
            Self::Closed => None,
            Self::Column(content) => content.panel_mut(),
        }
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

    fn open_panel(&mut self) {
        if self.is_panel_open() {
            return;
        }
        let panel = PanelSize::Beside;
        *self = Self::Column(if self.is_terminal_open() {
            ColumnContent::Both(panel)
        } else {
            ColumnContent::Panel(panel)
        });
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
            *panel = PanelSize::Beside;
        }
    }

    pub(super) fn toggle_panel_full(&mut self) {
        if let Some(panel) = self.panel_mut() {
            *panel = match *panel {
                PanelSize::Beside => PanelSize::Full,
                PanelSize::Full => PanelSize::Beside,
            };
        }
    }

    pub(super) fn open_terminal(&mut self) {
        *self = Self::Column(match self.panel().copied() {
            Some(panel) => ColumnContent::Both(panel),
            None => ColumnContent::Terminal,
        });
    }

    fn close_terminal(&mut self) {
        *self = match self.panel().copied() {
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

#[derive(Default)]
pub(super) enum Following {
    #[default]
    Waiting,
    File(Document),
    Plan,
}

pub(super) struct PaneState {
    pub(super) folder: PathBuf,
    pub(super) file_links: LinksByFolder,
    pub(super) dock: RightDock,
    pub(super) panel: SidePanel,
    pub(super) launching: Launching,
    strip_scroll: ScrollHandle,
    pub(super) files: HashMap<SharedString, Document>,
    pub(super) following: Following,
    pub(super) git: Entity<GitTab>,
    pub(super) terminal: Entity<TerminalPanel>,
    pub(super) terminal_height: f32,
    pub(super) column_width: f32,
    pub(super) sidebar_width: f32,
    chat_widths: (f32, f32),
    pub(super) covered_right: f32,
    drag: DragState,
    pub(super) open_folder_in: Entity<OpenIn>,
    pub(super) branch_pull: Entity<BranchPull>,
    pub(super) search: Entity<ProjectSearch>,
    pub(super) plan_scroll: ScrollHandle,
    follow_scroll: ScrollHandle,
    pub(super) side_box: SideBox,
    pub(super) steering: Steering,
    pub(super) helper_scroll: [Glide; 2],
    pub(super) card_over_chat: CardOverChat,
    card_motion: Presence,
    column_motion: Presence,
    last_column: ColumnContent,
    pub(super) layout: PaneLayout,
    git_edition: usize,
}

impl PaneState {
    fn beside_chat(&self) -> f32 {
        if self.covered_right > self.layout.right_inset {
            0.
        } else {
            self.covered_right
        }
    }

    pub(super) fn chat_insets(&self) -> (f32, f32) {
        let PaneLayout {
            left_inset,
            right_inset,
            ..
        } = self.layout;
        (left_inset, right_inset - self.beside_chat())
    }

    fn file_mut(&mut self, tab: &PanelTab) -> Option<&mut FileView> {
        match (tab, &mut self.following) {
            (PanelTab::File { path, .. }, _) => Some(&mut self.files.get_mut(path)?.view),
            (PanelTab::Follow, Following::File(doc)) => Some(&mut doc.view),
            _ => None,
        }
    }

    pub(super) fn discard_closed_files(&mut self) {
        self.files.retain(|path, _| {
            self.panel
                .tabs()
                .any(|tab| matches!(tab, PanelTab::File { path: shown, .. } if shown == path))
        });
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
                TerminalEvent::Refolded => cx.notify(),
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
            launching: Launching::new(cx),
            strip_scroll: ScrollHandle::new(),
            files: HashMap::new(),
            following: Following::Waiting,
            git,
            terminal,
            terminal_height: saved.layout.terminal_height,
            column_width: saved.layout.column_width,
            sidebar_width: within_limits(saved.layout.sidebar_width),
            chat_widths: (0., 0.),
            covered_right: 0.,
            drag: DragState::Idle,
            open_folder_in: cx.new(|_| OpenIn::at_folder(project.to_path_buf())),
            branch_pull,
            search,
            plan_scroll: ScrollHandle::new(),
            follow_scroll: ScrollHandle::new(),
            side_box: SideBox::default(),
            steering: Steering::default(),
            helper_scroll: [Glide::new(), Glide::new()],
            card_over_chat: CardOverChat::default(),
            card_motion: Presence::new(true),
            column_motion: Presence::new(false),
            last_column: ColumnContent::Panel(PanelSize::Beside),
            layout: PaneLayout::default(),
            git_edition: 0,
        }
    }
}

impl Shell {
    pub(super) fn open_link(&mut self, link: FileLink, cx: &mut Context<Self>) {
        self.open_at(link, None, FileKeep::Preview, cx);
    }

    pub(super) fn open_file(&mut self, path: SharedString, cx: &mut Context<Self>) {
        self.open_link(FileLink { path, lines: None }, cx);
    }

    pub(super) fn open_snippet(&mut self, link: FileLink, snippet: &str, cx: &mut Context<Self>) {
        self.open_at(link, Some(snippet), FileKeep::Preview, cx);
    }

    fn open_at(
        &mut self,
        link: FileLink,
        snippet: Option<&str>,
        kept: FileKeep,
        cx: &mut Context<Self>,
    ) {
        let path = link.path.clone();
        if snippet.is_some() || link.lines.is_some() || !self.panes.files.contains_key(&path) {
            let doc = Document::open(link, snippet, &self.panes.folder, &self.code_style, cx);
            self.panes.files.insert(path.clone(), doc);
        }
        self.tree.reveal(&path);
        self.show_tab(PanelTab::File { path, kept });
        self.panes.discard_closed_files();
        cx.notify();
    }

    fn file_actions(tab: &PanelTab, cx: &Context<Self>) -> files_tab::Actions {
        let pick = tab.clone();
        let attach = tab.clone();
        files_tab::Actions {
            open: Self::callback2(cx, |shell, link, kept, _, cx| {
                shell.open_at(link, None, kept, cx)
            }),
            folder: Self::callback(cx, |shell, path: SharedString, _, cx| {
                shell.tree.toggle(&path);
                cx.notify();
            }),
            pick: Self::callback2(cx, move |shell, line, extend, _, cx| {
                if let Some(file) = shell.panes.file_mut(&pick) {
                    file.pick(line, extend);
                }
                cx.notify();
            }),
            choose_folder: Self::action(cx, |shell, _, cx| shell.choose_folder(cx)),
            add_to_chat: Self::action(cx, move |shell, window, cx| {
                if let Some(lines) = shell
                    .panes
                    .file_mut(&attach)
                    .and_then(FileView::take_picked)
                {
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

    pub(super) fn keep_panel_tabs(&mut self) {
        let plan = self.current().and_then(|thread| thread.plan()).is_some();
        let side_chat = self.current().is_some();
        let helpers = self.has_helpers();
        self.panes.panel.keep_available(plan, side_chat, helpers);
        let parents = [self.current(), self.side_chat()].map(|chat| chat.map(|thread| thread.id));
        let threads = &self.threads;
        self.panes.panel.retain(|tab| match tab {
            PanelTab::Helper(id) => parents
                .iter()
                .flatten()
                .filter_map(|chat| threads.get(*chat))
                .any(|thread| thread.helpers.get(id).is_some()),
            PanelTab::Follow => side_chat,
            _ => true,
        });
        let panel = &mut self.panes.panel;
        if self.panes.dock.is_panel_open() && panel.current().is_none() && panel.shows_its_tabs() {
            panel.launcher = Launcher::Open;
        }
    }

    pub(super) fn toggle_panel(&mut self) {
        if self.panes.dock.is_panel_open() {
            self.shut_panel();
        } else {
            self.panes.dock.open_panel();
            if self.panes.panel.slots.is_empty() {
                self.panes.panel.launcher = Launcher::Open;
            }
        }
    }

    pub(super) fn show_tab(&mut self, tab: PanelTab) {
        self.panes.panel.open(tab);
        self.panes.dock.open_panel();
    }

    pub(super) fn close_panel_tab(
        &mut self,
        tab: &PanelTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let closed = self.panes.panel.close(tab);
        match tab {
            PanelTab::File { path, .. } => {
                self.panes.files.remove(path);
            }
            PanelTab::Follow => self.panes.following = Following::Waiting,
            _ => {}
        }
        if closed == CloseOutcome::ClosedLast {
            self.shut_panel();
            self.focus_typing(window, cx);
        }
    }

    pub(super) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes.dock.is_terminal_open() {
            self.hide_terminal(window, cx);
        } else {
            if self.panes.panel.slots.is_empty() {
                self.shut_panel();
            }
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
        let max_width = f32::from(panel.width) - MIN_CONTENT_WIDTH - PANE_GAP;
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
                let max_height = f32::from(panel.height) - 160.;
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

    fn file_view(
        &self,
        tab: &PanelTab,
        document: Option<&Document>,
        width: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let git = self.panes.git.read(cx);
        let reader_only =
            document.is_some() && (tab == &PanelTab::Follow || self.panes.panel.is_split());
        let contents = files_tab::Contents {
            document,
            rows: if reader_only {
                Vec::new()
            } else {
                self.tree.rows()
            },
            change_to: &|path| git.counts_of(path),
            search: self.panes.search.read(cx),
            width,
            room_below: self.room_for_reply(),
        };
        let actions = Self::file_actions(tab, cx);
        if reader_only {
            files_tab::reader(&contents, &self.code_style, &actions).into_any_element()
        } else {
            files_tab::files_tab(&contents, &self.code_style, &actions).into_any_element()
        }
    }

    fn panel_view(
        &self,
        (index, tab): (usize, &PanelTab),
        width: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        match tab {
            PanelTab::Plan => self.plan_view(&self.panes.plan_scroll, cx),
            PanelTab::SideChat => self.side_chat_view(window, cx),
            PanelTab::Helpers | PanelTab::Helper(_) => self.helpers_view(index, tab, window, cx),
            PanelTab::Changes => Some(self.panes.git.clone().into_any_element()),
            PanelTab::Files => Some(self.file_view(tab, None, width, cx)),
            PanelTab::File { path, .. } => {
                Some(self.file_view(tab, self.panes.files.get(path), width, cx))
            }
            PanelTab::Follow => self.follow_view(width, cx),
        }
        .unwrap_or_else(|| div().into_any_element())
    }

    fn follow_view(&self, width: f32, cx: &Context<Self>) -> Option<AnyElement> {
        match &self.panes.following {
            Following::File(doc) => Some(self.file_view(&PanelTab::Follow, Some(doc), width, cx)),
            Following::Plan => self.plan_view(&self.panes.follow_scroll, cx),
            Following::Waiting => Some(
                div()
                    .p(px(16.))
                    .child("Waiting for the agent to edit a file or finish a plan.")
                    .into_any_element(),
            ),
        }
    }

    fn side_panel(
        &self,
        width: f32,
        content: &ColumnContent,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let panel = &self.panes.panel;
        let actions = side_panel::Actions {
            act: Self::callback(cx, Self::panel_act),
            toggle_full: Self::action(cx, |shell, window, cx| {
                shell.panes.dock.toggle_panel_full();
                shell.take_back_lost_focus(window, cx);
            }),
        };
        let edits = self.edits(cx);
        let strip = Strip {
            panel,
            look: &|tab| self.look_of(tab, edits),
            size: content.panel().copied().unwrap_or(PanelSize::Beside),
            width,
            scroll: &self.panes.strip_scroll,
        };
        let has_tabs = !panel.slots.is_empty();
        div()
            .debug_selector(|| "side-panel".to_owned())
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .when(has_tabs, |frame| frame.child(strip.render(&actions)))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .children(self.tabs_on_show(&actions, width, window, cx))
                    .children(self.launcher_on_top(&actions, window, cx))
                    .children(self.floating_reply(window, cx)),
            )
            .child(self.helper_bar.clone())
    }

    pub(super) fn reply_floats(&self) -> bool {
        let panel = &self.panes.panel;
        let holds_a_chat = panel
            .current()
            .is_some_and(|slot| slot.tabs().any(PanelTab::is_a_chat));
        self.panes.dock.is_full_panel()
            && self.current().is_some()
            && panel.shows_its_tabs()
            && !holds_a_chat
    }

    pub(super) fn room_for_reply(&self) -> f32 {
        if self.reply_floats() {
            ROOM_FOR_PILL
        } else {
            0.
        }
    }

    fn floating_reply(&self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        let chat = self.current().filter(|_| self.reply_floats())?;
        let prompt = self
            .request_at_composer(chat.id, window, cx)
            .map_or(PromptSlot::Empty, PromptSlot::Request);
        let controls = self.composer_controls(window, cx);
        Some(
            div()
                .absolute()
                .bottom(px(PILL_ABOVE_EDGE))
                .left_0()
                .w_full()
                .px(px(PILL_ABOVE_EDGE))
                .flex()
                .justify_center()
                .child(floating_reply(&self.reply, controls, prompt)),
        )
    }

    fn tabs_on_show(
        &self,
        actions: &side_panel::Actions,
        width: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let panel = &self.panes.panel;
        let slot = panel.current()?;
        if !panel.shows_its_tabs() && slot.tabs().any(PanelTab::is_a_chat) {
            return None;
        }
        let width = if panel.is_split() { width / 2. } else { width };
        let right = match slot.second() {
            Some(tab) => Some(self.panel_view((1, tab), width, window, cx)),
            None if panel.launcher == Launcher::Half => Some(self.launcher(actions, window, cx)),
            None => None,
        };
        let left = self.panel_view((0, slot.first()), width, window, cx);
        Some(side_panel::body(left, right))
    }

    fn launcher_on_top(
        &self,
        actions: &side_panel::Actions,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let panel = &self.panes.panel;
        if panel.shows_its_tabs() {
            return None;
        }
        let focus = self.panes.launching.focus();
        let content = match self.search_contents(cx) {
            Some(found) if panel.launcher == Launcher::Search => {
                launcher::search(&found, focus, actions).into_any_element()
            }
            _ => self.launcher(actions, window, cx),
        };
        Some(if panel.slots.is_empty() {
            content
        } else {
            launcher::sheet(content).into_any_element()
        })
    }

    fn launcher(
        &self,
        actions: &side_panel::Actions,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let contents = self.launcher_contents(window, cx);
        launcher::launcher(&contents, self.panes.launching.focus(), actions).into_any_element()
    }

    fn terminal(&self, content: &ColumnContent, cx: &Context<Self>) -> Div {
        let is_folded = content.panel().is_some() && self.panes.terminal.read(cx).is_folded();
        let height = if is_folded {
            terminal_panel::FOLDED
        } else {
            self.panes.terminal_height
        };
        let terminal = div().debug_selector(|| "terminal".to_owned());
        let grid = lift_view(&self.panes.terminal);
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
            .when(!is_folded, |terminal| {
                terminal.child(
                    div()
                        .absolute()
                        .top(px(-RESIZE_HANDLE_WIDTH / 2.))
                        .left_0()
                        .w_full()
                        .child(edge),
                )
            })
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
        let round = px(PANE_RADIUS);
        let left = if shows.is_full_panel() { round } else { px(0.) };
        let corners = Corners {
            top_left: left,
            bottom_left: left,
            top_right: round,
            bottom_right: round,
        };
        let frame = div()
            .size_full()
            .flex()
            .flex_col()
            .rounded_r(round)
            .when(shows.is_full_panel(), |frame| frame.rounded_l(round))
            .bg(theme::pane(self.backdrop.behind_panel()))
            .overflow_hidden()
            .when(shows.panel().is_some(), |frame| {
                frame.child(self.side_panel(*width, shows, window, cx))
            })
            .when(shows.has_terminal(), |frame| {
                frame.child(self.terminal(shows, cx))
            });
        frost::pane_glass(corners, frame).into_any_element()
    }

    fn right_column(&self, regions: &Regions, window: &Window, cx: &Context<Self>) -> Div {
        let Column {
            width,
            progress,
            covers,
            ..
        } = &self.panes.layout.column;
        let covers_chat = *covers == Coverage::Covered;
        let offset = SLIDE * (1. - progress);
        let column = regions
            .of(Region::Column)
            .draw(Motion::at(*progress), window);
        div()
            .occlude()
            .absolute()
            .top_0()
            .bottom_0()
            .right(px(-offset))
            .map(|place| {
                if covers_chat {
                    place.left(px(offset))
                } else {
                    place.w(px(*width))
                }
            })
            .opacity(*progress)
            .flex()
            .when(!covers_chat, |place| place.child(seam()))
            .child(div().flex_1().min_w_0().h_full().child(column))
            .child(
                div()
                    .id("column-edge")
                    .debug_selector(|| "column-edge".to_owned())
                    .group("column-edge")
                    .occlude()
                    .absolute()
                    .top_0()
                    .left(px(-RESIZE_HANDLE_WIDTH / 2.))
                    .w(px(RESIZE_HANDLE_WIDTH))
                    .h_full()
                    .flex()
                    .justify_center()
                    .cursor_col_resize()
                    .on_mouse_down(MouseButton::Left, Self::grab_seam(*width, cx))
                    .child(
                        div()
                            .w(px(2.))
                            .h_full()
                            .group_hover("column-edge", |line| line.bg(theme::ink(0.16))),
                    ),
            )
    }

    fn grab_seam(
        width: f32,
        cx: &Context<Self>,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |shell, event: &MouseDownEvent, _, cx| {
            if event.click_count == 2 {
                shell.panes.column_width = side_panel::WIDTH;
                shell.schedule_save(cx);
                cx.notify();
            } else {
                shell
                    .panes
                    .grab(ResizeTarget::ColumnWidth, width, event.position);
            }
            cx.stop_propagation();
        })
    }

    fn narrowest_column(&self, content: &ColumnContent) -> f32 {
        if content.panel().is_some() && self.panes.panel.is_split() {
            side_panel::NARROWEST_WITH_TWO_VIEWS
        } else {
            side_panel::NARROWEST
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
        let Some(thread) = self.card_thread() else {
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
        self.width_of(column, panel_width) >= panel_width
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
        let insets_before = self.panes.chat_insets();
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
        let changes_width = if self.panes.panel.is_split() {
            width / 2.
        } else {
            width
        };
        let room_below = self.room_for_reply();
        self.panes
            .git
            .update(cx, |git, cx| git.fit(changes_width, room_below, cx));
        let covers = Coverage::of(width, panel_width);
        let breathing = match covers {
            Coverage::InView => PANE_GAP,
            Coverage::Covered => 0.,
        };
        let covered_right = (width + breathing) * progress;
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
                covers,
            },
            card_shown,
            left_inset,
            right_inset,
            coverage: Coverage::of(covered_right, panel_width),
            chat_motion: Motion::AtRest,
        };
        if self.panes.chat_insets() != insets_before {
            self.panes.layout.chat_motion = Motion::Moving;
        }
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
        let (left, right) = match self.place() {
            Place::Thread(_) => (0., self.panes.beside_chat()),
            Place::Home | Place::Settings | Place::PullRequests | Place::PullRequest(_) => {
                (layout.left_inset, layout.right_inset)
            }
        };
        let is_column_there = self.panes.column_motion.is_visible() || layout.column.progress > 0.;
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
                    .pl(px(left))
                    .pr(px(right))
                    .when(coverage == Coverage::Covered, |chat| chat.invisible())
                    .child(self.screen_or_chat(regions, (entering, coverage), window)),
            )
            .when(!is_over_chat && layout.card_shown > 0., |panel| {
                panel.child(card(layout.card_shown))
            })
            .when(is_column_there, |panel| {
                panel.child(self.right_column(regions, window, cx))
            })
            .when(is_over_chat, |panel| panel.child(card(1.)))
    }
}

struct Column {
    shows: ColumnContent,
    width: f32,
    progress: f32,
    covers: Coverage,
}

impl Default for Column {
    fn default() -> Self {
        Self {
            shows: ColumnContent::Terminal,
            width: 0.,
            progress: 0.,
            covers: Coverage::InView,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Coverage {
    #[default]
    InView,
    Covered,
}

impl Coverage {
    fn of(covered: f32, panel_width: f32) -> Self {
        if covered >= panel_width {
            Self::Covered
        } else {
            Self::InView
        }
    }
}

fn seam() -> Div {
    div()
        .debug_selector(|| "panel-seam".to_owned())
        .w(px(1.))
        .h_full()
        .flex_none()
        .bg(theme::divider())
}

#[derive(Default)]
pub(super) struct PaneLayout {
    column: Column,
    card_shown: f32,
    left_inset: f32,
    right_inset: f32,
    coverage: Coverage,
    pub(super) chat_motion: Motion,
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
    let beside_width = preferred.min(panel_width - MIN_CONTENT_WIDTH - PANE_GAP);
    if full_width || beside_width < min_width {
        panel_width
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
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    use super::*;
    use crate::shell::{
        keeping_focus::tests::assert_keyboard_works,
        long_thread::{open_threads, settle},
        own_helpers::click,
    };
    use crate::side_panel::TabSlot;

    #[gpui::test]
    fn empty_panel_launches_and_closing_the_last_tab_restores_typing(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        shell.update(cx, |shell, cx| {
            shell.toggle_panel();
            cx.notify();
        });
        settle(cx);
        assert!(cx.debug_bounds("launcher").is_some());
        assert!(cx.debug_bounds("panel-files").is_none());
        assert!(cx.debug_bounds("panel-strip").is_none());
        assert!(cx.debug_bounds("open-panel-changes").is_none());
        click("open-panel-files", cx);
        click("resize-panel", cx);
        click("close-panel-files", cx);
        shell.read_with(cx, |shell, _| {
            assert!(!shell.panes.dock.is_panel_open());
            assert!(shell.panes.panel.slots.is_empty());
        });
        assert_keyboard_works(&shell, "closing the last panel tab", cx);
    }

    #[gpui::test]
    fn the_right_column_sits_flush_behind_one_thin_line(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        shell.update(cx, |shell, cx| {
            shell.show_tab(PanelTab::Files);
            cx.notify();
        });
        settle(cx);
        let part = |name: &'static str, cx: &mut VisualTestContext| {
            cx.debug_bounds(name).unwrap_or_else(|| panic!("{name}"))
        };
        assert!(cx.debug_bounds("close-panel").is_none());
        let (panel, seam) = (part("side-panel", cx), part("panel-seam", cx));
        let inside = px(FRAME_MARGIN + 1.);
        let window = cx.update(|window, _| window.viewport_size());
        assert_eq!(panel.right(), window.width - inside, "no gap on the right");
        assert_eq!(panel.bottom(), window.height - inside, "or below");
        assert_eq!(panel.top(), px(title_bar::HEIGHT + 1.), "or above");
        assert_eq!(seam.size.width, px(1.));
        assert_eq!(seam.right(), panel.left(), "the line touches the panel");
        assert_eq!(seam.size.height, panel.size.height);
        let edge = part("column-edge", cx);
        assert!(edge.left() < seam.left() && edge.right() > seam.right());
        click("resize-panel", cx);
        assert!(
            cx.debug_bounds("panel-seam").is_none(),
            "full needs no line"
        );
    }

    #[gpui::test]
    fn a_full_panel_keeps_your_reply_at_hand(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        cx.simulate_resize(gpui::size(px(1400.), px(900.)));
        shell.update_in(cx, |shell, window, cx| {
            shell.show_tab(PanelTab::Changes);
            shell.focus_typing(window, cx);
            cx.notify();
        });
        settle(cx);
        assert!(cx.debug_bounds("reply-box").is_some());
        assert!(cx.debug_bounds("reply-pill").is_none(), "the chat is there");

        click("resize-panel", cx);
        let pill = cx.debug_bounds("reply-pill").expect("the pill");
        let panel = cx.debug_bounds("side-panel").expect("the panel");
        assert!(cx.debug_bounds("reply-box").is_none(), "one box, not two");
        assert!((pill.center().x - panel.center().x).abs() < px(1.));
        assert!(pill.bottom() < panel.bottom() && pill.top() > panel.center().y);
        assert!(pill.size.width <= px(480.));

        cx.simulate_input("narrower please");
        settle(cx);
        click("send", cx);
        let words = |shell: &Shell| {
            let chat = shell.current().expect("the chat");
            chat.entries.iter().rev().find_map(|entry| match entry {
                crate::threads::Entry::You { text, .. } => Some(text.to_string()),
                _ => None,
            })
        };
        shell.read_with(cx, |shell, _| {
            assert_eq!(words(shell).as_deref(), Some("narrower please"));
            assert!(shell.panes.dock.is_full_panel(), "you stay in the diff");
        });
        assert_keyboard_works(&shell, "sending from the pill", cx);

        click("resize-panel", cx);
        assert!(cx.debug_bounds("reply-pill").is_none());
        assert!(cx.debug_bounds("reply-box").is_some());
        assert_keyboard_works(&shell, "leaving the full panel", cx);
    }

    #[gpui::test]
    fn the_pill_covers_no_button_and_leaves_chats_to_their_own_box(cx: &mut TestAppContext) {
        let folder = crate::shell::session_card::tests::repo_on("side-work");
        std::fs::write(folder.path().join("mine.txt"), "one\n").expect("a new file");
        let (shell, cx) = open_threads(cx, [2]);
        cx.executor().allow_parking();
        cx.simulate_resize(gpui::size(px(1400.), px(900.)));
        shell.update(cx, |shell, cx| {
            shell.thread_mut(0).expect("the chat").workspace =
                crate::threads::WorkspaceTarget::Project {
                    name: "Kratos".into(),
                    folder: folder.path().to_path_buf(),
                    place: crate::threads::ProjectPlace::LocalCheckout,
                };
            cx.notify();
        });
        settle(cx);
        shell.update(cx, |shell, cx| {
            shell.show_changes(cx);
            cx.notify();
        });
        settle(cx);
        settle(cx);
        click("resize-panel", cx);
        let pill = cx.debug_bounds("reply-pill").expect("the pill");
        let commit = cx.debug_bounds("commit").expect("the commit button");
        assert!(commit.bottom() <= pill.top());

        shell.update(cx, |shell, cx| {
            shell.show_tab(PanelTab::SideChat);
            cx.notify();
        });
        settle(cx);
        assert!(cx.debug_bounds("reply-pill").is_none());
    }

    #[gpui::test]
    fn kept_and_preview_files_have_independent_views_even_when_paired(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        shell.update(cx, |shell, cx| {
            shell.open_link(
                FileLink {
                    path: "a.rs".into(),
                    lines: Some(20.into()),
                },
                cx,
            )
        });
        settle(cx);
        let position = cx
            .debug_bounds("panel-file-a.rs")
            .expect("preview")
            .center();
        cx.simulate_event(MouseDownEvent {
            position,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
        settle(cx);
        shell.update(cx, |shell, cx| {
            shell.open_file("temporary.rs".into(), cx);
            shell.open_link(
                FileLink {
                    path: "b.rs".into(),
                    lines: Some(4.into()),
                },
                cx,
            );
            assert_eq!(shell.panes.files.len(), 2);
            assert!(!shell.panes.files.contains_key("temporary.rs"));
        });
        settle(cx);
        click("panel-launcher", cx);
        click("beside-panel-file-a.rs", cx);
        shell.read_with(cx, |shell, _| {
            assert!(matches!(
                shell.panes.panel.current(),
                Some(TabSlot::Pair(
                    PanelTab::File {
                        kept: FileKeep::Preview,
                        ..
                    },
                    PanelTab::File {
                        kept: FileKeep::Kept,
                        ..
                    }
                ))
            ));
            assert_eq!(shell.panes.files["a.rs"].view.line(), 20);
            assert_eq!(shell.panes.files["b.rs"].view.line(), 4);
        });
        click("close-panel-file-b.rs", cx);
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.panes.files.len(), 1);
            assert_eq!(shell.panes.files["a.rs"].view.line(), 20);
        });
    }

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
        assert_eq!(column_width(panel_width, preferred, true), panel_width);
        let narrow = MIN_CONTENT_WIDTH + PANE_GAP + side_panel::NARROWEST - 1.;
        assert_eq!(column_width(narrow, preferred, false), narrow);
    }
}
