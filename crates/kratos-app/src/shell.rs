use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    rc::Rc,
};

mod advising;
#[cfg(test)]
mod advisor_in_a_chat;
mod alerts;
mod approving;
mod asking;
mod attaching;
#[cfg(test)]
mod checking_off;
mod compacting;
mod conversation;
mod deleting;
mod editing;
mod engine_connection;
mod engine_watch;
mod finding;
mod git_link;
mod handing_off;
#[cfg(test)]
mod helped;
mod helper_picking;
mod helping;
mod hovering;
mod keeping_focus;
mod live_link;
#[cfg(test)]
mod long_thread;
mod mentioning;
#[cfg(test)]
mod mentions_in_the_box;
#[cfg(test)]
mod message_box;
mod message_hints;
mod navigation;
mod new_thread;
#[cfg(test)]
mod new_thread_box;
mod on_screen;
#[cfg(test)]
mod own_helpers;
mod palette;
mod panes;
mod planning;
mod project_settings;
mod pull_requests;
mod queueing;
mod recalling;
mod renaming;
mod reviewing;
#[cfg(test)]
mod reviews_in_a_chat;
#[cfg(test)]
mod selecting;
mod session_card;
mod settings;
mod side_chat;
mod sidebar_edge;
mod sidebar_state;
mod stopping;
mod testing;
#[cfg(test)]
mod tests_in_a_chat;
mod text_sizing;
mod viewing;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnimationExt as _, AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Render, SharedString, Size, StyleRefinement, Styled, Subscription, Task,
    Window, div, px,
};
use gpui_base::input::TextareaState;
use kratos_protocol::{ApprovalId, TurnId};

use self::{
    asking::QuestionBox,
    conversation::composer_input,
    engine_connection::EngineConnection,
    mentioning::Mentions,
    new_thread::NewThread,
    panes::{DragState, FRAME_MARGIN, PaneState, panel_origin, panel_size},
    pull_requests::PullRequests,
    settings::{AppearanceState, Persistence, SettingsState, map_window_appearance},
    sidebar_state::SidebarState,
};
use crate::{
    access::{AccessPicker, Pick},
    advisor::{Switch, TurnAdvisorOff},
    antigravity_models,
    appearance::ThemeSettings,
    block_row::BlockRow,
    code::CodeStyle,
    composer::{self, AboveReply, HelperSlot, PromptSlot, reply_composer},
    context_panel::{ContextAsk, ContextMeter},
    environment::{Environment, EnvironmentEvent},
    helper_panel::HelperPanel,
    helper_tiles::{HelperTiles, Room},
    home::home,
    keys::{self, AppCommand, HistoryStep, PaneCommand, TabCommand},
    live_line::{LiveLine, LoopOver},
    markdown::{InlineCode, Scope},
    motion,
    palette::{self as command_palette, Palette},
    picker::{ChipPlace, ModelPicker, PickerEvent},
    pulls_page::{OpenPull, PullsPage},
    review_menu::ReviewMenu,
    saved::{Look, Saved, WindowPlace},
    settings_page::{Settings, settings_page},
    side_panel::PanelTab,
    tabs::Tabs,
    test_row::{StopTests, TestRow},
    text_size::{self, SizeStep, scaled},
    theme::{self, Backing},
    theme_catalog,
    thread_list::ThreadList,
    thread_view::{Jumps, thread},
    threads::{Place, Thread, ThreadDefaults, ThreadId, ThreadKind},
    title_bar::{self, title_bar},
    tool_rules::ToolRuleList,
    tree::FileTree,
    ui::{self, WindowAction},
    updates::UpdateBanner,
    usage_alerts::ClosedAlerts,
    viewer::{self, Viewer},
    wallpaper::{Backdrop, Chosen, WallpaperState},
    zed,
};

const PANEL_RADIUS: f32 = 12.;

type Callback<A> = Rc<dyn Fn(A, &mut Window, &mut App)>;
type Callback2<A, B> = Rc<dyn Fn(A, B, &mut Window, &mut App)>;

pub(super) enum Overlay {
    None,
    Palette(Palette),
    Pictures(Viewer),
    ThreadMenu(ThreadId),
    Renaming(ThreadId, Entity<TextareaState>),
}

pub(super) enum CopyFeedback {
    None,
    Copied {
        thread: ThreadId,
        key: SharedString,
        _clear: Task<()>,
    },
}

impl CopyFeedback {
    fn key_in(&self, id: ThreadId) -> Option<&SharedString> {
        match self {
            Self::Copied { thread, key, .. } if *thread == id => Some(key),
            Self::None | Self::Copied { .. } => None,
        }
    }
}

pub(super) enum ProjectFiles {
    Unloaded,
    Loading(PathBuf),
    Loaded {
        root: PathBuf,
        files: Vec<SharedString>,
        folders: Vec<SharedString>,
    },
}

