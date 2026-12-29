use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

use alacritty_terminal::{
    event::{Event, EventListener},
    grid::{Dimensions as _, Indexed, Scroll},
    index::{Column, Line, Point as GridPoint, Side},
    selection::SelectionRange,
    selection::{Selection, SelectionType},
    term::{self, Term, TermMode, cell::Flags, color::Colors, search::Match},
    vte::ansi::{Color, CursorShape, NamedColor},
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, App, BorderStyle, Bounds, ClipboardItem, Context, ElementInputHandler, EventEmitter,
    FocusHandle, Focusable, Font, FontStyle, FontWeight, Hsla, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Point,
    Render, ScrollWheelEvent, SharedString, StatefulInteractiveElement, StrikethroughStyle, Styled,
    Task, TextAlign, TextRun, UnderlineStyle, Window, canvas, div, fill, font, outline, point, px,
    size,
};

mod find;
mod folded;
mod ime;
mod set_up;
#[cfg(test)]
mod tests;

use crate::{
    assets::Icon,
    code::{CodePalette, CodeStyle},
    connect::SetUp,
    file_link::{FileLink, LinksByFolder},
    menu,
    terminal::{self, GridSize, Press, Session, ShellKind},
    terminal_panel::{find::Search, set_up::Work},
    theme,
    ui::{self, Fold},
};

const HEADER: f32 = 36.;
const INSET: f32 = 12.;
pub(crate) const HEIGHT: f32 = 240.;
pub(crate) use folded::FOLDED;

pub(crate) const LOWEST: f32 = 120.;
const LINES_TO_SEND: usize = 60;
const NARROWEST_TAB: f32 = 90.;

pub(crate) enum TerminalEvent {
    Empty,
    Open(FileLink),
    SendToChat(String),
    SetUpEnded(SetUp),
    Refolded,
    Close,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Dock {
    #[default]
    Filling,
    BelowTabs(Fold),
}

struct Tab {
    id: u32,
    shell: &'static str,
    folder: PathBuf,
    session: Rc<RefCell<Session>>,
    work: Work,
    _events: Task<()>,
}

#[derive(Clone)]
struct TerminalStyle {
    font: Font,
    size: f32,
    line_height: f32,
    palette: CodePalette,
}

impl From<&CodeStyle> for TerminalStyle {
    fn from(style: &CodeStyle) -> Self {
        Self {
            font: font(style.terminal_font.clone()),
            size: style.terminal_size,
            line_height: (style.terminal_size * 1.3).round().max(1.),
            palette: style.palette,
        }
    }
}

pub(crate) struct TerminalPanel {
    shells: Vec<ShellKind>,
    default: usize,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u32,
    folder: PathBuf,
    style: TerminalStyle,
    focus: FocusHandle,
    menu: bool,
    failed: Option<SharedString>,
    grid: Rc<Cell<Bounds<Pixels>>>,
    cell: Rc<Cell<f32>>,
    scrolled: f32,
    composing: Option<SharedString>,
    link: Option<Match>,
    pointed: Option<Point<Pixels>>,
    files: LinksByFolder,
    search: Option<Search>,
    dock: Dock,
}

impl EventEmitter<TerminalEvent> for TerminalPanel {}

impl Focusable for TerminalPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TerminalPanel {
    pub(crate) fn new(folder: PathBuf, style: &CodeStyle, cx: &mut Context<Self>) -> Self {
        Self {
            shells: terminal::shells(),
            default: 0,
            tabs: Vec::new(),
            active: 0,
            next_id: 0,
            files: LinksByFolder::at(folder.clone()),
            folder,
            style: style.into(),
            focus: cx.focus_handle(),
            menu: false,
            failed: None,
            grid: Rc::new(Cell::new(Bounds::default())),
            cell: Rc::new(Cell::new(8.)),
            scrolled: 0.,
            composing: None,
            link: None,
            pointed: None,
            search: None,
            dock: Dock::Filling,
        }
    }

    pub(crate) fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session().is_none()
            && let Some(shell) = self.shells.get(self.default).cloned()
        {
            self.start(&shell, cx);
        }
        self.focus.focus(window, cx);
    }

