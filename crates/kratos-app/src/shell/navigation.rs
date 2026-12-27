use std::{path::PathBuf, rc::Rc};

use gpui::{App, AppContext, Context, Focusable, IntoElement, SharedString, Window};
use gpui_base::input::InputEvent;

use super::{Overlay, Shell};
use crate::{
    agent::WaitingFor,
    assets::Icon,
    pull_page::PullPage,
    pulls::PullRequest,
    pulls_page::{DraggedPull, Opening, PullsPage},
    saved::{Look, WaitingMessage},
    side_panel::PanelView,
    sidebar::{
        self, Facts, OnSidebarAction, RowActivity, RowMode, RowSelection, Section, SidebarAction,
        SidebarProps, ThreadAction, ThreadRow,
    },
    tabs::ScreenChange,
    threads::{Place, Thread, ThreadId},
    title_bar::{
        NavButton, OnDropPull, PullDrop, TabAction, TabIcon, TabItem, ThreadActivity,
        TitleBarProps, Toggle, Waiting, WindowChrome,
    },
    ui,
};

impl Shell {
    pub(super) fn navigate_to(
        &mut self,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if place == Place::PullRequests {
            self.pulls.list().update(cx, PullsPage::opened);
        }
        let left = self.place();
        self.tabs.go_to(place);
        self.sync_after_navigation(left, window, cx);
    }

    fn is_in_front_of_you(&self, id: ThreadId, window: &Window) -> bool {
        let is_open_chat = self.place() == Place::Thread(id) && !self.is_chat_covered(window);
        let is_in_panel = self
            .chat_on_panel_screen()
            .is_some_and(|thread| thread.id == id);
        let is_on_a_tile = self.is_helper_of_open_chat(id) && !self.is_chat_covered(window);
        is_open_chat || is_in_panel || is_on_a_tile
    }