pub(crate) struct Shell {
    wallpaper: WallpaperState,
    threads: ThreadList,
    tabs: Tabs,
    new_thread: NewThread,
    reply: Entity<TextareaState>,
    folded_approvals: HashSet<ApprovalId>,
    side_reply: Entity<TextareaState>,
    question_box: QuestionBox,
    closed_alerts: ClosedAlerts,
    missing_tests_said: BTreeMap<String, TurnId>,
    updates: Entity<UpdateBanner>,
    engine: EngineConnection,
    tree: FileTree,
    pulls: PullRequests,
    panes: PaneState,
    code_style: CodeStyle,
    sidebar: SidebarState,
    defaults: ThreadDefaults,
    tool_rules: ToolRuleList,
    tool_name: Entity<TextareaState>,
    settings: SettingsState,
    appearance: AppearanceState,
    picker: Entity<ModelPicker>,
    access_picker: Entity<AccessPicker>,
    context_meter: Entity<ContextMeter>,
    blocks: Entity<BlockRow>,
    live_line: Entity<LiveLine>,
    side_live_line: Entity<LiveLine>,
    test_row: Entity<TestRow>,
    side_test_row: Entity<TestRow>,
    review_menu: Entity<ReviewMenu>,
    helper_tiles: Entity<HelperTiles>,
    helper_panel: Entity<HelperPanel>,
    environment: Entity<Environment>,
    find: finding::Find,
    copied: CopyFeedback,
    project_files: ProjectFiles,
    mentions: Mentions,
    recall: recalling::Recall,
    hovering: hovering::Hovering,
    deleting: deleting::Deleting,
    overlay: Overlay,
    focus: FocusHandle,
    window_place: WindowPlace,
    looks: BTreeMap<String, Look>,
    persistence: Option<Persistence>,
    _intercept: Subscription,
    _appearance_watch: Subscription,
}