    pub(crate) fn shell_names(&self) -> Vec<&'static str> {
        self.shells.iter().map(|shell| shell.name).collect()
    }

    pub(crate) fn default_shell(&self) -> usize {
        self.default
    }

    pub(crate) fn set_style(&mut self, style: &CodeStyle) {
        self.style = style.into();
    }

    pub(crate) fn set_default(&mut self, index: usize) {
        if index < self.shells.len() {
            self.default = index;
        }
    }

    pub(crate) fn set_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.files.go_to(folder.clone());
        self.folder = folder;
        self.failed = None;
        self.pointed = None;
        self.search = None;
        self.link = None;
        if let Some(index) = self.nearest_tab(0) {
            self.active = index;
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn stop_listening(&mut self) {
        for tab in &mut self.tabs {
            tab._events = Task::ready(());
        }
    }

    fn nearest_tab(&self, index: usize) -> Option<usize> {
        let index = index.min(self.tabs.len());
        (index..self.tabs.len())
            .chain((0..index).rev())
            .find(|&index| self.tabs[index].folder == self.folder)
    }

    fn start(&mut self, shell: &ShellKind, cx: &mut Context<Self>) {
        let size = GridSize {
            columns: 80,
            lines: 24,
            cell_width: 8,
            cell_height: self.style.line_height as u16,
        };
        let (session, events) = match Session::start(shell, &self.folder, size) {
            Ok(started) => started,
            Err(error) => {
                self.failed = Some(format!("{} didn't start: {error}", shell.name).into());
                cx.notify();
                return;
            }
        };
        let id = self.next_id;
        self.next_id += 1;
        let listen = cx.spawn(async move |panel, cx| {
            while let Ok(first) = events.recv().await {
                let mut burst = vec![first];
                while let Ok(more) = events.try_recv() {
                    burst.push(more);
                }
                let heard = panel.update(cx, |panel, cx| panel.hear(id, burst, cx));
                if heard.is_err() {
                    break;
                }
            }
        });
        self.failed = None;
        self.tabs.push(Tab {
            id,
            shell: shell.name,
            folder: self.folder.clone(),
            session: Rc::new(RefCell::new(session)),
            work: Work::Yours,
            _events: listen,
        });
        self.active = self.tabs.len() - 1;
        cx.notify();
    }

    fn hear(&mut self, id: u32, events: Vec<Event>, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        for event in events {
            let session = self.tabs[index].session.clone();
            match event {
                Event::Exit | Event::ChildExit(_) => {
                    self.close(index, cx);
                    return;
                }
                Event::ClipboardStore(_, text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text))
                }
                Event::ClipboardLoad(_, format) => {
                    let text = cx
                        .read_from_clipboard()
                        .and_then(|item| item.text())
                        .unwrap_or_default();
                    session.borrow().write(format(&text).into_bytes());
                }
                other => session.borrow().answer(&other, &self.style.palette),
            }
        }
        self.follow_set_up(index, cx);
        if index == self.active {
            cx.notify();
        }
    }

    fn close(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        let closed = self.tabs.remove(index);
        if let Work::Running { set_up, .. } = closed.work {
            cx.emit(TerminalEvent::SetUpEnded(set_up));
        }
        if self.active > index {
            self.active -= 1;
        }
        if closed.folder == self.folder {
            match self.nearest_tab(self.active) {
                Some(index) => self.active = index,
                None => cx.emit(TerminalEvent::Empty),
            }
        }
        cx.notify();
    }

    fn session(&self) -> Option<Rc<RefCell<Session>>> {
        self.tabs
            .get(self.active)
            .filter(|tab| tab.folder == self.folder)
            .map(|tab| tab.session.clone())
    }

    fn send_to_chat(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session() else {
            return;
        };
        let text = text_to_send(&session.borrow().term.lock());
        if !text.is_empty() {
            cx.emit(TerminalEvent::SendToChat(text));
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.search_key(&event.keystroke, cx) {
            return;
        }
        let Some(session) = self.session() else {
            return;
        };
        if event.keystroke.key == "enter" {
            self.run_set_up();
        }
        if !self.handle_key(&event.keystroke, &session.borrow(), cx) {
            return;
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn handle_key(
        &mut self,
        keystroke: &gpui::Keystroke,
        session: &Session,
        cx: &mut Context<Self>,
    ) -> bool {
        let selected = session
            .term
            .lock()
            .selection_to_string()
            .filter(|text| !text.is_empty());
        match Press::of(keystroke, selected.is_some()) {
            Press::Window | Press::Text => return false,
            Press::Find => self.open_search(cx),
            Press::Copy => {
                if let Some(text) = selected {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                session.term.lock().selection = None;
            }
            Press::Paste => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    session.paste(&text);
                }
            }
            Press::Shell => return Self::send_to_shell(keystroke, session),
        }
        true
    }

    fn send_to_shell(keystroke: &gpui::Keystroke, session: &Session) -> bool {
        let mut term = session.term.lock();
        let Some(bytes) = terminal::encode(keystroke, *term.mode()) else {
            return false;
        };
        term.selection = None;
        term.scroll_display(Scroll::Bottom);
        drop(term);
        session.write(bytes);
        true
    }

    fn cell_at(&self, position: Point<Pixels>, display_offset: usize) -> (GridPoint, Side) {
        let grid = self.grid.get();
        let width = self.cell.get();
        let x = f32::from(position.x - grid.origin.x).max(0.);
        let y = f32::from(position.y - grid.origin.y).max(0.);
        let columns = (f32::from(grid.size.width) / width).floor().max(1.);
        let lines = (f32::from(grid.size.height) / self.style.line_height)
            .floor()
            .max(1.);
        let column = (x / width).floor().min(columns - 1.);
        let line = (y / self.style.line_height).floor().min(lines - 1.);
        let side = if x / width - column < 0.5 {
            Side::Left
        } else {
            Side::Right
        };
        (
            GridPoint::new(
                Line(line as i32 - display_offset as i32),
                Column(column as usize),
            ),
            side,
        )
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.menu = false;
        if event.modifiers.secondary() && self.open_link(event.position, cx) {
            return;
        }
        let Some(session) = self.session() else {
            return;
        };
        let session = session.borrow();
        let mut term = session.term.lock();
        let (cell, side) = self.cell_at(event.position, term.grid().display_offset());
        let kind = match event.click_count {
            2 => SelectionType::Semantic,
            3 => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        term.selection = Some(Selection::new(kind, cell, side));
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match event.pressed_button {
            None => return self.hover(event.position, event.modifiers.secondary(), cx),
            Some(MouseButton::Left) => {}
            Some(_) => return,
        }
        let Some(session) = self.session() else {
            return;
        };
        let session = session.borrow();
        let mut term = session.term.lock();
        let (cell, side) = self.cell_at(event.position, term.grid().display_offset());
        let before = selected(&term);
        if let Some(selection) = term.selection.as_mut() {
            selection.update(cell, side);
        }
        if selected(&term) != before {
            cx.notify();
        }
    }

    fn right_click(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session() else {
            return;
        };
        let session = session.borrow();
        let selected = session.term.lock().selection_to_string();
        match selected.filter(|text| !text.is_empty()) {
            Some(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                session.term.lock().selection = None;
            }
            None => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    session.paste(&text);
                }
            }
        }
        cx.notify();
    }

    fn scroll(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let Some(session) = self.session() else {
            return;
        };
        self.scrolled += f32::from(event.delta.pixel_delta(px(self.style.line_height)).y)
            / self.style.line_height;
        let lines = self.scrolled.trunc() as i32;
        if lines == 0 {
            return;
        }
        self.scrolled -= lines as f32;
        let session = session.borrow();
        let mode = *session.term.lock().mode();
        if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let arrow: &[u8] = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            session.write(arrow.repeat(lines.unsigned_abs() as usize));
        } else {
            session.term.lock().scroll_display(Scroll::Delta(lines));
        }
        cx.notify();
    }
}

