use std::{path::PathBuf, time::SystemTime};

use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, Keystroke, SharedString,
    Window,
};
use gpui_base::input::{InputEvent, TextareaState};
use kratos_protocol::TodoStatus;

use super::{Overlay, ProjectFiles, Shell, panes::RightDock};
use crate::{
    assets::Icon,
    files_tab::Document,
    git::Head,
    git_tab::GitTab,
    helper_tiles::Tile,
    helpers::Condition,
    palette,
    plan::PlanWork,
    provider::ModelIcon,
    saved::{PanelAction, RemovedAction},
    side_panel::{
        ActionAct, FileKeep, Launcher, Mark, PanelAct, PanelTab,
        launcher::{Adding, Beside, Contents, Found, Keys, Note, Offer, Pinned, Target},
        presets::presets,
        strip::{Status, TabLook},
    },
    threads::{Entry, ProjectPlace, Thread, WorkspaceTarget},
    title_bar::News,
    ui,
};

#[cfg(test)]
mod tests;

const MOST_FOUND: usize = 40;
const FILES_AT_FIRST: usize = 8;

#[derive(Default)]
enum Writing {
    #[default]
    Nothing,
    Action {
        command: Entity<TextareaState>,
        name: Entity<TextareaState>,
        presets: Vec<PanelAction>,
    },
    Search(Search),
}

struct Search {
    input: Entity<TextareaState>,
    files: Vec<SharedString>,
    selected: usize,
    came_from: Launcher,
}

pub(super) struct Launching {
    focus: FocusHandle,
    writing: Writing,
    removed: Option<RemovedAction>,
}

impl Launching {
    pub(super) fn new(cx: &Context<Shell>) -> Self {
        Self {
            focus: cx.focus_handle(),
            writing: Writing::Nothing,
            removed: None,
        }
    }

    pub(super) fn focus(&self) -> &FocusHandle {
        &self.focus
    }
}

fn counted(count: usize, one: &str, many: &str) -> SharedString {
    format!("{count} {}", if count == 1 { one } else { many }).into()
}

