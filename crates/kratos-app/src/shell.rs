use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    rc::Rc,
    time::SystemTime,
};

mod approving;
mod asking;
mod attaching;
#[cfg(test)]
mod checking_off;
mod conversation;
mod editing;
mod engine_connection;
mod engine_watch;
mod finding;
mod git_link;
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
mod palette;
mod panes;
mod pull_requests;
mod queueing;
mod recalling;
#[cfg(test)]
mod selecting;
mod settings;
mod stopping;
mod text_sizing;
mod viewing;

use chrono::Local;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnimationExt as _, AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Render, SharedString, Size, StatefulInteractiveElement as _,
    StyleRefinement, Styled, Subscription, Task, Window, div, px,
};
use gpui_base::input::TextareaState;
use kratos_protocol::ApprovalId;

use self::{
    asking::QuestionBox,
    conversation::composer_input,
    engine_connection::EngineConnection,
    mentioning::Mentions,
    new_thread::NewThread,
    panes::{DragState, FRAME_MARGIN, PaneState, panel_origin, panel_size},
    pull_requests::PullRequests,
    settings::{AppearanceState, Persistence, map_window_appearance},
};
use crate::{
    access::{AccessPicker, Pick},
    alert::{AlertWords, alert_row},
    antigravity_models,
    appearance::ThemeSettings,
    assets::Icon,
    block_row::BlockRow,
    code::CodeStyle,
    composer::{self, AboveReply, PromptSlot, reply_composer},
    environment::{Environment, EnvironmentEvent},
    home::home,
    keys::{self, AppCommand, HistoryStep, PaneCommand, TabCommand},
    live_line::{LiveLine, LoopOver},
    markdown::{InlineCode, Scope},
    motion,
    palette::{self as command_palette, Palette},
    picker::{ChipPlace, ModelPicker, PickerEvent},
    provider::Provider,
    pulls_page::{OpenPull, PullsPage},
    saved::{Look, Saved, WindowPlace},
    settings_page::{Settings, settings_page},
    side_panel::PanelTab,
    sidebar,
    tabs::Tabs,
    text_size::{self, SizeStep, scaled},
    theme, theme_catalog,
    thread_list::ThreadList,
    thread_view::{Jumps, thread},
    threads::{Place, Thread, ThreadDefaults, ThreadId},
    title_bar::{self, title_bar},
    tool_rules::ToolRuleList,
    tree::FileTree,
    ui::{self, WindowAction},
    updates::UpdateBanner,
    usage::{self, Limit, Outage},
    usage_alerts::{ClosedAlerts, nearly_out, nearly_out_title},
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
    Copied { key: SharedString, _clear: Task<()> },
}