impl Render for TerminalPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        crate::perf::count(crate::perf::Counted::TerminalRender);
        if self.is_folded() {
            return self.one_line(cx).into_any_element();
        }
        let focused = self.focus.is_focused(window);
        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(self.header(cx))
            .when_some(self.search.as_ref(), |panel, search| {
                panel.child(self.search_bar(search, cx))
            })
            .child(match self.session() {
                Some(session) => self.grid(session, focused, cx).into_any_element(),
                None => self.empty(cx).into_any_element(),
            })
            .into_any_element()
    }
}

impl TerminalPanel {
    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let here = |(_, tab): &(usize, &Tab)| tab.folder == self.folder;
        let tabs = self
            .tabs
            .iter()
            .enumerate()
            .filter(here)
            .map(|(index, tab)| {
                let active = index == self.active;
                let group: SharedString = format!("terminal-tab-{}", tab.id).into();
                div()
                    .id(("terminal-tab", tab.id as usize))
                    .group(group.clone())
                    .h(px(28.))
                    .pl(px(10.))
                    .pr(px(4.))
                    .min_w(px(NARROWEST_TAB))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .text_color(if active {
                        theme::text()
                    } else {
                        theme::text_muted()
                    })
                    .when(active, |tab| tab.bg(theme::on_glass()))
                    .hover(|style| style.bg(theme::hover()))
                    .on_click(cx.listener(move |panel, _, window, cx| {
                        panel.active = index;
                        panel.focus.focus(window, cx);
                        cx.notify();
                    }))
                    .debug_selector(|| "terminal-tab".to_owned())
                    .tooltip(ui::hint(tab.shell))
                    .child(Icon::TERMINAL.render(13., theme::text_muted()).flex_none())
                    .child(div().min_w_0().truncate().child(tab.shell))
                    .child(
                        div()
                            .id(("close-terminal", tab.id as usize))
                            .size(px(20.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.))
                            .invisible()
                            .when(active, |close| close.visible())
                            .group_hover(group, |style| style.visible())
                            .hover(|style| style.bg(theme::hover()))
                            .on_click(cx.listener(move |panel, _, _, cx| {
                                cx.stop_propagation();
                                panel.close(index, cx);
                            }))
                            .child(Icon::X.render(11., theme::text_muted())),
                    )
            });
        div()
            .h(px(HEADER))
            .flex_none()
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(4.))
            .border_b_1()
            .border_color(theme::ink(0.06))
            .text_size(px(12.5))
            .child(
                div()
                    .id("terminal-tabs")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .overflow_x_scroll()
                    .children(tabs),
            )
            .children(self.set_up_hint().map(|hint| {
                div()
                    .debug_selector(|| "terminal-hint".to_owned())
                    .flex_none()
                    .px(px(6.))
                    .text_color(theme::text_muted())
                    .child(hint)
            }))
            .children(self.session().map(|_| {
                ui::text_button("send-terminal-to-chat", "Send to chat")
                    .debug_selector(|| "send-terminal-to-chat".to_owned())
                    .px(px(8.))
                    .tooltip(ui::hint(
                        "Put the selected text, or the last lines, in your message",
                    ))
                    .on_click(cx.listener(|panel, _, _, cx| panel.send_to_chat(cx)))
            }))
            .child(self.search_button(cx))
            .child(self.new_tab(cx))
            .children(self.fold_button(cx))
            .child(Self::close_button(cx))
    }

    fn new_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let default = self.default;
        let items = self.shells.iter().enumerate().map(|(index, shell)| {
            menu::item(("shell", index))
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.menu = false;
                    if let Some(shell) = panel.shells.get(index).cloned() {
                        panel.start(&shell, cx);
                        panel.focus.focus(window, cx);
                    }
                }))
                .child(Icon::TERMINAL.render(13., theme::text_muted()))
                .child(div().flex_1().min_w_0().truncate().child(shell.name))
                .when(index == default, |item| {
                    item.child(menu::shortcut("Default"))
                })
                .into_any_element()
        });
        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .id("new-terminal")
                    .h(px(28.))
                    .px(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .rounded(px(7.))
                    .when(self.menu, |button| button.bg(theme::hover()))
                    .hover(|style| style.bg(theme::hover()))
                    .on_click(cx.listener(|panel, _, _, cx| {
                        panel.menu = !panel.menu;
                        cx.notify();
                    }))
                    .child(Icon::PLUS.render(14., theme::text_muted()))
                    .child(Icon::CHEVRON_DOWN.render(11., theme::text_faint())),
            )
            .when(self.menu, |button| {
                button.child(menu::corner_popover(
                    "shell-menu",
                    Anchor::TopRight,
                    point(px(0.), px(32.)),
                    240.,
                    cx.listener(|panel, _, _, cx| {
                        panel.menu = false;
                        cx.notify();
                    }),
                    std::iter::once(menu::heading("New terminal").into_any_element()).chain(items),
                ))
            })
    }

    fn empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .text_size(px(12.5))
            .text_color(theme::text_muted())
            .child(match &self.failed {
                Some(reason) => div().text_color(theme::coral()).child(reason.clone()),
                None if self.shells.is_empty() => div().child("No shell found on this machine"),
                None => div().child("Start a terminal in this project"),
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(6.))
                    .children(self.shells.iter().enumerate().map(|(index, shell)| {
                        div()
                            .id(("start-shell", index))
                            .h(px(28.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .rounded(px(7.))
                            .bg(theme::on_glass())
                            .text_color(theme::text_soft())
                            .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                            .on_click(cx.listener(move |panel, _, window, cx| {
                                if let Some(shell) = panel.shells.get(index).cloned() {
                                    panel.start(&shell, cx);
                                    panel.focus.focus(window, cx);
                                }
                            }))
                            .child(Icon::TERMINAL.render(13., theme::text_muted()))
                            .child(shell.name)
                    })),
            )
    }

    fn grid(
        &self,
        session: Rc<RefCell<Session>>,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let found = self.found(&session);
        let painter = Painter {
            session,
            style: self.style.clone(),
            cursor: if focused {
                CursorPaint::Focused(self.composing.clone())
            } else {
                CursorPaint::Unfocused
            },
            grid: self.grid.clone(),
            cell: self.cell.clone(),
            link: self.link.clone(),
            found,
        };
        let panel = cx.entity();
        let keys = self.focus.clone();
        div()
            .id("terminal-grid")
            .bg(self.style.palette.surface)
            .track_focus(&self.focus)
            .key_context("Terminal")
            .flex_1()
            .min_h_0()
            .p(px(INSET))
            .pr(px(INSET - 4.))
            .map(|grid| match self.link {
                Some(_) => grid.cursor_pointer(),
                None => grid.cursor_text(),
            })
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|panel, _, _, cx| panel.right_click(cx)),
            )
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_scroll_wheel(cx.listener(|panel, event, _, cx| panel.scroll(event, cx)))
            .child(
                canvas(
                    {
                        let painter = painter.clone();
                        move |bounds, window, _| painter.fit(bounds, window)
                    },
                    move |bounds, width, window, cx| {
                        window.handle_input(&keys, ElementInputHandler::new(bounds, panel), cx);
                        painter.paint(bounds, width, window, cx);
                    },
                )
                .size_full(),
            )
    }
}