    fn jump_to_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let here = self
            .threads
            .iter()
            .position(|thread| self.place() == Place::Thread(thread.id));
        let after_here = here.map_or(0, |here| here + 1);
        let (before, after) = self.threads.split_at(after_here);
        let next = after
            .iter()
            .chain(before)
            .find(|thread| {
                self.needs_you_from(thread) && !self.is_in_front_of_you(thread.id, window)
            })
            .map(|thread| thread.id);
        let Some(id) = next else {
            return;
        };
        if let Some(parent) = self.threads.parent_of(id).map(|parent| parent.id) {
            self.navigate_to(Place::Thread(parent), window, cx);
            match self.helper_id_of(id) {
                Some(helper) => self.show_helpers(PanelView::Helper(helper), cx),
                None => self.open_side_chat(window, cx),
            }
        } else {
            self.navigate_to(Place::Thread(id), window, cx);
            self.show_newest();
        }
    }

    pub(super) fn sync_after_navigation(
        &mut self,
        left: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.arrive_from(left, window, cx);
        self.tabs.scroll_to_front();
        self.close_pictures(window, cx);
        if matches!(self.overlay, Overlay::ThreadMenu(_)) {
            self.overlay = Overlay::None;
        }
        let input = self.active_input().clone();
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub(super) fn open_pull(
        &mut self,
        folder: PathBuf,
        pull: PullRequest,
        opening: Opening,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = self.pulls.find(&folder, pull.number, cx);
        let page = open.unwrap_or_else(|| {
            let style = self.code_style.clone();
            let page = cx.new(|cx| PullPage::new(folder, pull, style, window, cx));
            self.pulls.add(page)
        });
        let place = Place::PullRequest(page);
        let left = self.place();
        match self.tabs.open(place, opening) {
            ScreenChange::Changed => self.sync_after_navigation(left, window, cx),
            ScreenChange::Unchanged => cx.notify(),
        }
    }

    pub(super) fn sync_pulls_in_tabs(&self, cx: &mut Context<Self>) {
        let project = self.project_folder(cx);
        let numbers = self
            .tabs
            .places()
            .filter_map(|place| match place {
                Place::PullRequest(id) => Some(self.pulls.page(id).read(cx)),
                _ => None,
            })
            .filter(|page| page.folder() == project)
            .map(|page| page.pull().number)
            .collect();
        self.pulls
            .list()
            .update(cx, |page, cx| page.set_in_tabs(numbers, cx));
    }

    pub(super) fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let left = self.place();
        self.tabs.add_in_front(Place::Home);
        self.sync_after_navigation(left, window, cx);
    }

    pub(super) fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let left = self.place();
        self.tabs.close(index);
        self.sync_after_navigation(left, window, cx);
    }

    fn handle_tab_action(
        &mut self,
        index: usize,
        action: TabAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            TabAction::Select => {
                let left = self.place();
                self.tabs.select(index);
                self.sync_after_navigation(left, window, cx);
            }
            TabAction::Close => self.close_tab(index, window, cx),
        }
    }

    fn handle_sidebar_action(
        &mut self,
        action: SidebarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            SidebarAction::Search => self.open_palette(window, cx),
            SidebarAction::Go(place) => self.navigate_to(place, window, cx),
            SidebarAction::ToggleSection(section) => self.fold_sidebar_section(section),
            SidebarAction::NewThreadInProject(folder) => {
                self.new_thread_in_project(folder, window, cx);
            }
            SidebarAction::Thread(thread) => self.handle_thread_action(thread, window, cx),
        }
        cx.notify();
    }

    fn handle_thread_action(
        &mut self,
        action: ThreadAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ThreadAction::OpenMenu(id) => self.toggle_thread_menu(id),
            ThreadAction::CloseMenu => self.close_thread_menu(),
            ThreadAction::Pin(id) => self.toggle_pin(id, cx),
            ThreadAction::Rename(id) => self.start_rename(id, window, cx),
            ThreadAction::Delete(id) => self.delete_thread(id, window, cx),
            ThreadAction::Answer(id, answer) => self.answer_waiting(id, answer, cx),
        }
    }

    fn toggle_thread_menu(&mut self, id: ThreadId) {
        self.overlay = if matches!(self.overlay, Overlay::ThreadMenu(open) if open == id) {
            Overlay::None
        } else {
            Overlay::ThreadMenu(id)
        };
    }

    fn close_thread_menu(&mut self) {
        if matches!(self.overlay, Overlay::ThreadMenu(_)) {
            self.overlay = Overlay::None;
        }
    }

    fn fold_sidebar_section(&mut self, section: Section) {
        crate::ui::toggle_item(&mut self.folded_sections, section);
    }

    fn start_rename(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(title) = self.thread(id).map(|thread| thread.title.clone()) else {
            self.overlay = Overlay::None;
            return;
        };
        let input = cx.new(|cx| {
            let mut state = ui::textarea((1, 1), "", window, cx).submit_on_enter(true);
            state.set_value(title, window, cx);
            state.focus(window, cx);
            state.select_all(window, cx);
            state
        });
        cx.subscribe_in(
            &input,
            window,
            |shell, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    shell.finish_rename(true, window, cx);
                }
            },
        )
        .detach();
        self.overlay = Overlay::Renaming(id, input);
    }

    pub(super) fn finish_rename(
        &mut self,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.overlay, Overlay::Renaming(..)) {
            return;
        }
        let Overlay::Renaming(id, input) = std::mem::replace(&mut self.overlay, Overlay::None)
        else {
            return;
        };
        let title = input.read(cx).value().trim().to_owned();
        if commit
            && !title.is_empty()
            && let Some(thread) = self.thread_mut(id)
        {
            thread.title = title.into();
            self.remember_look(id, cx);
        }
        if input.focus_handle(cx).is_focused(window) {
            let active = self.active_input().clone();
            active.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    fn new_thread_in_project(
        &mut self,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_project(folder, cx);
        self.navigate_to(Place::Home, window, cx);
        self.new_thread
            .message
            .update(cx, |state, cx| state.focus(window, cx));
    }

    fn toggle_pin(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        if matches!(self.overlay, Overlay::ThreadMenu(_)) {
            self.overlay = Overlay::None;
        }
        if let Some(thread) = self.thread_mut(id) {
            thread.pinned ^= true;
        }
        self.remember_look(id, cx);
    }

    fn remember_look(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let Some(thread) = self.thread(id) else {
            return;
        };
        let Some(remote) = thread.remote() else {
            return;
        };
        let look = Look {
            title: Some(thread.title.to_string()),
            pinned: thread.pinned,
            queued: WaitingMessage::all_of(&thread.reply_mode),
        };
        self.looks.insert(remote.as_str().to_owned(), look);
        self.schedule_save(cx);
    }

    fn delete_thread(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(
            self.overlay,
            Overlay::ThreadMenu(target) | Overlay::Renaming(target, _) if target == id
        ) {
            self.overlay = Overlay::None;
        }
        let left = self.place();
        if let Some(side_chat) = self.threads.side_chat_about(id).map(|thread| thread.id) {
            self.archive(side_chat, cx);
        }
        self.archive(id, cx);
        self.sync_after_navigation(left, window, cx);
    }

    pub(super) fn archive(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        self.engine.stop_following(id);
        let remote = self.thread(id).and_then(|thread| thread.remote().cloned());
        if let (Some(engine), Some(remote)) = (self.engine.connected().cloned(), remote) {
            self.looks.remove(remote.as_str());
            self.schedule_save(cx);
            cx.background_spawn(async move {
                if let Err(error) = engine.archive(&remote) {
                    eprintln!("kratos: the thread was not archived: {error}");
                }
            })
            .detach();
        }
        self.threads.take(id);
        self.tabs.forget(id);
    }

    fn tab_title_and_icon(&self, place: Place, cx: &App) -> (SharedString, TabIcon) {
        match place {
            Place::Home => (
                "New thread".into(),
                TabIcon::Provider(self.defaults.model.subscription, ThreadActivity::Idle),
            ),
            Place::Settings => ("Settings".into(), TabIcon::Icon(Icon::SETTINGS)),
            Place::PullRequests => ("Pull requests".into(), TabIcon::Icon(Icon::PULL_REQUEST)),
            Place::PullRequest(id) => {
                let pull = self.pulls.page(id).read(cx).pull();
                (
                    format!("#{} {}", pull.number, pull.title).into(),
                    TabIcon::Icon(Icon::PULL_REQUEST),
                )
            }
            Place::Thread(id) => self.thread(id).map_or_else(
                || {
                    (
                        "New thread".into(),
                        TabIcon::Provider(self.defaults.model.subscription, ThreadActivity::Idle),
                    )
                },
                |thread| (thread.title.clone(), thread_tab_icon(thread)),
            ),
        }
    }

    fn waiting_elsewhere(&self, window: &Window, cx: &Context<Self>) -> Waiting {
        let shown_in_sidebar =
            |thread: &Thread| self.sidebar_open() && self.threads.is_listed(thread);
        let waiting = self.threads.iter().filter(|thread| {
            self.needs_you_from(thread)
                && !shown_in_sidebar(thread)
                && !self.is_in_front_of_you(thread.id, window)
        });
        match waiting.count() {
            0 => Waiting::Nothing,
            count => Waiting::Threads {
                count,
                jump: Self::action(cx, Self::jump_to_waiting),
            },
        }
    }

    pub(super) fn title_bar_props(&self, window: &Window, cx: &Context<Self>) -> TitleBarProps {
        let tabs = self
            .tabs
            .places()
            .enumerate()
            .map(|(index, place)| {
                let (title, icon) = self.tab_title_and_icon(place, cx);
                TabItem {
                    title,
                    icon,
                    active: index == self.tabs.front_index(),
                }
            })
            .collect();
        let active_tab = self.tabs.front();
        TitleBarProps {
            chrome: if window.is_fullscreen() {
                WindowChrome::Fullscreen
            } else {
                WindowChrome::Windowed
            },
            tab_scroll: self.tabs.scroll().clone(),
            tabs,
            on_tab: Self::callback2(cx, Self::handle_tab_action),
            new_tab: Self::action(cx, Self::new_tab),
            back: if active_tab.can_go_back() {
                NavButton::Enabled(Self::action(cx, |shell, window, cx| {
                    let left = shell.place();
                    shell.tabs.front_mut().back();
                    shell.sync_after_navigation(left, window, cx);
                }))
            } else {
                NavButton::Disabled
            },
            forward: if active_tab.can_go_forward() {
                NavButton::Enabled(Self::action(cx, |shell, window, cx| {
                    let left = shell.place();
                    shell.tabs.front_mut().forward();
                    shell.sync_after_navigation(left, window, cx);
                }))
            } else {
                NavButton::Disabled
            },
            sidebar: Toggle {
                active: self.sidebar_open(),
                action: Self::action(cx, |shell, _, cx| shell.toggle_sidebar(cx)),
            },
            waiting: self.waiting_elsewhere(window, cx),
            panel: Toggle {
                active: self.panes.dock.is_panel_open(),
                action: Self::action(cx, |shell, _, _| shell.toggle_panel()),
            },
            session: self.current().is_some().then(|| Toggle {
                active: self.is_card_visible(),
                action: Self::action(cx, |shell, _, _| shell.toggle_card()),
            }),
            terminal: Toggle {
                active: self.panes.dock.is_terminal_open(),
                action: Self::action(cx, Self::toggle_terminal),
            },
            drop_pull: if cx.has_active_drag() {
                let shell = cx.weak_entity();
                let on_drop: OnDropPull = Rc::new(move |DraggedPull(pull), window, cx| {
                    shell
                        .update(cx, |shell, cx| {
                            let folder = shell.project_folder(cx);
                            shell.open_pull(folder, pull.clone(), Opening::InFront, window, cx);
                        })
                        .ok();
                });
                PullDrop::Active(on_drop)
            } else {
                PullDrop::Disabled
            },
        }
    }

    pub(super) fn render_sidebar(&self, cx: &Context<Self>) -> impl IntoElement {
        let active_id = self.current().map(|thread| thread.id);
        let rows = self
            .threads
            .listed()
            .map(|thread| {
                let activity = match thread.waiting_for() {
                    Some(WaitingFor::Permission(text) | WaitingFor::Answer(text)) => {
                        RowActivity::Waiting(text)
                    }
                    Some(WaitingFor::PlanApproval) => {
                        RowActivity::Waiting("The plan is ready to read".into())
                    }
                    None if thread.is_working() => RowActivity::Working(
                        self.appearance
                            .agent_colors
                            .rgb(thread.in_charge().model.maker),
                    ),
                    None => RowActivity::Idle,
                };
                ThreadRow {
                    id: thread.id,
                    title: thread.title.clone(),
                    activity,
                    pinned: thread.pinned,
                    selected: if active_id == Some(thread.id) {
                        RowSelection::Active
                    } else {
                        RowSelection::Normal
                    },
                    folder: thread.workspace.folder().to_path_buf(),
                    facts: Facts {
                        project: thread.workspace.project_label(),
                        worktree: thread.workspace.worktree_label(),
                        model: if thread.defaults.model.efforts.is_empty() {
                            thread.defaults.model.name.into()
                        } else {
                            format!(
                                "{} · {}",
                                thread.defaults.model.name,
                                thread.defaults.effort().name()
                            )
                            .into()
                        },
                        mark: thread.defaults.model.maker,
                    },
                }
            })
            .collect();
        let mode = match &self.overlay {
            Overlay::ThreadMenu(id) => RowMode::Menu(*id),
            Overlay::Renaming(id, input) => RowMode::Renaming(*id, input),
            Overlay::None | Overlay::Palette(_) | Overlay::Pictures(_) => RowMode::Normal,
        };
        let on_action: OnSidebarAction = Self::callback(cx, Self::handle_sidebar_action);
        sidebar::sidebar(
            &SidebarProps {
                rows,
                mode,
                project_folder: self.project_folder(cx),
                scroll: &self.sidebar_scroll,
                engine: self.engine.state().link_status(),
                folded: &self.folded_sections,
            },
            &on_action,
        )
    }
}

