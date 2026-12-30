use std::path::PathBuf;

use gpui::{App, AppContext, Context, IntoElement, SharedString, Window};

use super::{Overlay, Shell, panes::CardOverChat, regions::Region};
use crate::{
    agent::WaitingFor,
    assets::Icon,
    file_peek::FilePeek,
    pull_page::PullPage,
    pulls::PullRequest,
    saved::{Look, WaitingMessage},
    side_panel::PanelTab,
    sidebar::{
        self, Need, OnSidebarAction, RowActivity, RowMode, RowSelection, SidebarAction,
        SidebarProps, ThreadAction, ThreadRow, Work,
    },
    threads::{Place, Thread, ThreadId, Unopened},
    title_bar::{
        NavButton, TabAction, TabIcon, TabItem, ThreadActivity, TitleBarProps, Toggle, Waiting,
    },
};

impl Shell {
    pub(super) fn navigate_to(
        &mut self,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let left = self.place();
        self.tabs.go_to(place);
        self.finish_navigation(left, window, cx);
    }

    pub(super) fn is_in_front_of_you(&self, id: ThreadId, window: &Window) -> bool {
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
                Some(helper) => self.show_helpers(PanelTab::Helper(helper), window, cx),
                None => self.open_side_chat(window, cx),
            }
        } else {
            self.navigate_to(Place::Thread(id), window, cx);
            self.show_newest();
        }
    }

    fn open_next_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.sidebar_rows();
        if let Some((section, id)) = sidebar::next_waiting(&rows, &self.project_folder(cx)) {
            self.sidebar.unfold(&section);
            self.navigate_to(Place::Thread(id), window, cx);
            self.show_newest();
        }
    }

    pub(super) fn finish_navigation(
        &mut self,
        left: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.arrive_from(left, window, cx);
        self.tabs.scroll_to_front();
        self.close_hover_card();
        self.file_peek.update(cx, FilePeek::leave);
        self.close_pictures(window, cx);
        if matches!(self.overlay, Overlay::ThreadMenu(_)) {
            self.overlay = Overlay::None;
        }
        self.panes.card_over_chat = CardOverChat::Closed;
        self.load_deleted_chats(cx);
        let input = self.active_input().clone();
        input.update(cx, |state, cx| crate::text_box::type_in(state, window, cx));
        cx.notify();
    }

    pub(super) fn open_pull(
        &mut self,
        folder: PathBuf,
        pull: PullRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = self.pulls.find(&folder, pull.number, cx);
        let page = open.unwrap_or_else(|| {
            let style = self.code_style.clone();
            let page = cx.new(|cx| PullPage::new(folder, pull, style, window, cx));
            cx.observe(&page, |_, _, cx| cx.emit(Region::TitleBar))
                .detach();
            self.pulls.add(page)
        });
        let place = Place::PullRequest(page);
        let left = self.place();
        self.tabs.open_in_front(place);
        self.finish_navigation(left, window, cx);
    }

    pub(super) fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let left = self.place();
        self.tabs.add_in_front(Place::Home);
        self.finish_navigation(left, window, cx);
    }

    pub(super) fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let left = self.place();
        self.tabs.close(index);
        self.finish_navigation(left, window, cx);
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
                self.finish_navigation(left, window, cx);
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
            SidebarAction::ToggleSection(section) => self.sidebar.toggle_section(section),
            SidebarAction::ToggleOlder(section) => {
                self.sidebar.toggle_older(section);
            }
            SidebarAction::Point(pointer) => return self.point_in_sidebar(pointer, cx),
            SidebarAction::NextWaiting => self.open_next_waiting(window, cx),
            SidebarAction::NewThreadInProject(folder) => {
                self.new_thread_in_project(folder, window, cx);
            }
            SidebarAction::Undo(action) => self.handle_undo_action(action, window, cx),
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
        self.close_hover_card();
        match action {
            ThreadAction::OpenMenu(id) => self.toggle_thread_menu(id),
            ThreadAction::CloseMenu => self.close_thread_menu(),
            ThreadAction::Pin(id) => self.toggle_pin(id, cx),
            ThreadAction::Rename(id) => self.start_rename(id, window, cx),
            ThreadAction::Delete(id) => self.delete_thread(id, window, cx),
            ThreadAction::Answer(id, answer) => self.answer_waiting(id, answer, cx),
            ThreadAction::Choose(id, option) => self.choose_answer(id, option, cx),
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

    fn new_thread_in_project(
        &mut self,
        folder: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_project(folder, cx);
        self.navigate_to(Place::Home, window, cx);
        self.new_thread
            .message
            .update(cx, |state, cx| crate::text_box::type_in(state, window, cx));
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

    pub(super) fn remember_look(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let Some(thread) = self.thread(id) else {
            return;
        };
        let Some(remote) = thread.remote() else {
            return;
        };
        let look = Look {
            title: Some(thread.title.to_string()),
            pinned: thread.pinned,
            session_card: thread.session_card,
            queued: WaitingMessage::all_of(&thread.reply_mode),
        };
        self.looks.insert(remote.as_str().to_owned(), look);
        self.schedule_save(cx);
    }

    pub(super) fn archive(&mut self, id: ThreadId, cx: &mut Context<Self>) {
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
        self.drop_thread(id);
    }

    pub(super) fn drop_thread(&mut self, id: ThreadId) {
        self.engine.stop_following(id);
        self.threads.take(id);
        self.tabs.forget(id);
    }

    fn tab_title_and_icon(&self, place: Place, cx: &App) -> (SharedString, TabIcon) {
        match place {
            Place::Home => (
                "New thread".into(),
                TabIcon::Model(self.defaults.model, ThreadActivity::Idle),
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
                        TabIcon::Model(self.defaults.model, ThreadActivity::Idle),
                    )
                },
                |thread| (thread.title.clone(), thread_tab_icon(thread)),
            ),
        }
    }

    fn waiting_elsewhere(&self, window: &Window, cx: &Context<Self>) -> Waiting {
        let shown_in_sidebar =
            |thread: &Thread| self.sidebar.is_open() && self.threads.is_listed(thread);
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
        let shown = self.notice_in_title_bar(cx);
        let is_already_said = shown
            .as_ref()
            .is_some_and(|shown| shown.headline.needs_you());
        let waiting = if is_already_said {
            Waiting::Nothing
        } else {
            self.waiting_elsewhere(window, cx)
        };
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
            tab_scroll: self.tabs.scroll().clone(),
            tabs,
            on_tab: Self::callback2(cx, Self::handle_tab_action),
            new_tab: Self::action(cx, Self::new_tab),
            back: if active_tab.can_go_back() {
                NavButton::Enabled(Self::action(cx, |shell, window, cx| {
                    let left = shell.place();
                    shell.tabs.front_mut().back();
                    shell.finish_navigation(left, window, cx);
                }))
            } else {
                NavButton::Disabled
            },
            forward: if active_tab.can_go_forward() {
                NavButton::Enabled(Self::action(cx, |shell, window, cx| {
                    let left = shell.place();
                    shell.tabs.front_mut().forward();
                    shell.finish_navigation(left, window, cx);
                }))
            } else {
                NavButton::Disabled
            },
            sidebar_width: self.sidebar_width(window),
            sidebar: Toggle {
                active: self.sidebar.is_open(),
                action: Self::action(cx, |shell, _, cx| shell.toggle_sidebar(cx)),
            },
            notice: shown.map(|shown| shown.pill),
            waiting,
            panel: Toggle {
                active: self.panes.dock.is_panel_open(),
                action: Self::action(cx, Self::press_panel_toggle),
            },
            panel_news: self.panel_news(cx),
            session_card: self.card_thread().map(|_| Toggle {
                active: self.is_session_card_open(window),
                action: Self::action(cx, Self::toggle_session_card),
            }),
            terminal: Toggle {
                active: self.panes.dock.is_terminal_open(),
                action: Self::action(cx, Self::toggle_terminal),
            },
        }
    }

    pub(super) fn sidebar_rows(&self) -> Vec<ThreadRow> {
        let active_id = self.current().map(|thread| thread.id);
        self.threads
            .listed()
            .map(|thread| ThreadRow {
                id: thread.id,
                title: thread.title.clone(),
                activity: row_activity(thread),
                pinned: thread.pinned,
                selected: if self.deleting.is_fading(thread.id) {
                    RowSelection::Leaving
                } else if active_id == Some(thread.id) {
                    RowSelection::Active
                } else {
                    RowSelection::Normal
                },
                folder: thread.workspace.folder().to_path_buf(),
                icon: thread.in_charge().model.icon(),
            })
            .collect()
    }

    pub(super) fn render_sidebar(&self, width: f32, cx: &Context<Self>) -> impl IntoElement {
        let mode = match &self.overlay {
            Overlay::ThreadMenu(id) => RowMode::Menu(*id),
            Overlay::Renaming(id, input) => RowMode::Renaming(*id, input),
            Overlay::None | Overlay::Palette(_) | Overlay::Pictures(_) => RowMode::Normal,
        };
        let on_action: OnSidebarAction = Self::callback(cx, Self::handle_sidebar_action);
        sidebar::sidebar(
            &SidebarProps {
                width,
                rows: self.sidebar_rows(),
                mode,
                project_folder: self.project_folder(cx),
                scroll: self.sidebar.scroll(),
                engine: self.engine.state().link_status(),
                folded: self.sidebar.folded(),
                expanded: self.sidebar.expanded(),
                card: self.hover_card(),
                undo: self.deleting.card(),
            },
            &on_action,
        )
    }
}