fn selected<T: EventListener>(term: &Term<T>) -> Option<SelectionRange> {
    term.selection.as_ref()?.to_range(term)
}

fn text_to_send<T: EventListener>(term: &Term<T>) -> String {
    if let Some(selected) = term.selection_to_string()
        && !selected.trim().is_empty()
    {
        return selected.trim_end().to_owned();
    }
    let all = term.bounds_to_string(
        GridPoint::new(term.topmost_line(), Column(0)),
        GridPoint::new(term.bottommost_line(), term.last_column()),
    );
    let lines: Vec<&str> = all.trim_end().lines().map(str::trim_end).collect();
    lines[lines.len().saturating_sub(LINES_TO_SEND)..]
        .join("\n")
        .trim_matches('\n')
        .to_owned()
}

#[derive(Clone)]
enum CursorPaint {
    Unfocused,
    Focused(Option<SharedString>),
}

#[derive(Clone)]
struct Painter {
    session: Rc<RefCell<Session>>,
    style: TerminalStyle,
    cursor: CursorPaint,
    grid: Rc<Cell<Bounds<Pixels>>>,
    cell: Rc<Cell<f32>>,
    link: Option<Match>,
    found: Vec<Match>,
}

struct Stretch {
    column: usize,
    text: String,
    cells: usize,
    look: Look,
}