fn thread_tab_icon(thread: &Thread) -> TabIcon {
    let activity = if thread.is_working() {
        ThreadActivity::Working
    } else if thread.needs_you() {
        ThreadActivity::NeedsYou
    } else {
        ThreadActivity::Idle
    };
    TabIcon::Provider(thread.in_charge().model.subscription, activity)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn the_same_pull_request_number_in_two_projects_is_two_pages(cx: &mut gpui::TestAppContext) {
        let (shell, cx) = crate::shell::long_thread::open_threads(cx, [2]);
        let open = |project: &'static str, cx: &mut gpui::VisualTestContext| {
            shell.update_in(cx, |shell, window, cx| {
                let pull = crate::pulls::sample(12);
                shell.open_pull(project.into(), pull, Opening::InFront, window, cx);
                shell.place()
            })
        };
        let first = open("C:/work/first", cx);
        let second = open("C:/work/second", cx);
        assert_ne!(first, second);
        assert_eq!(open("C:/work/first", cx), first);
        shell.read_with(cx, |shell, cx| {
            let Place::PullRequest(page) = first else {
                panic!("{first:?} is not a pull request");
            };
            let folder = shell.pulls.page(page).read(cx).folder();
            assert_eq!(folder, std::path::Path::new("C:/work/first"));
        });
    }
}