impl Shell {
    pub(crate) fn new(
        wallpaper: Chosen,
        project: PathBuf,
        (saved, settings_path): (Saved, Option<PathBuf>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if let Some(cached) = settings_path
            .as_deref()
            .map(crate::usage::cache_path)
            .map(|path| crate::usage::load_cached(&path))
            .filter(|entries| !entries.is_empty())
        {
            cx.set_global(crate::usage::Subscriptions(cached));
        }
        let message = composer_input(composer::ROWS, "Ask anything", window, cx);
        let reply = composer_input(composer::ROWS, conversation::REPLY_HINT, window, cx);
        let side_reply = side_chat::composer_input(window, cx);
        message.update(cx, |state, cx| state.focus(window, cx));
        let system_appearance = map_window_appearance(window.appearance());
        text_size::set(saved.text_size);
        let code_style = zed::code_style(saved.theme.appearance(system_appearance)).scaled();

        let panes = PaneState::new(&project, &saved, &code_style, window, cx);
        let appearance = AppearanceState::new(&saved, window, cx);
        let picker = cx.new(|cx| {
            let mut picker = ModelPicker::new(window, cx);
            picker.favorites = saved.favorites.clone();
            picker.recent = saved.recent_models.clone();
            picker
        });
        cx.subscribe_in(&picker, window, |shell, _, event, window, cx| {
            match *event {
                PickerEvent::Chose(choice) => shell.apply_model_choice(choice, cx),
                PickerEvent::Closed => shell
                    .active_input()
                    .update(cx, |state, cx| state.focus(window, cx)),
                PickerEvent::SavedModelsChanged => shell.schedule_save(cx),
            }
            cx.notify();
        })
        .detach();
        let on_access_pick = Self::callback(cx, |shell, pick, window, cx| {
            match pick {
                Pick::Access(access) => shell.set_access(access, cx),
                Pick::Plan(enabled) => shell.set_plan(enabled, cx),
            }
            shell.focus_typing(window, cx);
            cx.notify();
        });
        let access_picker = cx.new(|cx| AccessPicker::new(on_access_pick, cx));
        let on_choose_folder = Self::action(cx, |shell, _, cx| shell.choose_folder(cx));
        let environment = cx.new(|cx| Environment::new(project.clone(), on_choose_folder, cx));
        cx.subscribe_in(
            &environment,
            window,
            |shell, _, event: &EnvironmentEvent, window, cx| match event {
                EnvironmentEvent::ProjectChanged => shell.follow_project(window, cx),
                EnvironmentEvent::ProjectChecked => shell.send_after_check(window, cx),
            },
        )
        .detach();
        let weak = cx.weak_entity();
        let intercept = cx.intercept_keystrokes(move |event, window, cx| {
            weak.update(cx, |shell, cx| {
                shell.intercept_key(&event.keystroke, window, cx);
            })
            .ok();
        });
        let appearance_watch = cx.observe_window_appearance(window, |shell, window, cx| {
            shell.appearance.system_appearance = map_window_appearance(window.appearance());
            shell.apply_theme(window, cx);
        });
        let pulls = cx.new(|cx| PullsPage::new(project.clone(), window, cx));
        cx.subscribe_in(&pulls, window, |shell, _, open: &OpenPull, window, cx| {
            let folder = shell.project_folder(cx);
            shell.open_pull(folder, open.pull.clone(), open.opening, window, cx);
        })
        .detach();
        let context_meter = cx.new(|cx| ContextMeter::new(cx));
        cx.subscribe(&context_meter, |shell, meter, ask: &ContextAsk, cx| {
            shell.hear_context_meter(&meter, ask, cx);
        })
        .detach();
        let live_lines = [(); 2].map(|()| cx.new(LiveLine::new));
        for line in &live_lines {
            cx.subscribe(line, |_, _, _: &LoopOver, cx| cx.notify())
                .detach();
            let label = line.read(cx).advisor().clone();
            cx.subscribe(&label, |shell, _, TurnAdvisorOff(chat), cx| {
                shell.switch_advisor(*chat, Switch::Off, cx);
            })
            .detach();
        }
        let [live_line, side_live_line] = live_lines;
        let icon_feet = live_line.read(cx).icon_feet();
        let blocks = cx.new(|_| BlockRow::new(icon_feet));
        let [test_row, side_test_row] = [(); 2].map(|()| {
            let row = cx.new(|_| TestRow::new());
            cx.subscribe(&row, |shell, _, stop: &StopTests, cx| {
                shell.stop_tests(stop.chat, cx);
            })
            .detach();
            row
        });
        let helper_tiles = cx.new(|_| HelperTiles::new());
        cx.subscribe(&helper_tiles, |shell, _, act, cx| {
            shell.hear_helpers(act, cx)
        })
        .detach();
        let helper_panel = cx.new(|_| HelperPanel::new());
        cx.subscribe(&helper_panel, |shell, _, act, cx| {
            shell.hear_helpers(act, cx)
        })
        .detach();
        let mut shell = Self {
            wallpaper: WallpaperState::new(wallpaper, saved.wallpaper_settings),
            threads: ThreadList::default(),
            tabs: Tabs::new(Place::Home),
            new_thread: NewThread::new(message),
            reply,
            folded_approvals: HashSet::new(),
            side_reply,
            question_box: QuestionBox::new(window, cx),
            closed_alerts: saved.closed_alerts.clone(),
            missing_tests_said: saved.missing_tests_said.clone(),
            updates: cx.new(UpdateBanner::new),
            engine: EngineConnection::new(),
            tree: FileTree::new(project.clone()),
            pulls: PullRequests::new(pulls),
            panes,
            code_style,
            sidebar: SidebarState::new(saved.layout.sidebar_open),
            defaults: saved.defaults,
            tool_rules: ToolRuleList::Unavailable,
            tool_name: cx.new(|cx| {
                ui::textarea(
                    (1, 1),
                    "Exact name, like mcp__github__create_issue",
                    window,
                    cx,
                )
            }),
            settings: SettingsState::new(window, cx),
            appearance,
            picker,
            access_picker,
            context_meter,
            blocks,
            live_line,
            side_live_line,
            test_row,
            side_test_row,
            review_menu: reviewing::review_menu(cx),
            helper_tiles,
            helper_panel,
            environment,
            find: finding::Find::Closed,
            copied: CopyFeedback::None,
            project_files: ProjectFiles::Unloaded,
            mentions: Mentions::new(),
            recall: recalling::Recall::Nothing,
            hovering: hovering::Hovering::default(),
            deleting: deleting::Deleting::new(cx.focus_handle()),
            overlay: Overlay::None,
            focus: cx.focus_handle(),
            window_place: WindowPlace::of(window.window_bounds()),
            looks: saved.looks,
            persistence: settings_path.map(Persistence::new),
            _intercept: intercept,
            _appearance_watch: appearance_watch,
        };
        shell.apply_theme(window, cx);
        shell.find_engine(cx);
        shell.find_skills(cx);
        Self::read_desktop_shade(window, cx);
        cx.observe_window_bounds(window, |shell, window, cx| {
            let place = WindowPlace::of(window.window_bounds());
            if place != shell.window_place {
                shell.window_place = place;
                shell.schedule_save(cx);
            }
        })
        .detach();
        cx.on_focus_lost(window, Self::take_back_lost_focus)
            .detach();
        let weak_close = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            weak_close.update(cx, |shell, cx| shell.save_now(cx)).ok();
            true
        });
        shell
    }

    pub(super) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar.toggle();
        self.schedule_save(cx);
        cx.notify();
    }

    fn place(&self) -> Place {
        self.tabs.place()
    }

    pub(super) fn project_folder(&self, cx: &App) -> PathBuf {
        let folder = self.environment.read(cx).folder();
        folder.map(Into::into).unwrap_or_default()
    }

    fn thread(&self, id: ThreadId) -> Option<&Thread> {
        self.threads.get(id)
    }

    fn thread_mut(&mut self, id: ThreadId) -> Option<&mut Thread> {
        self.threads.get_mut(id)
    }

    fn current(&self) -> Option<&Thread> {
        match self.place() {
            Place::Thread(id) => self.thread(id),
            Place::Home | Place::Settings | Place::PullRequests | Place::PullRequest(_) => None,
        }
    }

    fn current_mut(&mut self) -> Option<&mut Thread> {
        match self.place() {
            Place::Thread(id) => self.thread_mut(id),
            Place::Home | Place::Settings | Place::PullRequests | Place::PullRequest(_) => None,
        }
    }

    fn active_input(&self) -> &Entity<TextareaState> {
        match self.place() {
            Place::Thread(_) => &self.reply,
            Place::Home | Place::Settings | Place::PullRequests | Place::PullRequest(_) => {
                &self.new_thread.message
            }
        }
    }

    fn action(
        cx: &Context<Self>,
        handler: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> WindowAction {
        let shell = cx.weak_entity();
        Rc::new(move |window, cx| {
            shell
                .update(cx, |shell, cx| {
                    handler(shell, window, cx);
                    cx.notify();
                })
                .ok();
        })
    }

    fn callback<A: 'static>(
        cx: &Context<Self>,
        handler: impl Fn(&mut Self, A, &mut Window, &mut Context<Self>) + 'static,
    ) -> Callback<A> {
        let shell = cx.weak_entity();
        Rc::new(move |arg, window, cx| {
            shell
                .update(cx, |shell, cx| handler(shell, arg, window, cx))
                .ok();
        })
    }

    fn callback2<A: 'static, B: 'static>(
        cx: &Context<Self>,
        handler: impl Fn(&mut Self, A, B, &mut Window, &mut Context<Self>) + 'static,
    ) -> Callback2<A, B> {
        let shell = cx.weak_entity();
        Rc::new(move |first, second, window, cx| {
            shell
                .update(cx, |shell, cx| handler(shell, first, second, window, cx))
                .ok();
        })
    }

    fn apply_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let appearance = self
            .appearance
            .theme_choice
            .appearance(self.appearance.system_appearance);
        let name = self.appearance.theme_choice.name(appearance);
        theme::set(
            theme_catalog::find(&self.appearance.themes, name, appearance).palette,
            self.appearance.theme_choice.glass,
        );
        window.set_background_appearance(theme::backdrop());
        self.code_style = zed::code_style(appearance).scaled();
        cx.set_focus_ring(theme::focus_ring());
        self.panes
            .terminal
            .update(cx, |terminal, _| terminal.set_style(&self.code_style));
        self.panes
            .git
            .update(cx, |git, _| git.set_style(&self.code_style));
        for page in self.pulls.pages() {
            page.update(cx, |page, _| page.set_style(&self.code_style));
        }
        cx.refresh_windows();
    }

    fn sync_pickers(&mut self, cx: &mut Context<Self>) {
        let defaults = self
            .current()
            .map_or(self.defaults, |thread| thread.defaults);
        let in_thread = self.current().is_some();
        self.sync_helper_pickers(cx);
        self.sync_context_meter(cx);
        let colors = self.appearance.effort_colors;
        let place = if in_thread {
            ChipPlace::Thread
        } else {
            ChipPlace::NewThread
        };
        self.picker.update(cx, |picker, _| {
            picker.current = (defaults.model, defaults.effort());
            picker.colors = colors;
            picker.place = place;
        });
        self.access_picker.update(cx, |picker, _| {
            picker.provider = defaults.model.subscription;
            picker.current = defaults.access;
            picker.plan = defaults.plan;
            picker.place = place;
        });
    }

    fn list_antigravity_models(&self, cx: &mut Context<Self>) {
        let cache = self
            .persistence
            .as_ref()
            .map(|persistence| antigravity_models::cache_path(&persistence.path));
        cx.spawn(async move |shell, cx| {
            let refreshed = cx
                .background_spawn(async move {
                    std::env::var_os("AGY_EXE")
                        .map(PathBuf::from)
                        .or_else(|| {
                            crate::cli::resolve_in_path("agy", std::env::var_os("PATH").as_deref())
                        })
                        .map(|agy| antigravity_models::refresh(&agy, cache.as_deref()))
                })
                .await;
            if let Some(Err(error)) = refreshed {
                eprintln!("kratos: Antigravity did not list its models: {error}");
            }
            shell
                .update(cx, |shell, cx| shell.use_listed_models(cx))
                .ok();
        })
        .detach();
    }

    pub(super) fn use_listed_models(&mut self, cx: &mut Context<Self>) {
        if self.defaults.model == antigravity_models::AGY_PICKS {
            self.defaults.set_model(antigravity_models::usual());
        }
        self.defaults.use_listed_model();
        for thread in self.threads.iter_mut() {
            thread.defaults.use_listed_model();
        }
        self.picker.update(cx, |picker, _| {
            for model in picker.favorites.iter_mut().chain(&mut picker.recent) {
                *model = model.as_listed();
            }
        });
        self.schedule_save(cx);
        cx.notify();
    }

    fn agent_color(&self, thread: &Thread) -> gpui::Rgba {
        self.appearance
            .agent_colors
            .rgb(thread.in_charge().model.maker)
    }

    fn sync_live_lines(&self, behind_chat: Backing, cx: &mut Context<Self>) {
        for (line, thread, backing) in [
            (&self.live_line, self.current(), behind_chat),
            (&self.side_live_line, self.chat_in_panel(), Backing::Glass),
        ] {
            let step = thread.and_then(|thread| thread.live_step(&self.panes.folder));
            let color = thread.map_or_else(theme::text, |thread| self.agent_color(thread));
            let chat = thread.map(|thread| thread.id);
            let is_asking = thread.is_some_and(|thread| self.asks_at_composer(thread));
            let advisor = thread.and_then(|thread| self.advisor_on_the_line(thread));
            line.update(cx, |line, cx| {
                line.show(chat, step, (color, backing), cx);
                line.show_advisor(advisor, cx);
                if is_asking {
                    line.close_checklist(cx);
                }
            });
        }
        if self.chat_on_panel_screen().is_none() {
            self.side_live_line
                .update(cx, |line, cx| line.close_checklist(cx));
        }
    }

    fn backdrop(&mut self, window: &mut Window) -> Backdrop {
        let left = self.panel_left(window);
        let (panel, origin) = (panel_size(window, left), panel_origin(left));
        let picture = match self.place() {
            Place::Home => self
                .wallpaper
                .prepare_layer(window, panel, origin)
                .map(Backdrop::Home),
            Place::Thread(_) => self
                .wallpaper
                .behind_chat(window, panel, origin)
                .map(Backdrop::Chat),
            Place::Settings | Place::PullRequests | Place::PullRequest(_) => None,
        };
        picture.unwrap_or(Backdrop::Glass)
    }

    fn content(
        &mut self,
        left_of_chat: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.place() {
            Place::Home => home(
                &self.new_thread.message,
                self.composer_controls(window, cx),
                self.blocks.clone(),
                self.environment.clone(),
                self.alert_on_new_thread(cx),
                self.wallpaper.dim_fraction(),
            )
            .into_any_element(),
            Place::Settings => {
                let terminal = self.panes.terminal.read(cx);
                let on_change = Self::callback(cx, Self::handle_settings_change);
                settings_page(
                    &Settings {
                        model: self.defaults.model,
                        effort: self.defaults.effort(),
                        colors: self.appearance.effort_colors,
                        color_slot: self.appearance.color_slot,
                        color_hex: self.appearance.color_hex.clone(),
                        agent_colors: self.appearance.agent_colors,
                        agent_hex: self.appearance.agent_hex.clone(),
                        access: self.defaults.access,
                        plan: self.defaults.plan,
                        tool_rules: self.tool_rules.clone(),
                        tool_name: self.tool_name.clone(),
                        deleted: self.settings.deleted_chats.clone(),
                        projects: self.settings.projects.clone(),
                        test_command: self.settings.test_command.clone(),
                        helpers: self.settings.helpers.clone(),
                        reviewer: self.settings.reviewer.clone(),
                        advisor: self.settings.advisor.clone(),
                        wallpaper: self.wallpaper.path().map(ui::file_name),
                        wallpaper_settings: self.wallpaper.settings,
                        shells: terminal.shell_names(),
                        shell: terminal.default_shell(),
                        scroll: self.appearance.settings_scroll.clone(),
                        text_size: self.appearance.text_size,
                        themes: ThemeSettings {
                            themes: self.appearance.themes.clone(),
                            choice: self.appearance.theme_choice.clone(),
                            showing: self
                                .appearance
                                .theme_choice
                                .appearance(self.appearance.system_appearance),
                            open: self.appearance.theme_menu_open,
                            scroll: self.appearance.theme_list_scroll.clone(),
                        },
                    },
                    &on_change,
                )
                .into_any_element()
            }
            Place::PullRequests => self
                .pulls
                .list()
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            Place::PullRequest(id) => self
                .pulls
                .page(id)
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            Place::Thread(id) => {
                let Some(current) = self.thread(id) else {
                    return div().into_any_element();
                };
                let on_action = Self::callback2(cx, move |shell, entry, act, window, cx| {
                    shell.act_in_thread(id, (entry, act), window, cx);
                });
                let scope = self.scope_of(current, &on_action);
                let composer = theme::on_card(|| {
                    reply_composer(
                        &self.reply,
                        self.composer_controls(window, cx),
                        self.above_reply(current, (&self.live_line, &self.test_row), window, cx),
                        self.works_on(current, cx),
                        self.wallpaper.dim_in_chats(),
                    )
                });
                thread(
                    current,
                    &scope,
                    &Self::jumps_in(current.id, cx),
                    left_of_chat,
                    (self.find_bar(id, cx), composer.into_any_element()),
                )
                .into_any_element()
            }
        }
    }

    fn above_reply(
        &self,
        thread: &Thread,
        (live_line, test_row): (&Entity<LiveLine>, &Entity<TestRow>),
        window: &Window,
        cx: &Context<Self>,
    ) -> AboveReply {
        let ask = self
            .approval_at_composer(thread.id, cx)
            .or_else(|| self.question_at_composer(thread.id, window, cx));
        let prompt = match ask {
            Some(ask) => PromptSlot::Request(ask),
            None if live_line.read(cx).is_shown(cx) => {
                PromptSlot::WorkingLine(live_line.clone().into_any_element())
            }
            None => PromptSlot::Empty,
        };
        let is_main = thread.kind == ThreadKind::OnItsOwn;
        let tiles = self.helper_tiles.clone().into_any_element();
        let helpers = match self.helper_tiles.read(cx).room().filter(|_| is_main) {
            None => HelperSlot::Empty,
            Some(Room::BehindMessageBox) => HelperSlot::BehindMessageBox(tiles),
            Some(Room::NamesOnly | Room::Little | Room::Plenty) => {
                HelperSlot::AboveMessageBox(tiles)
            }
        };
        AboveReply {
            prompt,
            tests: test_row
                .read(cx)
                .is_shown()
                .then(|| test_row.clone().into_any_element()),
            helpers,
            banner: self.composer_banner(thread, cx),
        }
    }

    fn scope_of<'a>(&'a self, thread: &'a Thread, act: &'a crate::agent::OnAct) -> Scope<'a> {
        Scope {
            style: &self.code_style,
            act,
            copied: self.copied.key_in(thread.id),
            code: InlineCode::Tinted,
            text_size: scaled(crate::markdown::TEXT_SIZE),
            files: &self.panes.file_links,
            thread: crate::approval_box::ThreadRules {
                folder: &self.panes.folder,
                access: thread.defaults.access,
                agent: thread.in_charge().model.subscription,
            },
            selection: Some(&thread.selection),
        }
    }

    fn jumps_in(id: ThreadId, cx: &Context<Self>) -> Jumps {
        Jumps {
            to_newest: Self::action(cx, move |shell, _, _| shell.jump_to_newest(id)),
            to_turn: Self::callback(cx, move |shell, entry, _, cx| {
                shell.jump_to_turn(id, entry);
                cx.notify();
            }),
        }
    }

    pub(super) fn focus_typing(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.typing_focus(cx).focus(window, cx);
    }

    fn back_to_typing(&self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.place(), Place::Home | Place::Thread(_)) {
            self.focus_typing(window, cx);
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key != "escape" || !self.panes.dock.is_panel_open() {
            return;
        }
        if self.panes.dock.is_full_panel() {
            self.panes.dock.unfull_panel();
        } else {
            self.panes.dock.close_panel();
        }
        self.back_to_typing(window, cx);
        cx.notify();
    }

    pub(super) fn run_command(
        &mut self,
        command: AppCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            AppCommand::NewThread => self.navigate_to(Place::Home, window, cx),
            AppCommand::OpenPalette => self.open_palette(window, cx),
            AppCommand::Find => self.open_find(window, cx),
            AppCommand::Settings => self.navigate_to(Place::Settings, window, cx),
            AppCommand::TextSize(step) => {
                self.set_text_size(self.appearance.text_size.stepped(step), window, cx);
            }
            AppCommand::Fullscreen => window.toggle_fullscreen(),
            AppCommand::Tab(tab) => self.run_tab_command(tab, window, cx),
            AppCommand::History(step) => self.run_history_step(step, window, cx),
            AppCommand::Pane(pane) => self.run_pane_command(pane, window, cx),
        }
        cx.notify();
    }

    fn run_tab_command(&mut self, tab: TabCommand, window: &mut Window, cx: &mut Context<Self>) {
        match tab {
            TabCommand::New => self.new_tab(window, cx),
            TabCommand::Close => self.close_tab(self.tabs.front_index(), window, cx),
        }
    }

    fn run_history_step(&mut self, step: HistoryStep, window: &mut Window, cx: &mut Context<Self>) {
        let left = self.place();
        match step {
            HistoryStep::Back => self.tabs.front_mut().back(),
            HistoryStep::Forward => self.tabs.front_mut().forward(),
        }
        self.finish_navigation(left, window, cx);
    }

    fn run_pane_command(&mut self, pane: PaneCommand, window: &mut Window, cx: &mut Context<Self>) {
        match pane {
            PaneCommand::Sidebar => self.toggle_sidebar(cx),
            PaneCommand::Terminal => self.toggle_terminal(window, cx),
            PaneCommand::Details => self.toggle_card(),
            PaneCommand::Code => self.show_tab(PanelTab::Files),
            PaneCommand::Changes => self.show_tab(PanelTab::Changes),
        }
    }
}