fn helpers_note(tiles: &[Tile], now: SystemTime) -> Note {
    let conditions: Vec<Condition> = tiles.iter().map(|tile| tile.condition(now)).collect();
    let how_many = |is: fn(Condition) -> bool| conditions.iter().filter(|at| is(**at)).count();
    let waiting = how_many(Condition::needs_you);
    let running = how_many(Condition::is_running);
    if waiting > 0 {
        Note::NeedsYou(counted(waiting, "needs you", "need you"))
    } else if running > 0 {
        Note::Quiet(format!("{running} running").into())
    } else {
        Note::Quiet(format!("{} finished", conditions.len()).into())
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Edits {
    files: usize,
    news: News,
}

fn helper_status(condition: Condition) -> Status {
    if condition.needs_you() {
        Status::NeedsYou
    } else if condition.is_running() {
        Status::Working
    } else {
        Status::Quiet
    }
}

fn waits_for_you(waits: bool) -> Status {
    if waits {
        Status::NeedsYou
    } else {
        Status::Quiet
    }
}

fn helper_look(tile: Tile) -> TabLook {
    let maker = tile
        .model
        .map_or(ModelIcon::Harness(tile.agent), |model| model.icon());
    TabLook {
        mark: Mark::Model(maker),
        status: helper_status(tile.condition(SystemTime::now())),
        name: tile.name,
    }
}

fn chat_status(chat: &Thread) -> Status {
    if chat.needs_you() {
        Status::NeedsYou
    } else if chat.is_working() {
        Status::Working
    } else {
        Status::Quiet
    }
}

fn side_chat_note(chat: Option<&Thread>) -> Note {
    let Some(chat) = chat else {
        return Note::Nothing;
    };
    if chat.is_working() {
        return Note::Quiet("Answering".into());
    }
    let asked = chat
        .entries
        .iter()
        .filter(|entry| matches!(entry, Entry::You { .. }))
        .count();
    if asked == 0 {
        Note::Nothing
    } else {
        Note::Quiet(counted(asked, "question", "questions"))
    }
}

fn pressed_key(keystroke: &Keystroke) -> Option<&str> {
    let held = keystroke.modifiers;
    if held.alt || held.function {
        return None;
    }
    if keystroke.key_char.as_deref() == Some("/") {
        return Some("/");
    }
    let is_plain = !held.modified() || held.secondary();
    (is_plain && !held.shift).then_some(keystroke.key.as_str())
}

fn best_files(files: &[SharedString], query: &str) -> Vec<SharedString> {
    let mut found: Vec<(i32, &SharedString)> = files
        .iter()
        .filter_map(|path| {
            let name = path.rsplit('/').next().unwrap_or(path);
            let score = palette::score(name, query)
                .map(|score| score * 2)
                .or_else(|| palette::score(path, query))?;
            Some((score, path))
        })
        .collect();
    found.sort_by_key(|(score, path)| (-score, path.len()));
    found
        .into_iter()
        .take(MOST_FOUND)
        .map(|(_, path)| path.clone())
        .collect()
}

impl Shell {
    pub(super) fn is_launcher_showing(&self) -> bool {
        self.panes.dock.is_panel_open() && self.panes.panel.launcher != Launcher::Closed
    }

    fn is_typing(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.question_box.is_focused(window, cx)
            || window
                .context_stack()
                .iter()
                .any(|context| context.contains("Input") || context.contains("Terminal"))
    }

    fn actions_folder(&self, cx: &Context<Self>) -> PathBuf {
        match self.current() {
            Some(thread) => thread.workspace.folder().to_path_buf(),
            None => self.project_folder(cx),
        }
    }

    pub(super) fn shut_panel(&mut self) {
        self.panes.dock.close_panel();
        self.panes.panel.launcher = Launcher::Closed;
        self.panes.launching.writing = Writing::Nothing;
    }

    pub(super) fn press_panel_toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_panel();
        if self.is_launcher_showing() {
            self.launch(Launcher::Open, window, cx);
        } else if !self.panes.dock.is_panel_open() {
            self.back_to_typing(window, cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_launcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.panes.dock.is_panel_open() {
            self.toggle_panel();
            self.launch(Launcher::Open, window, cx);
        } else if !self.is_launcher_showing() {
            self.launch(Launcher::Open, window, cx);
        } else if self.panes.panel.slots.is_empty() {
            self.shut_panel();
            self.back_to_typing(window, cx);
        } else {
            self.launch(Launcher::Closed, window, cx);
        }
        cx.notify();
    }

    fn launch(&mut self, launcher: Launcher, window: &mut Window, cx: &mut Context<Self>) {
        let came_from = std::mem::replace(&mut self.panes.panel.launcher, launcher);
        self.panes.launching.writing = Writing::Nothing;
        match launcher {
            Launcher::Closed => self.take_back_lost_focus(window, cx),
            Launcher::Open | Launcher::Half => {
                self.panes.launching.removed = None;
                self.panes.launching.focus.focus(window, cx);
            }
            Launcher::Search => self.start_search(came_from, window, cx),
        }
    }

    pub(super) fn step_back_in_launcher(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let has_tabs = !self.panes.panel.slots.is_empty();
        let back_to = match (self.panes.panel.launcher, &self.panes.launching.writing) {
            (Launcher::Search, Writing::Search(search)) => search.came_from,
            (Launcher::Search, _) => Launcher::Open,
            (Launcher::Open, Writing::Action { .. }) => Launcher::Open,
            (Launcher::Open, _) if has_tabs => Launcher::Closed,
            (Launcher::Half, _) => Launcher::Closed,
            (Launcher::Open | Launcher::Closed, _) => return false,
        };
        self.launch(back_to, window, cx);
        true
    }

    fn start_search(&mut self, came_from: Launcher, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            let input = ui::textarea((1, 1), "Search files in this project", window, cx);
            crate::text_box::type_in(&input, window, cx);
            input
        });
        cx.subscribe(&input, |shell, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                shell.refill_search(cx);
                cx.notify();
            }
        })
        .detach();
        self.panes.launching.writing = Writing::Search(Search {
            input,
            files: Vec::new(),
            selected: 0,
            came_from,
        });
        self.ensure_project_files(cx);
        self.refill_search(cx);
    }

    pub(super) fn refill_search(&mut self, cx: &Context<Self>) {
        let Writing::Search(search) = &self.panes.launching.writing else {
            return;
        };
        let query = search.input.read(cx).value();
        let all = match &self.project_files {
            ProjectFiles::Loaded { root, files, .. } if *root == self.panes.folder => {
                files.as_slice()
            }
            _ => &[],
        };
        let files = if query.trim().is_empty() {
            self.files_worth_a_look(all, cx)
        } else {
            best_files(all, &query)
        };
        if let Writing::Search(search) = &mut self.panes.launching.writing {
            search.files = files;
            search.selected = 0;
        }
    }

    fn files_worth_a_look(&self, all: &[SharedString], cx: &Context<Self>) -> Vec<SharedString> {
        let changed: Vec<SharedString> = self
            .panes
            .git
            .read(cx)
            .uncommitted()
            .iter()
            .map(|file| file.path.clone().into())
            .filter(|path| all.contains(path))
            .collect();
        let shown = if changed.is_empty() { all } else { &changed };
        shown.iter().take(FILES_AT_FIRST).cloned().collect()
    }

    fn found(&self, cx: &App) -> Vec<Offer> {
        let Writing::Search(search) = &self.panes.launching.writing else {
            return Vec::new();
        };
        let query = search.input.read(cx).value();
        let mut found = Vec::new();
        if !query.trim().is_empty() {
            found = self
                .offers(cx)
                .into_iter()
                .chain(self.open_already())
                .filter(|offer| offer.target != Target::Search)
                .filter(|offer| !matches!(offer.target, Target::Tab(PanelTab::File { .. })))
                .filter(|offer| {
                    palette::score(&offer.name, &query).is_some_and(|score| score > 1000)
                })
                .map(|offer| Offer { key: "", ..offer })
                .collect();
        }
        found.extend(search.files.iter().map(|path| {
            let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
            let tab = PanelTab::File {
                path: path.clone(),
                kept: FileKeep::Preview,
            };
            self.besides(Offer::tab(tab, "", Note::Quiet(folder.to_owned().into())))
        }));
        found
    }

    pub(super) fn handle_launcher_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_launcher_showing() || !matches!(self.overlay, Overlay::None) {
            return false;
        }
        if self.is_searching(window, cx) {
            return self.handle_search_key(keystroke, window, cx);
        }
        if self.panes.panel.launcher == Launcher::Search || self.is_typing(window, cx) {
            return false;
        }
        let Some(act) = self.act_for(keystroke, cx) else {
            return false;
        };
        self.panel_act(act, window, cx);
        true
    }

    fn is_searching(&self, window: &Window, cx: &Context<Self>) -> bool {
        let Writing::Search(search) = &self.panes.launching.writing else {
            return false;
        };
        self.panes.panel.launcher == Launcher::Search
            && search.input.focus_handle(cx).is_focused(window)
    }

    fn act_for(&self, keystroke: &Keystroke, cx: &Context<Self>) -> Option<PanelAct> {
        let key = pressed_key(keystroke)?;
        let is_beside = keystroke.modifiers.secondary();
        if is_beside && key == "c" && self.has_selected_text() {
            return None;
        }
        if let Ok(number) = key.parse::<usize>() {
            return self.act_for_number(number, is_beside, cx);
        }
        let offers = self.offers(cx);
        let offer = offers
            .iter()
            .find(|offer| offer.key.eq_ignore_ascii_case(key))?;
        if is_beside {
            offer.act_beside()
        } else {
            Some(offer.act())
        }
    }

    fn act_for_number(
        &self,
        number: usize,
        is_beside: bool,
        cx: &Context<Self>,
    ) -> Option<PanelAct> {
        if is_beside || self.panes.panel.launcher == Launcher::Half {
            return None;
        }
        let index = number.checked_sub(1)?;
        let actions = self.panel_actions.of(&self.actions_folder(cx));
        (index < actions.len()).then_some(PanelAct::Action(ActionAct::Run(index)))
    }

    fn has_selected_text(&self) -> bool {
        [self.current(), self.chat_on_panel_screen()]
            .into_iter()
            .flatten()
            .any(|thread| thread.selection.has_text())
    }

    fn handle_search_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let found = self.found(cx);
        let last = found.len().saturating_sub(1);
        let Writing::Search(search) = &mut self.panes.launching.writing else {
            return false;
        };
        match keystroke.key.as_str() {
            "down" => search.selected = (search.selected + 1).min(last),
            "up" => search.selected = search.selected.saturating_sub(1),
            "enter" => {
                let is_beside =
                    keystroke.modifiers.secondary() || search.came_from == Launcher::Half;
                if let Some(offer) = found.get(search.selected) {
                    let beside = offer.act_beside().filter(|_| is_beside);
                    let act = beside.unwrap_or_else(|| offer.act());
                    self.panel_act(act, window, cx);
                }
            }
            _ => return false,
        }
        true
    }

    fn is_filling_a_half(&self) -> bool {
        let came_from_half = matches!(
            &self.panes.launching.writing,
            Writing::Search(search) if search.came_from == Launcher::Half
        );
        match self.panes.panel.launcher {
            Launcher::Half => true,
            Launcher::Search => came_from_half,
            Launcher::Open | Launcher::Closed => false,
        }
    }

    pub(super) fn panel_act(&mut self, act: PanelAct, window: &mut Window, cx: &mut Context<Self>) {
        match act {
            PanelAct::Launch(launcher) => self.launch(launcher, window, cx),
            PanelAct::Show(tab)
                if self.is_filling_a_half() && !self.panes.panel.shows(tab.clone()) =>
            {
                self.open_tab(tab, Beside::Offered, window, cx);
            }
            PanelAct::Show(tab) => self.open_tab(tab, Beside::NotHere, window, cx),
            PanelAct::Beside(tab) => self.open_tab(tab, Beside::Offered, window, cx),
            PanelAct::Close(tab) => self.close_panel_tab(&tab, window, cx),
            PanelAct::Unpair => self.panes.panel.unpair_active(),
            PanelAct::OpenTerminal => self.open_terminal_from_launcher(window, cx),
            PanelAct::Action(act) => self.act_on_action(act, window, cx),
        }
        cx.notify();
    }

    fn open_tab(
        &mut self,
        tab: PanelTab,
        beside: Beside,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_launching = self.is_launcher_showing();
        if tab == PanelTab::Changes && !self.panes.panel.has(&tab) {
            self.aim_changes(cx);
        }
        self.load_file(&tab, cx);
        match beside {
            Beside::Offered => self.panes.panel.open_beside(tab.clone()),
            Beside::NotHere => self.show_tab(tab.clone()),
        }
        self.panes.discard_closed_files();
        if self.panes.panel.launcher == Launcher::Half {
            self.launch(Launcher::Half, window, cx);
        } else if tab == PanelTab::SideChat && was_launching {
            self.type_aside(window, cx);
        } else if was_launching {
            self.take_back_lost_focus(window, cx);
        }
        self.panes.launching.writing = Writing::Nothing;
    }

    fn load_file(&mut self, tab: &PanelTab, cx: &mut Context<Self>) {
        let PanelTab::File { path, .. } = tab else {
            return;
        };
        if !self.panes.files.contains_key(path) {
            let doc = Document::open(
                crate::file_link::FileLink {
                    path: path.clone(),
                    lines: None,
                },
                None,
                &self.panes.folder,
                &self.code_style,
                cx,
            );
            self.panes.files.insert(path.clone(), doc);
            self.tree.reveal(path);
        }
    }

    pub(super) fn show_changes(&mut self, cx: &mut Context<Self>) {
        if !self.panes.panel.has(&PanelTab::Changes) {
            self.aim_changes(cx);
        }
        self.show_tab(PanelTab::Changes);
    }

    fn aim_changes(&self, cx: &mut Context<Self>) {
        self.panes.git.update(cx, GitTab::aim_at_first_files);
    }

    fn open_terminal_from_launcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.make_room_for_terminal(cx);
        self.panes
            .terminal
            .update(cx, |terminal, cx| terminal.open(window, cx));
    }

    pub(super) fn make_room_for_terminal(&mut self, cx: &mut Context<Self>) {
        self.panes.launching.writing = Writing::Nothing;
        self.panes.panel.launcher = Launcher::Closed;
        if self.panes.panel.slots.is_empty() {
            self.panes.dock.close_panel();
        }
        self.panes.dock.open_terminal();
        self.panes
            .terminal
            .update(cx, |terminal, cx| terminal.unfold(cx));
    }

    pub(super) fn place_terminal(&self, cx: &mut Context<Self>) {
        let has_panel = self.panes.dock.is_panel_open();
        if self.panes.dock == RightDock::Closed {
            return;
        }
        self.panes.terminal.update(cx, |terminal, cx| {
            if has_panel {
                terminal.sit_below_tabs(cx);
            } else {
                terminal.fill_column(cx);
            }
        });
    }

    fn act_on_action(&mut self, act: ActionAct, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.actions_folder(cx);
        match act {
            ActionAct::Run(index) => {
                if let Some(action) = self.panel_actions.of(&project).get(index).cloned() {
                    self.run_pinned(&action.command, window, cx);
                }
                return;
            }
            ActionAct::Write => {
                self.write_action(window, cx);
                return;
            }
            ActionAct::Remove(index) => {
                self.panes.launching.removed = self.panel_actions.remove(&project, index);
            }
            ActionAct::PutBack => {
                if let Some(removed) = self.panes.launching.removed.take() {
                    self.panel_actions.put_back(removed);
                }
            }
            ActionAct::Keep(action) => self.keep_action(action, cx),
            ActionAct::KeepWritten => {
                let Some(action) = self.written_action(cx) else {
                    self.type_the_command(window, cx);
                    return;
                };
                self.keep_action(action, cx);
            }
        }
        self.save_immediately(cx);
        self.panes.launching.focus.focus(window, cx);
    }

    fn keep_action(&mut self, action: PanelAction, cx: &Context<Self>) {
        let project = self.actions_folder(cx);
        self.panel_actions.add(&project, action);
        self.panes.launching.writing = Writing::Nothing;
        self.panes.launching.removed = None;
    }

    fn written_action(&self, cx: &Context<Self>) -> Option<PanelAction> {
        let Writing::Action { command, name, .. } = &self.panes.launching.writing else {
            return None;
        };
        let written = |input: &Entity<TextareaState>| input.read(cx).value().trim().to_owned();
        let (command, name) = (written(command), written(name));
        if command.is_empty() {
            return None;
        }
        let name = if name.is_empty() {
            command.clone()
        } else {
            name
        };
        Some(PanelAction { name, command })
    }

    fn type_the_command(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Writing::Action { command, .. } = &self.panes.launching.writing {
            let command = command.clone();
            command.update(cx, |input, cx| crate::text_box::type_in(input, window, cx));
        }
    }

    fn write_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let [command, name] =
            ["Type a command, or pick one below", "Name it, if you like"].map(|placeholder| {
                let input = cx.new(|cx| ui::textarea((1, 1), placeholder, window, cx));
                cx.subscribe_in(
                    &input,
                    window,
                    |shell, _, event: &InputEvent, window, cx| {
                        if matches!(event, InputEvent::PressEnter { .. }) {
                            shell.act_on_action(ActionAct::KeepWritten, window, cx);
                            cx.notify();
                        }
                    },
                )
                .detach();
                input
            });
        let shell = self.panes.terminal.read(cx).default_family();
        self.panes.launching.writing = Writing::Action {
            command,
            name,
            presets: presets(&self.panes.folder, shell),
        };
        self.type_the_command(window, cx);
    }

    fn run_pinned(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.make_room_for_terminal(cx);
        self.panes.terminal.update(cx, |terminal, cx| {
            terminal.run_action(command, window, cx);
        });
    }

    fn besides(&self, mut offer: Offer) -> Offer {
        if let Target::Tab(tab) = &offer.target
            && self.panes.panel.launcher != Launcher::Half
            && self.panes.panel.current().is_some()
            && !self.panes.panel.shows(tab.clone())
        {
            offer.beside = Beside::Offered;
        }
        offer
    }

    fn offers(&self, cx: &App) -> Vec<Offer> {
        let changes = self.changes_offer(cx);
        let files = Offer::tab(PanelTab::Files, "F", Note::Nothing);
        let mut offers = Vec::new();
        if let Some(chat) = self.current() {
            offers.extend(changes);
            offers.push(files);
            offers.extend(self.chat_offers(chat));
        } else {
            offers.push(files);
            offers.extend(changes);
        }
        let is_half = self.is_filling_a_half();
        if !is_half {
            offers.push(Offer::terminal(if self.panes.dock.is_terminal_open() {
                Note::Quiet("Open below".into())
            } else {
                Note::Nothing
            }));
        }
        offers.push(Offer::search());
        offers.retain(|offer| {
            !is_half
                || !matches!(&offer.target, Target::Tab(tab) if self.panes.panel.shows(tab.clone()))
        });
        offers
            .into_iter()
            .map(|offer| self.besides(offer))
            .collect()
    }

    fn changes_offer(&self, cx: &App) -> Option<Offer> {
        let git = self.panes.git.read(cx);
        let in_chat = git.chat_files().map_or(0, <[_]>::len);
        let in_repo = git.uncommitted().len();
        let words = match (self.current(), in_chat, in_repo) {
            (_, 0, 0) => return None,
            (Some(_), 0, in_repo) => format!("{in_repo} uncommitted").into(),
            (Some(_), in_chat, _) => counted(in_chat, "file changed", "files changed"),
            (None, _, 0) => return None,
            (None, _, in_repo) => counted(in_repo, "file changed", "files changed"),
        };
        Some(Offer::tab(PanelTab::Changes, "C", Note::Quiet(words)))
    }

    fn chat_offers(&self, chat: &Thread) -> Vec<Offer> {
        let mut offers = Vec::new();
        if chat.plan().is_some() {
            offers.push(Offer::tab(PanelTab::Plan, "P", self.plan_note(chat)));
        }
        if self.can_ask_aside() || self.side_chat().is_some() {
            let note = side_chat_note(self.side_chat());
            offers.push(Offer::tab(PanelTab::SideChat, "S", note));
        }
        let helpers = self.helpers_here();
        if !helpers.is_empty() {
            let note = helpers_note(&helpers, SystemTime::now());
            offers.push(Offer::tab(PanelTab::Helpers, "H", note));
        }
        offers.push(Offer::tab(PanelTab::Follow, "A", Note::Nothing));
        offers
    }

    fn plan_note(&self, chat: &Thread) -> Note {
        if chat.plan_work() == Some(PlanWork::BeingWritten) {
            return Note::Quiet("Being written".into());
        }
        let todos = chat
            .live_step(&self.panes.folder)
            .map(|step| step.todos)
            .unwrap_or_default();
        let at = todos
            .iter()
            .position(|todo| todo.status == TodoStatus::InProgress);
        Note::Quiet(match at {
            Some(at) => format!("Step {} of {}", at + 1, todos.len()).into(),
            None => "Plan ready".into(),
        })
    }

    fn open_already(&self) -> Vec<Offer> {
        if self.current().is_none() {
            return Vec::new();
        }
        let panel = &self.panes.panel;
        panel
            .tabs()
            .filter(|tab| matches!(tab, PanelTab::File { .. } | PanelTab::Helper(_)))
            .filter(|tab| !panel.shows((*tab).clone()))
            .map(|tab| {
                let look = self.look_of(tab, Edits::default());
                self.besides(Offer {
                    mark: look.mark,
                    name: look.name,
                    ..Offer::tab(tab.clone(), "", Note::Nothing)
                })
            })
            .collect()
    }

    pub(super) fn edits(&self, cx: &App) -> Edits {
        let git = self.panes.git.read(cx);
        Edits {
            files: match self.current() {
                Some(_) => git.count().unwrap_or(0),
                None => git.uncommitted().len(),
            },
            news: if git.has_unseen_edits() {
                News::Unseen
            } else {
                News::Nothing
            },
        }
    }

    pub(super) fn panel_news(&self, cx: &App) -> News {
        let edits = self.edits(cx);
        let waits = !self.panes.dock.is_panel_open()
            && [
                PanelTab::Changes,
                PanelTab::Plan,
                PanelTab::SideChat,
                PanelTab::Helpers,
            ]
            .iter()
            .any(|tab| self.status_of(tab, edits) == Status::NeedsYou);
        if waits { News::Unseen } else { News::Nothing }
    }

    pub(super) fn is_on_show(&self, tab: &PanelTab) -> bool {
        let panel = &self.panes.panel;
        self.panes.dock.is_panel_open() && panel.shows_its_tabs() && panel.shows(tab.clone())
    }

    pub(super) fn look_of(&self, tab: &PanelTab, edits: Edits) -> TabLook {
        let helper = match tab {
            PanelTab::Helper(id) => self.helper_here(id),
            _ => None,
        };
        let mut look = helper.map_or_else(
            || TabLook {
                mark: tab.mark(),
                name: tab.label(),
                status: self.status_of(tab, edits),
            },
            helper_look,
        );
        if look.status == Status::NeedsYou && self.is_on_show(tab) {
            look.status = Status::Quiet;
        }
        look
    }

    fn status_of(&self, tab: &PanelTab, edits: Edits) -> Status {
        let chat = self.current();
        match tab {
            PanelTab::Changes if edits.news == News::Unseen && !self.is_on_show(tab) => {
                Status::NeedsYou
            }
            PanelTab::Changes => Status::of_count(edits.files),
            PanelTab::Plan => {
                waits_for_you(chat.and_then(Thread::plan_work) == Some(PlanWork::WaitsForYou))
            }
            PanelTab::SideChat => self.side_chat().map_or(Status::Quiet, chat_status),
            PanelTab::Follow => {
                let works = chat.is_some_and(Thread::is_working);
                if works {
                    Status::Working
                } else {
                    Status::Quiet
                }
            }
            PanelTab::Helpers => {
                let note = helpers_note(&self.helpers_here(), SystemTime::now());
                waits_for_you(matches!(note, Note::NeedsYou(_)))
            }
            PanelTab::Files | PanelTab::File { .. } | PanelTab::Helper(_) => Status::Quiet,
        }
    }

    fn works_where(&self, cx: &App) -> Vec<(Icon, SharedString)> {
        let Some(chat) = self.current() else {
            return Vec::new();
        };
        let WorkspaceTarget::Project { folder, place, .. } = &chat.workspace else {
            return vec![(Icon::LAPTOP, "Local".into())];
        };
        let (icon, place) = match place {
            ProjectPlace::LocalCheckout => (Icon::LAPTOP, "Local"),
            ProjectPlace::NewWorktree => (Icon::COPY, "New worktree"),
            ProjectPlace::ExistingWorktree { .. } => (Icon::COPY, "Worktree"),
        };
        let branch = self.panes.git.read(cx).branch().map(|branch| &branch.head);
        let mut lines = vec![(icon, place.into()), (Icon::FOLDER, ui::file_name(folder))];
        if let Some(Head::Branch(name)) = branch {
            lines.push((Icon::BRANCH, name.clone().into()));
        }
        lines
    }

    fn pinned<'a>(&'a self, project: &std::path::Path) -> Option<Pinned<'a>> {
        if project.as_os_str().is_empty() {
            return None;
        }
        let actions = self.panel_actions.of(project);
        let launching = &self.panes.launching;
        let adding = match &launching.writing {
            Writing::Action {
                command,
                name,
                presets,
            } => Adding::Form {
                command,
                name,
                presets: presets
                    .iter()
                    .filter(|preset| {
                        !actions
                            .iter()
                            .any(|action| action.command == preset.command)
                    })
                    .cloned()
                    .collect(),
            },
            Writing::Nothing | Writing::Search(_) => Adding::Button,
        };
        Some(Pinned {
            actions,
            removed: launching
                .removed
                .as_ref()
                .map(|removed| (removed.index, removed.action.name.clone().into())),
            adding,
        })
    }

    pub(super) fn launcher_contents(&self, window: &Window, cx: &Context<Self>) -> Contents<'_> {
        let keys = if self.is_typing(window, cx) {
            Keys::Resting
        } else {
            Keys::Live
        };
        let half_of = self
            .panes
            .panel
            .current()
            .filter(|_| self.panes.panel.launcher == Launcher::Half);
        let (context, pinned, title) = match half_of {
            Some(slot) => {
                let beside = self.look_of(slot.first(), Edits::default()).name;
                (Vec::new(), None, format!("Open beside {beside}").into())
            }
            None => (
                self.works_where(cx),
                self.pinned(&self.actions_folder(cx)),
                "Open".into(),
            ),
        };
        Contents {
            keys,
            context,
            pinned,
            title,
            offers: self.offers(cx),
            open_already: self.open_already(),
        }
    }

    pub(super) fn search_contents(&self, cx: &Context<Self>) -> Option<Found<'_>> {
        let Writing::Search(search) = &self.panes.launching.writing else {
            return None;
        };
        Some(Found {
            input: &search.input,
            offers: self.found(cx),
            selected: search.selected,
        })
    }
}