#[derive(Clone, Copy, PartialEq)]
struct Look {
    fg: Hsla,
    bg: Option<Hsla>,
    flags: Flags,
}

struct CursorCell {
    row: usize,
    column: usize,
    shape: CursorShape,
    under: char,
}

struct Screen {
    rows: Vec<Vec<Stretch>>,
    cursor: Option<CursorCell>,
}

impl Painter {
    fn fit(&self, bounds: Bounds<Pixels>, window: &mut Window) -> Pixels {
        let text = window.text_system();
        let id = text.resolve_font(&self.style.font);
        let width = text
            .advance(id, px(self.style.size), 'm')
            .map(|advance| advance.width)
            .unwrap_or(px(self.style.size * 0.6));
        let columns = (f32::from(bounds.size.width) / f32::from(width)).floor() as u16;
        let lines = (f32::from(bounds.size.height) / self.style.line_height).floor() as u16;
        self.session.borrow_mut().resize(GridSize {
            columns: columns.max(2),
            lines: lines.max(1),
            cell_width: f32::from(width).round() as u16,
            cell_height: self.style.line_height as u16,
        });
        self.grid.set(bounds);
        self.cell.set(f32::from(width));
        width
    }

    fn read(&self) -> Screen {
        #[cfg(test)]
        crate::perf::count(crate::perf::Counted::TerminalRead);
        let session = self.session.borrow();
        let term = session.term.lock();
        let content = term.renderable_content();
        let row_of = |line: Line| usize::try_from(line.0 + content.display_offset as i32).ok();
        let mut rows: Vec<Vec<Stretch>> = (0..term.screen_lines()).map(|_| Vec::new()).collect();
        for Indexed { point, cell } in content.display_iter {
            let row = row_of(point.line).and_then(|row| rows.get_mut(row));
            let Some(row) = row.filter(|_| !cell.flags.contains(Flags::WIDE_CHAR_SPACER)) else {
                continue;
            };
            let look = self.look(point, cell, content.colors, content.selection);
            let is_wide = cell.flags.contains(Flags::WIDE_CHAR);
            let is_hidden = cell.flags.contains(Flags::HIDDEN);
            let shown = if is_hidden { ' ' } else { cell.c };
            let column = point.column.0;
            let goes_on = |last: &&mut Stretch| {
                !is_wide && last.cells == 1 && last.column + 1 == column && last.look == look
            };
            match row.last_mut().filter(goes_on) {
                Some(last) => {
                    last.text.push(shown);
                    last.cells += 1;
                }
                None => row.push(Stretch {
                    column,
                    text: shown.to_string(),
                    cells: if is_wide { 2 } else { 1 },
                    look,
                }),
            }
        }
        let cursor = content.cursor;
        let cursor = row_of(cursor.point.line)
            .filter(|row| *row < rows.len() && cursor.shape != CursorShape::Hidden)
            .map(|row| CursorCell {
                row,
                column: cursor.point.column.0,
                shape: cursor.shape,
                under: term.grid()[cursor.point].c,
            });
        Screen { rows, cursor }
    }