pub(super) fn row_activity(thread: &Thread) -> RowActivity {
    let need = thread.waiting_for().map(|waiting| match waiting {
        WaitingFor::Permission(_) => Need::Approval,
        WaitingFor::Answer(_) => Need::Answer,
        WaitingFor::PlanApproval => Need::PlanReading,
    });
    if let Some(need) = need {
        return RowActivity::NeedsYou(need);
    }
    if let Some(doing) = thread.doing() {
        return RowActivity::Working(Work { doing });
    }
    match thread.unopened() {
        Unopened::StoppedWithError => RowActivity::NeedsYou(Need::ErrorReading),
        Unopened::Finished => RowActivity::Finished,
        Unopened::Nothing => RowActivity::Resting,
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
    TabIcon::Model(thread.in_charge().model, activity)
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use kratos_protocol::ThreadEventBody;

    use super::*;
    use crate::{
        agent::Turn,
        approval_box::sample_command,
        live::sample_event,
        shell::long_thread::{open_threads, settle},
        sidebar::Section,
        threads::Entry,
    };

    fn click(name: &'static str, cx: &mut VisualTestContext) {
        press(name, cx);
        settle(cx);
    }

    fn press(name: &'static str, cx: &mut VisualTestContext) {
        let place = cx.debug_bounds(name).expect("it is drawn").center();
        cx.simulate_click(place, Modifiers::none());
    }

    #[gpui::test]
    fn the_home_tip_moves_on_with_a_click_and_with_each_visit(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        let go = |place, cx: &mut VisualTestContext| {
            shell.update_in(cx, |shell, window, cx| shell.navigate_to(place, window, cx));
            settle(cx);
        };
        let turn =
            |cx: &mut VisualTestContext| shell.read_with(cx, |shell, _| shell.new_thread.tip);
        let chat = shell.read_with(cx, |shell, _| shell.threads[0].id);
        go(Place::Home, cx);
        let mut expected = turn(cx);
        click("home-tip", cx);
        expected.turn();
        assert_eq!(turn(cx), expected);
        go(Place::Home, cx);
        assert_eq!(turn(cx), expected, "staying on Home keeps the tip");
        go(Place::Thread(chat), cx);
        go(Place::Home, cx);
        expected.turn();
        assert_eq!(turn(cx), expected);
    }

    #[gpui::test]
    fn the_pill_visits_each_waiting_chat_even_in_a_folded_section(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2, 2, 2, 2]);
        assert!(cx.debug_bounds("next-waiting").is_none());
        shell.update(cx, |shell, cx| {
            for id in [1, 3] {
                let thread = shell.thread_mut(id).expect("the chat");
                thread.entries.push(Entry::Agent(Turn::live()));
                let asks = ThreadEventBody::ApprovalRequested {
                    approval: sample_command("npm run reset"),
                };
                shell.apply_live_events(id, vec![sample_event(asks)], cx);
            }
            shell.sidebar.toggle_section(Section::Threads);
            cx.notify();
        });
        settle(cx);
        assert!(cx.debug_bounds("thread-1").is_none(), "it is folded away");
        for next in [1, 3, 1] {
            click("next-waiting", cx);
            assert_eq!(
                shell.read_with(cx, |shell, _| shell.place()),
                Place::Thread(next)
            );
            assert!(cx.debug_bounds("thread-1").is_some(), "its section is open");
        }
    }

    #[gpui::test]
    fn pull_requests_are_coming_soon(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        press("nav-Pull requests", cx);
        assert_eq!(
            shell.read_with(cx, |shell, _| shell.place()),
            Place::PullRequests
        );
        assert!(cx.debug_bounds("pulls-coming-soon").is_some());
    }

    #[gpui::test]
    fn the_same_pull_request_number_in_two_projects_is_two_pages(cx: &mut gpui::TestAppContext) {
        let (shell, cx) = crate::shell::long_thread::open_threads(cx, [2]);
        let open = |project: &'static str, cx: &mut gpui::VisualTestContext| {
            shell.update_in(cx, |shell, window, cx| {
                let pull = crate::pulls::sample(12);
                shell.open_pull(project.into(), pull, window, cx);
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