impl Focusable for Shell {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_panes_folder(window, cx);
        self.settle_side_box(window, cx);
        self.panes.panel.keep_to(self.thread_plan());
        self.show_message_hints(window, cx);
        self.settle_question_box(window, cx);
        self.sync_pickers(cx);
        self.sync_pulls_in_tabs(cx);
        self.watch_git(cx);
        self.watch_branch_pull(cx);
        let backdrop = self.backdrop(window);
        self.sync_blocks(cx);
        self.sync_live_lines(backdrop.behind_chat(), cx);
        self.sync_test_rows(backdrop.behind_chat(), cx);
        self.sync_review_menu(cx);
        self.sync_helpers(backdrop.behind_chat(), window, cx);
        let sidebar_progress = self.sidebar.progress(window);
        let layout = self.lay_out_panes(window, cx);
        let content = div()
            .relative()
            .size_full()
            .child(theme::drawn_over(backdrop.behind_chat(), || {
                self.content(layout.left_inset, window, cx)
            }))
            .with_animation(
                SharedString::from(format!(
                    "screen-{}-{:?}",
                    self.tabs.front_index(),
                    self.place()
                )),
                motion::appear(motion::SCREEN_ENTER_DURATION),
                |screen, progress| {
                    screen
                        .opacity(progress)
                        .top(px(motion::SCREEN_ENTER_OFFSET_Y * (1. - progress)))
                },
            )
            .into_any_element();
        let content = self.wrap_with_panes(content, &layout, window, cx);
        let overlay = match &self.overlay {
            Overlay::Palette(palette) => Some(
                command_palette::render(
                    palette,
                    &self.filtered_commands(cx),
                    Self::callback(cx, Self::execute_command),
                    Self::action(cx, Self::close_palette),
                )
                .into_any_element(),
            ),
            Overlay::Pictures(viewer) => Some(viewer::viewer(
                viewer,
                window.viewport_size(),
                &Self::callback(cx, Self::handle_viewer_action),
            )),
            Overlay::None | Overlay::ThreadMenu(_) | Overlay::Renaming(..) => None,
        };
        let sidebar_width = self.sidebar_width(window);
        let root = div()
            .id("shell")
            .key_context("Kratos")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::window_tint())
            .text_color(theme::text())
            .font_family(theme::UI_FONT)
            .text_size(px(14.))
            .on_action(cx.listener(|shell, _: &keys::BackToTyping, window, cx| {
                if matches!(shell.place(), Place::Home | Place::Thread(_)) {
                    shell.active_input().focus_handle(cx).focus(window, cx);
                }
            }))
            .capture_action(cx.listener(|shell, _: &gpui_base::input::Copy, _, cx| {
                if shell.copy_selection(cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|shell, _: &keys::CopySelection, _, cx| {
                shell.copy_selection(cx);
            }))
            .on_action(|_: &keys::FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &keys::FocusPrevious, window, cx| window.focus_prev(cx))
            .on_key_down(cx.listener(|shell, event: &KeyDownEvent, window, cx| {
                shell.on_key(event, window, cx)
            }))
            .on_mouse_move(cx.listener(|shell, event: &MouseMoveEvent, window, cx| {
                if !matches!(shell.panes.drag, DragState::Idle) {
                    shell.resize_pane(event.position, window);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|shell, _: &MouseUpEvent, _, cx| {
                    if !matches!(shell.panes.drag, DragState::Idle) {
                        shell.panes.drag = DragState::Idle;
                        shell.schedule_save(cx);
                    }
                }),
            );
        let flying = self.blocks.read(cx).is_becoming_icon();
        bind_commands(root, cx)
            .child(title_bar(self.title_bar_props(window, cx)))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(sidebar_progress > 0., |row| {
                        row.child(
                            div()
                                .w(px(sidebar_width * sidebar_progress))
                                .flex_none()
                                .flex()
                                .overflow_hidden()
                                .opacity(sidebar_progress)
                                .child(
                                    div()
                                        .ml(px(-sidebar_width * (1. - sidebar_progress)))
                                        .flex()
                                        .child(self.render_sidebar(sidebar_width, cx)),
                                ),
                        )
                    })
                    .child(main_panel(
                        backdrop,
                        window.viewport_size(),
                        (sidebar_width, sidebar_progress),
                        content,
                    ))
                    .when(sidebar_progress >= 1., |row| {
                        row.child(self.sidebar_edge(sidebar_width, cx))
                    }),
            )
            .when(self.has_room_for_updates(window), |shell| {
                shell.child(
                    div()
                        .debug_selector(|| "updates".to_owned())
                        .absolute()
                        .top(px(title_bar::HEIGHT + 10.))
                        .right(px(FRAME_MARGIN + 10. + self.panes.covered_right))
                        .child(self.updates.clone()),
                )
            })
            .when(flying, |shell| {
                shell.child(div().absolute().inset_0().child(self.blocks.clone()))
            })
            .children(overlay)
    }
}

fn bind_commands(
    mut el: gpui::Stateful<gpui::Div>,
    cx: &Context<Shell>,
) -> gpui::Stateful<gpui::Div> {
    macro_rules! on_cmd {
        ($action:ty, $cmd:expr) => {
            el = el.on_action(cx.listener(|shell, _: &$action, window, cx| {
                shell.run_command($cmd, window, cx);
            }));
        };
    }
    on_cmd!(keys::BiggerText, AppCommand::TextSize(SizeStep::Bigger));
    on_cmd!(keys::SmallerText, AppCommand::TextSize(SizeStep::Smaller));
    on_cmd!(keys::NewThread, AppCommand::NewThread);
    on_cmd!(keys::NewTab, AppCommand::Tab(TabCommand::New));
    on_cmd!(keys::CloseTab, AppCommand::Tab(TabCommand::Close));
    on_cmd!(keys::FindInThread, AppCommand::Find);
    on_cmd!(keys::OpenPalette, AppCommand::OpenPalette);
    on_cmd!(keys::ToggleSidebar, AppCommand::Pane(PaneCommand::Sidebar));
    on_cmd!(
        keys::ToggleTerminal,
        AppCommand::Pane(PaneCommand::Terminal)
    );
    on_cmd!(keys::ToggleDetails, AppCommand::Pane(PaneCommand::Details));
    on_cmd!(keys::ViewChanges, AppCommand::Pane(PaneCommand::Changes));
    on_cmd!(keys::GoBack, AppCommand::History(HistoryStep::Back));
    on_cmd!(keys::GoForward, AppCommand::History(HistoryStep::Forward));
    on_cmd!(keys::OpenSettings, AppCommand::Settings);
    on_cmd!(keys::ToggleFullscreen, AppCommand::Fullscreen);
    el
}

fn main_panel(
    backdrop: Backdrop,
    viewport: Size<Pixels>,
    (sidebar_width, sidebar_progress): (f32, f32),
    content: AnyElement,
) -> impl IntoElement {
    let left = sidebar_width * sidebar_progress + FRAME_MARGIN * (1. - sidebar_progress);
    let over_window = |picture: AnyElement| {
        div()
            .absolute()
            .left(px(-left))
            .top(px(-title_bar::HEIGHT))
            .w(viewport.width)
            .h(viewport.height)
            .child(picture)
    };
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .ml(px(FRAME_MARGIN * (1. - sidebar_progress)))
        .mr(px(FRAME_MARGIN))
        .mb(px(FRAME_MARGIN))
        .rounded(px(PANEL_RADIUS))
        .border_1()
        .border_color(theme::ink(0.07))
        .overflow_hidden()
        .map(|panel| match backdrop {
            Backdrop::Glass => panel.bg(theme::glass()),
            Backdrop::Home(layer) => panel.child(over_window(layer.render().into_any_element())),
            Backdrop::Chat(picture) => {
                panel.child(over_window(picture.render().into_any_element()))
            }
        })
        .child(div().absolute().size_full().child(content))
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::settings_page::{Change, WallpaperChange};

    #[gpui::test]
    fn clicking_no_project_clears_the_project_without_crashing(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().to_path_buf();
        let (shell, cx) = cx.add_window_view(|window, cx| {
            Shell::new(
                Chosen::None,
                project.clone(),
                (Saved::default(), None),
                window,
                cx,
            )
        });
        cx.run_until_parked();
        let trigger = cx
            .debug_bounds("env-folder")
            .expect("project folder selector is drawn");
        cx.simulate_click(trigger.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        let no_project = cx
            .debug_bounds("env-no-project")
            .expect("No project choice is drawn");
        cx.simulate_click(no_project.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(
            shell.read_with(cx, |shell, cx| shell
                .environment
                .read(cx)
                .folder()
                .is_none()),
            "project cleared"
        );
    }

    #[gpui::test]
    fn removing_wallpaper_saves_before_the_debounce_timer_fires(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let dir = tempfile::tempdir().unwrap();
        let settings_path = dir.path().join("app-settings.json");
        let initial = Saved {
            wallpaper: Some(PathBuf::from("pictures/old.jpg")),
            ..Saved::default()
        };
        crate::saved::store(&settings_path, &initial).unwrap();
        let (shell, cx) = cx.add_window_view(|window, cx| {
            Shell::new(
                initial
                    .wallpaper
                    .clone()
                    .map_or(Chosen::None, Chosen::Missing),
                PathBuf::new(),
                (initial.clone(), Some(settings_path.clone())),
                window,
                cx,
            )
        });
        shell.update_in(cx, |shell, window, cx| {
            shell.handle_settings_change(Change::Wallpaper(WallpaperChange::Remove), window, cx);
        });
        let loaded = crate::saved::load(&settings_path);
        assert_eq!(
            loaded.wallpaper, None,
            "wallpaper change must persist immediately even if the window closes right away"
        );
    }

    #[gpui::test]
    fn save_now_flushes_a_pending_debounced_save(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let dir = tempfile::tempdir().unwrap();
        let settings_path = dir.path().join("app-settings.json");
        let initial = Saved::default();
        crate::saved::store(&settings_path, &initial).unwrap();
        let (shell, cx) = cx.add_window_view(|window, cx| {
            Shell::new(
                Chosen::None,
                PathBuf::new(),
                (initial.clone(), Some(settings_path.clone())),
                window,
                cx,
            )
        });
        shell.update_in(cx, |shell, _, cx| {
            shell.defaults.plan = !initial.defaults.plan;
            shell.schedule_save(cx);
            shell.save_now(cx);
        });
        let loaded = crate::saved::load(&settings_path);
        assert_eq!(loaded.defaults.plan, !initial.defaults.plan);
    }
    fn shell_saving_in<'a>(
        home: &std::path::Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Shell>, &'a mut gpui::VisualTestContext) {
        cx.update(gpui_base::init);
        cx.executor().allow_parking();
        let settings = home.join("app-settings.json");
        cx.add_window_view(|window, cx| {
            Shell::new(
                Chosen::None,
                PathBuf::new(),
                (Saved::default(), Some(settings)),
                window,
                cx,
            )
        })
    }

    fn picture(folder: &std::path::Path, name: &str) -> PathBuf {
        let path = folder.join(name);
        image::RgbaImage::new(2, 2).save(&path).unwrap();
        path
    }

    #[gpui::test]
    fn the_picture_picked_last_is_the_wallpaper(cx: &mut TestAppContext) {
        let (home, pictures) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (shell, cx) = shell_saving_in(home.path(), cx);
        for round in 0..8 {
            let last = format!("last-{round}.png");
            shell.update_in(cx, |shell, window, cx| {
                shell.navigate_to(Place::PullRequests, window, cx);
                shell.load_wallpaper(picture(pictures.path(), "first.png"), cx);
                shell.load_wallpaper(picture(pictures.path(), &last), cx);
            });
            cx.run_until_parked();
            let kept = home.path().join("wallpaper").join(&last);
            shell.read_with(cx, |shell, _| {
                assert_eq!(shell.wallpaper.path(), Some(kept.as_path()));
            });
            assert!(kept.exists());
        }
    }

    #[gpui::test]
    fn a_wallpaper_is_copied_before_the_window_takes_it(cx: &mut TestAppContext) {
        let (home, pictures) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (shell, cx) = shell_saving_in(home.path(), cx);
        cx.run_until_parked();
        let folder = home.path().join("wallpaper");
        shell.update(cx, |shell, cx| {
            shell.load_wallpaper(picture(pictures.path(), "dunes.png"), cx);
        });
        let mut was_copied_first = false;
        while cx.executor().tick() {
            let is_copied =
                std::fs::read_dir(&folder).is_ok_and(|mut files| files.next().is_some());
            let is_shown = shell.read_with(cx, |shell, _| shell.wallpaper.path().is_some());
            was_copied_first |= is_copied && !is_shown;
        }
        assert!(was_copied_first);
        shell.read_with(cx, |shell, _| {
            assert_eq!(
                shell.wallpaper.path(),
                Some(folder.join("dunes.png").as_path())
            );
        });
    }

    #[gpui::test]
    fn a_wallpaper_removed_while_it_loads_stays_away(cx: &mut TestAppContext) {
        let (home, pictures) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (shell, cx) = shell_saving_in(home.path(), cx);
        shell.update_in(cx, |shell, window, cx| {
            shell.load_wallpaper(picture(pictures.path(), "first.png"), cx);
            shell.handle_settings_change(Change::Wallpaper(WallpaperChange::Remove), window, cx);
        });
        cx.run_until_parked();
        shell.read_with(cx, |shell, _| assert_eq!(shell.wallpaper.path(), None));
    }
}