    fn look(
        &self,
        point: GridPoint,
        cell: &term::cell::Cell,
        colors: &Colors,
        selection: Option<SelectionRange>,
    ) -> Look {
        let mut fg = terminal::color(cell.fg, colors, &self.style.palette);
        let mut bg = (cell.bg != Color::Named(NamedColor::Background))
            .then(|| terminal::color(cell.bg, colors, &self.style.palette));
        if cell.flags.contains(Flags::INVERSE) {
            let back = bg.unwrap_or(self.style.palette.surface);
            bg = Some(fg);
            fg = back;
        }
        if cell.flags.contains(Flags::DIM) {
            fg = fg.opacity(0.7);
        }
        let mut flags =
            cell.flags & (Flags::BOLD_ITALIC | Flags::ALL_UNDERLINES | Flags::STRIKEOUT);
        if self.link.as_ref().is_some_and(|link| link.contains(&point)) {
            flags |= Flags::UNDERLINE;
        }
        Look {
            fg,
            bg: self.lit(point, selection).or(bg),
            flags,
        }
    }

    fn paint(&self, bounds: Bounds<Pixels>, width: Pixels, window: &mut Window, cx: &mut App) {
        let screen = self.read();
        for (index, row) in screen.rows.iter().enumerate() {
            let left = point(
                bounds.origin.x,
                bounds.origin.y + px(self.style.line_height) * index as f32,
            );
            for stretch in row {
                self.paint_stretch(stretch, left, width, window, cx);
            }
        }
        if let Some(cursor) = screen.cursor {
            self.paint_cursor(&cursor, bounds.origin, width, window, cx);
        }
    }