impl CopyFeedback {
    fn key(&self) -> Option<&SharedString> {
        match self {
            Self::None => None,
            Self::Copied { key, .. } => Some(key),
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
    question_box: QuestionBox,
    closed_alerts: ClosedAlerts,
    updates: Entity<UpdateBanner>,
    engine: EngineConnection,
    tree: FileTree,
    pulls: PullRequests,
    panes: PaneState,
    code_style: CodeStyle,
    sidebar_scroll: motion::Glide,
    defaults: ThreadDefaults,
    tool_rules: ToolRuleList,
    tool_name: Entity<TextareaState>,
    appearance: AppearanceState,
    picker: Entity<ModelPicker>,
    access_picker: Entity<AccessPicker>,
    blocks: Entity<BlockRow>,
    live_line: Entity<LiveLine>,
    environment: Entity<Environment>,
    find: finding::Find,
    copied: CopyFeedback,
    project_files: ProjectFiles,
    mentions: Mentions,
    recall: recalling::Recall,
    folded_sections: Vec<sidebar::Section>,
    overlay: Overlay,
    focus: FocusHandle,
    sidebar_motion: motion::Presence,
    window_place: WindowPlace,
    looks: BTreeMap<String, Look>,
    persistence: Option<Persistence>,
    _intercept: Subscription,
    _appearance_watch: Subscription,
}

enum Alert {
    OnlyWorksInAChat { command: &'static str },
    UsedUp { provider: Provider, reason: String },
    NearlyOut { provider: Provider, limit: Limit },
}

impl Shell {
    pub(super) fn alert_on_new_thread(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let provider = self.defaults.model.subscription;
        let kept = self.new_thread.kept_command(cx);
        kept.map(|command| Alert::OnlyWorksInAChat { command })
            .or_else(|| plan_used_up(provider, cx))
            .or_else(|| self.nearly_out(provider, cx))
            .map(|alert| show(alert, cx))
    }

    fn nearly_out(&self, provider: Provider, cx: &Context<Self>) -> Option<Alert> {
        let subscription = usage::subscription(provider, cx)?;
        let limit = nearly_out(&subscription, &self.closed_alerts, SystemTime::now())?;
        Some(Alert::NearlyOut {
            provider,
            limit: limit.clone(),
        })
    }

    fn choose_a_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.update(cx, |picker, cx| picker.open(window, cx));
    }
}

fn plan_used_up(provider: Provider, cx: &Context<Shell>) -> Option<Alert> {
    let outage = usage::subscription(provider, cx)?.outage(SystemTime::now())?;
    Some(Alert::UsedUp {
        provider,
        reason: outage.resets(&Local::now()),
    })
}

fn show(alert: Alert, cx: &Context<Shell>) -> AnyElement {
    match alert {
        Alert::OnlyWorksInAChat { command } => {
            let reason = SharedString::from("Send a message first.");
            let words = AlertWords {
                title: format!("/{command} works once the chat has started").into(),
                reason: reason.clone(),
                in_full: reason,
            };
            alert_row(Icon::ALERT.render(14., theme::text_muted()), words, None)
        }
        Alert::UsedUp { provider, reason } => {
            let title = format!("{} limit reached", provider.name());
            about_usage(provider, title, reason, [choose_button(cx)])
        }
        Alert::NearlyOut { provider, limit } => {
            let title = nearly_out_title(provider, &limit);
            let reason = Outage {
                resets_at: limit.resets_at,
            }
            .resets(&Local::now());
            let close = ui::icon_button("close-alert", 26., 7.)
                .debug_selector(|| "close-alert".to_owned())
                .tooltip(ui::hint("Hide until this limit resets"))
                .on_click(cx.listener(move |shell, _, _, cx| {
                    shell.closed_alerts.close(provider, &limit);
                    shell.save_immediately(cx);
                    cx.notify();
                }))
                .child(Icon::X.render(11., theme::text_muted()))
                .into_any_element();
            about_usage(provider, title, reason, [choose_button(cx), close])
        }
    }
}

fn about_usage<const BUTTONS: usize>(
    provider: Provider,
    title: String,
    reason: String,
    buttons: [AnyElement; BUTTONS],
) -> AnyElement {
    let reason = SharedString::from(reason);
    let words = AlertWords {
        title: title.into(),
        reason: reason.clone(),
        in_full: reason,
    };
    alert_row(provider.logo(14.), words, buttons)
}

fn choose_button(cx: &Context<Shell>) -> AnyElement {
    ui::quiet_button("choose-a-model", "Choose a model")
        .debug_selector(|| "choose-a-model".to_owned())
        .on_click(cx.listener(|shell, _, window, cx| shell.choose_a_model(window, cx)))
        .into_any_element()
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
        let live_line = cx.new(LiveLine::new);
        cx.subscribe(&live_line, |_, _, _: &LoopOver, cx| cx.notify())
            .detach();
        let icon_feet = live_line.read(cx).icon_feet();
        let blocks = cx.new(|_| BlockRow::new(icon_feet));
        let mut shell = Self {
            wallpaper: WallpaperState::new(wallpaper, saved.wallpaper_settings),
            threads: ThreadList::default(),
            tabs: Tabs::new(Place::Home),
            new_thread: NewThread::new(message),
            reply,
            folded_approvals: HashSet::new(),
            question_box: QuestionBox::new(window, cx),
            closed_alerts: saved.closed_alerts.clone(),
            updates: cx.new(UpdateBanner::new),
            engine: EngineConnection::new(),
            tree: FileTree::new(project.clone()),
            pulls: PullRequests::new(pulls),
            panes,
            code_style,
            sidebar_scroll: motion::Glide::new(),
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
            appearance,
            picker,
            access_picker,
            blocks,
            live_line,
            environment,
            find: finding::Find::Closed,
            copied: CopyFeedback::None,
            project_files: ProjectFiles::Unloaded,
            mentions: Mentions::new(),
            recall: recalling::Recall::Nothing,
            folded_sections: Vec::new(),
            overlay: Overlay::None,
            focus: cx.focus_handle(),
            sidebar_motion: motion::Presence::new(saved.layout.sidebar_open),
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

    pub(super) fn sidebar_open(&self) -> bool {
        self.sidebar_motion.is_visible()
    }

    pub(super) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        let open = !self.sidebar_open();
        self.sidebar_motion.set_visible(open);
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

    pub(super) fn input_of(&self, _id: ThreadId) -> &Entity<TextareaState> {
        &self.reply
    }

    pub(super) fn keep_draft_of(&mut self, id: ThreadId, cx: &Context<Self>) {
        let text = self.input_of(id).read(cx).value();
        if let Some(thread) = self.thread_mut(id) {
            thread.draft.text = text;
        }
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

    fn backdrop(&mut self, window: &mut Window) -> Backdrop {
        let left = self.sidebar_open();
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
                let on_action = Self::callback2(cx, Self::handle_entry_action);
                let scope = self.scope_of(current, &on_action);
                let composer = theme::on_card(|| {
                    reply_composer(
                        &self.reply,
                        self.composer_controls(window, cx),
                        AboveReply {
                            prompt: self.prompt_slot(current, window, cx),
                            banner: self.thread_banner(current, cx),
                        },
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

    fn prompt_slot(&self, thread: &Thread, window: &Window, cx: &Context<Self>) -> PromptSlot {
        let ask = self
            .approval_at_composer(thread.id, cx)
            .or_else(|| self.question_at_composer(thread.id, window, cx));
        match ask {
            Some(ask) => PromptSlot::Request(ask),
            None if self.live_line.read(cx).is_shown() => {
                PromptSlot::WorkingLine(self.live_line.clone().into_any_element())
            }
            None => PromptSlot::Empty,
        }
    }

    fn scope_of<'a>(&'a self, thread: &'a Thread, act: &'a crate::agent::OnAct) -> Scope<'a> {
        Scope {
            style: &self.code_style,
            act,
            copied: self.copied.key(),
            code: InlineCode::Tinted,
            text_size: scaled(crate::markdown::TEXT_SIZE),
            files: &self.panes.file_links,
            thread: crate::approval_box::ThreadRules {
                folder: &self.panes.folder,
                access: thread.defaults.access,
                agent: thread.defaults.model.subscription,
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

    fn thread_banner(&self, current: &Thread, cx: &Context<Self>) -> Option<AnyElement> {
        self.composer_banner(current, cx).or_else(|| {
            let provider = current.defaults.model.subscription;
            (!current.is_busy())
                .then(|| plan_used_up(provider, cx))
                .flatten()
                .or_else(|| self.nearly_out(provider, cx))
                .map(|alert| show(alert, cx))
        })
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
        self.sync_after_navigation(left, window, cx);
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
        self.show_message_hints(window, cx);
        self.settle_question_box(window, cx);
        self.sync_pickers(cx);
        self.sync_pulls_in_tabs(cx);
        self.watch_git(cx);
        self.watch_branch_pull(cx);
        let backdrop = self.backdrop(window);
        self.sync_blocks(cx);
        let thread = self.current();
        let step = thread.and_then(|thread| thread.live_step(&self.panes.folder));
        let color = thread.map_or_else(theme::text, |chat| {
            self.appearance.agent_colors.rgb(chat.defaults.model.maker)
        });
        let chat = thread.map(|thread| thread.id);
        let is_asking = thread.is_some_and(|thread| self.asks_at_composer(thread));
        self.live_line.update(cx, |line, cx| {
            line.show(chat, step, (color, backdrop.behind_chat()), cx);
            if is_asking {
                line.close_checklist(cx);
            }
        });
        let sidebar_progress = self.sidebar_motion.progress(window);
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
        let content = self.wrap_with_panes(content, &layout, cx);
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
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(sidebar_progress > 0., |row| {
                        row.child(
                            div()
                                .w(px(sidebar::WIDTH * sidebar_progress))
                                .flex_none()
                                .flex()
                                .overflow_hidden()
                                .opacity(sidebar_progress)
                                .child(
                                    div()
                                        .ml(px(-sidebar::WIDTH * (1. - sidebar_progress)))
                                        .flex()
                                        .child(self.render_sidebar(cx)),
                                ),
                        )
                    })
                    .child(main_panel(
                        backdrop,
                        window.viewport_size(),
                        sidebar_progress,
                        content,
                    )),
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
    sidebar_progress: f32,
    content: AnyElement,
) -> impl IntoElement {
    let left = sidebar::WIDTH * sidebar_progress + FRAME_MARGIN * (1. - sidebar_progress);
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
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use kratos_protocol::UsageReport;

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

    fn click(name: &'static str, cx: &mut VisualTestContext) {
        let place = cx
            .debug_bounds(name)
            .unwrap_or_else(|| panic!("{name} is drawn"));
        cx.simulate_click(place.center(), Modifiers::none());
        cx.run_until_parked();
    }

    fn is_drawn(name: &'static str, cx: &mut VisualTestContext) -> bool {
        cx.debug_bounds(name).is_some()
    }

    fn report(used: i32, state: &str) -> UsageReport {
        serde_json::from_value(serde_json::json!({ "accounts": [
            { "provider": "claude", "account": null, "plan": "max", "allowance": { "state": state },
              "buckets": [{ "limitId": "unified", "name": null, "reached": null, "secondary": null,
                "primary": { "usedPercent": used, "windowMinutes": 300, "resetsAt": null } }],
              "readAt": "2026-12-12T20:50:11.831Z" }
        ]}))
        .expect("a usage report")
    }

    fn use_up(shell: &Entity<Shell>, used: i32, state: &str, cx: &mut VisualTestContext) {
        let report = report(used, state);
        shell.update(cx, |shell, cx| {
            shell.show_usage(usage::subscriptions(&report), cx);
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_used_up_plan_opens_the_model_menu_and_leaves_with_another_company(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (shell, cx) = shell_saving_in(dir.path(), cx);
        use_up(&shell, 100, "blocked", cx);
        assert!(!is_drawn("close-alert", cx), "it still stops the work");
        click("choose-a-model", cx);
        assert!(is_drawn("models", cx));
        shell.update(cx, |shell, cx| {
            let other = Provider::OpenAi.default_model();
            shell.apply_model_choice(crate::picker::Choice::Model(other), cx);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(!is_drawn("alert", cx));
    }

    #[gpui::test]
    fn a_nearly_used_up_plan_warns_once(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (shell, cx) = shell_saving_in(dir.path(), cx);
        use_up(&shell, 89, "allowed", cx);
        assert!(!is_drawn("alert", cx));
        use_up(&shell, 90, "allowed", cx);
        click("close-alert", cx);
        assert!(!is_drawn("alert", cx));
        use_up(&shell, 95, "allowed", cx);
        assert!(!is_drawn("alert", cx));
        use_up(&shell, 5, "allowed", cx);
        use_up(&shell, 93, "allowed", cx);
        assert!(is_drawn("alert", cx), "the limit has reset since");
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