    fn paint_stretch(
        &self,
        stretch: &Stretch,
        left: Point<Pixels>,
        width: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        let at = point(left.x + width * stretch.column as f32, left.y);
        if let Some(bg) = stretch.look.bg {
            let room = size(width * stretch.cells as f32, px(self.style.line_height));
            window.paint_quad(fill(Bounds::new(at, room), bg));
        }
        let is_blank = stretch.text.trim().is_empty();
        if is_blank && !stretch.look.flags.intersects(Flags::ALL_UNDERLINES) {
            return;
        }
        let look = (stretch.look.fg, stretch.look.flags);
        self.text(&stretch.text, look, at, width, window, cx);
    }

    fn paint_cursor(
        &self,
        cursor: &CursorCell,
        origin: Point<Pixels>,
        width: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        let line = px(self.style.line_height);
        let at = point(
            origin.x + width * cursor.column as f32,
            origin.y + line * cursor.row as f32,
        );
        let color = self.style.palette.plain;
        let block = Bounds::new(at, size(width, line));
        match (&self.cursor, cursor.shape) {
            (CursorPaint::Focused(Some(text)), _) => self.compose(text, at, window, cx),
            (CursorPaint::Focused(None), CursorShape::Beam) => {
                window.paint_quad(fill(Bounds::new(at, size(px(2.), line)), color));
            }
            (CursorPaint::Focused(None), CursorShape::Underline) => window.paint_quad(fill(
                Bounds::new(point(at.x, at.y + line - px(2.)), size(width, px(2.))),
                color,
            )),
            (CursorPaint::Focused(None), _) => {
                window.paint_quad(fill(block, color.opacity(0.9)));
                if cursor.under != ' ' {
                    let look = (self.style.palette.surface, Flags::empty());
                    self.text(&cursor.under.to_string(), look, at, width, window, cx);
                }
            }
            (CursorPaint::Unfocused, _) => {
                window.paint_quad(outline(block, color.opacity(0.6), BorderStyle::Solid));
            }
        }
    }

    fn text(
        &self,
        text: &str,
        (color, flags): (Hsla, Flags),
        at: Point<Pixels>,
        width: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut font = self.style.font.clone();
        if flags.contains(Flags::BOLD) {
            font.weight = FontWeight::BOLD;
        }
        if flags.contains(Flags::ITALIC) {
            font.style = FontStyle::Italic;
        }
        let run = TextRun {
            len: text.len(),
            font,
            color,
            background_color: None,
            underline: flags
                .intersects(Flags::ALL_UNDERLINES)
                .then_some(UnderlineStyle {
                    thickness: px(1.),
                    color: Some(color),
                    wavy: flags.contains(Flags::UNDERCURL),
                }),
            strikethrough: flags
                .contains(Flags::STRIKEOUT)
                .then_some(StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(color),
                }),
        };
        let height = px(self.style.line_height);
        let shaped = window.text_system().shape_line(
            text.to_owned().into(),
            px(self.style.size),
            &[run],
            Some(width),
        );
        shaped
            .paint(at, height, TextAlign::Left, None, window, cx)
            .ok();
    }

    fn lit(&self, point: GridPoint, selection: Option<SelectionRange>) -> Option<Hsla> {
        if selection.is_some_and(|range| range.contains(point)) {
            return Some(self.style.palette.plain.opacity(0.25));
        }
        let index = self.found.iter().position(|found| found.contains(&point))?;
        let alpha = if index == 0 { 0.55 } else { 0.22 };
        Some(theme::with_alpha(theme::accent(), alpha).into())
    }

    fn compose(&self, text: &str, at: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let color = self.style.palette.plain;
        let run = TextRun {
            len: text.len(),
            font: self.style.font.clone(),
            color,
            background_color: None,
            underline: Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(color),
                wavy: false,
            }),
            strikethrough: None,
        };
        let height = px(self.style.line_height);
        let shaped = window.text_system().shape_line(
            text.to_owned().into(),
            px(self.style.size),
            &[run],
            None,
        );
        window.paint_quad(fill(
            Bounds::new(at, size(shaped.width, height)),
            self.style.palette.surface,
        ));
        shaped
            .paint(at, height, TextAlign::Left, None, window, cx)
            .ok();
    }
}
