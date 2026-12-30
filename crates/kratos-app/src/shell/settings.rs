use std::{
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use gpui::{
    App, AppContext, Context, Entity, Keystroke, PathPromptOptions, ScrollHandle, Window,
    WindowAppearance,
};
use gpui_base::input::{InputEvent, TextareaState};
use kratos_protocol::HelperModel;

use super::{Shell, helper_picking, project_settings};
use crate::{
    advisor_settings::AdvisorChoices,
    appearance,
    deleted::DeletedChats,
    desktop,
    effort::{self, Colors, Slot},
    keys::{self, ShortcutId},
    motion::Glide,
    projects::Projects,
    reviewer_settings::ReviewerSettings,
    saved::{self, ComposerQuota, Layout, Saved},
    settings_page::{
        Change, Recording, Section, SettingsState, ShortcutChange, ThemeChange, WallpaperChange,
    },
    text_size::TextSize,
    theme,
    theme_catalog::{self, Theme, ThemeChoice},
    tool_rules::{ToolRuleChange, ToolRuleList},
    ui,
    wallpaper::{self, OwnCopy},
};

#[derive(Clone, Copy)]
pub(super) enum PathPick {
    Files,
    File,
    Directory,
}

#[derive(Default)]
enum SaveState {
    #[default]
    Clean,
    Dirty,
    Scheduled {
        _task: gpui::Task<()>,
    },
}

pub(super) struct Persistence {
    pub(super) path: PathBuf,
    generation: u64,
    state: SaveState,
}

impl Persistence {
    pub(super) fn new(path: PathBuf) -> Self {
        Self {
            path,
            generation: 0,
            state: SaveState::Clean,
        }
    }
}

pub(super) struct AppearanceState {
    pub(super) effort_colors: Colors,
    pub(super) color_slot: Slot,
    pub(super) color_hex: Entity<TextareaState>,
    pub(super) theme_list_scroll: ScrollHandle,
    pub(super) theme_menu_open: bool,
    pub(super) themes: Rc<Vec<Theme>>,
    pub(super) theme_choice: ThemeChoice,
    pub(super) system_appearance: theme::Appearance,
    pub(super) text_size: TextSize,
    pub(super) composer_quota: ComposerQuota,
}

impl AppearanceState {
    pub(super) fn new(saved: &Saved, window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let color_hex = hex_input(
            "Hex, like 61AFEF",
            saved.colors.get(Slot::Level(0)),
            window,
            cx,
            |shell, color| {
                shell
                    .appearance
                    .effort_colors
                    .set(shell.appearance.color_slot, color);
            },
        );
        Self {
            effort_colors: saved.colors,
            color_slot: Slot::Level(0),
            color_hex,
            theme_list_scroll: ScrollHandle::new(),
            theme_menu_open: false,
            themes: Rc::new(theme_catalog::all()),
            theme_choice: saved.theme.clone(),
            text_size: saved.text_size,
            composer_quota: saved.composer_quota,
            system_appearance: map_window_appearance(window.appearance()),
        }
    }

    pub(super) fn selected_theme(&self) -> &Theme {
        let appearance = self.showing();
        theme_catalog::find(&self.themes, self.theme_choice.name(appearance), appearance)
    }

    pub(super) fn showing(&self) -> theme::Appearance {
        self.theme_choice.appearance(self.system_appearance)
    }
}

impl SettingsState {
    pub(super) fn new(saved: &Saved, window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let example = "Exact name, like mcp__github__create_issue";
        saved.shortcuts.bind(cx);
        Self {
            shortcuts: saved.shortcuts.clone(),
            recording: None,
            section: Section::default(),
            scroll: Glide::new(),
            tool_rules: ToolRuleList::NotRead,
            tool_name: cx.new(|cx| ui::textarea((1, 1), example, window, cx)),
            helpers: helper_picking::helper_settings(window, cx),
            reviewer: ReviewerSettings::default(),
            advisor: AdvisorChoices::default(),
            deleted_chats: DeletedChats::default(),
            projects: Projects::default(),
            test_command: project_settings::command_input(window, cx),
        }
    }
}

fn hex_input(
    placeholder: &'static str,
    initial: u32,
    window: &mut Window,
    cx: &mut Context<Shell>,
    on_color: impl Fn(&mut Shell, u32) + 'static,
) -> Entity<TextareaState> {
    let input = cx.new(|cx| {
        let mut state = ui::textarea((1, 1), placeholder, window, cx);
        state.set_value(format!("{initial:06X}"), window, cx);
        state
    });
    cx.subscribe(&input, move |shell, input, event: &InputEvent, cx| {
        if !matches!(event, InputEvent::Change) {
            return;
        }
        if let Some(color) = effort::parse_hex(&input.read(cx).value()) {
            on_color(shell, color);
            shell.schedule_save(cx);
            cx.notify();
        }
    })
    .detach();
    input
}

impl Shell {
    pub(super) fn pick_paths(
        &self,
        prompt: &'static str,
        kind: PathPick,
        cx: &mut Context<Self>,
        on_pick: impl FnOnce(&mut Self, Vec<PathBuf>, &mut Context<Self>) + 'static,
    ) {
        let (files, directories, multiple) = match kind {
            PathPick::Files => (true, false, true),
            PathPick::File => (true, false, false),
            PathPick::Directory => (false, true, false),
        };
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files,
            directories,
            multiple,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |shell, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            shell.update(cx, |shell, cx| on_pick(shell, paths, cx)).ok();
        })
        .detach();
    }

    pub(super) fn set_project(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.environment
            .update(cx, |environment, cx| environment.set_folder(folder, cx));
    }

    pub(super) fn follow_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_thread.stop_waiting();
        self.sync_panes_folder(window, cx);
        cx.notify();
    }

    pub(super) fn choose_folder(&mut self, cx: &mut Context<Self>) {
        self.pick_paths(
            "Open folder",
            PathPick::Directory,
            cx,
            |shell, mut paths, cx| {
                if let Some(folder) = paths.pop() {
                    shell.set_project(folder, cx);
                }
            },
        );
    }

    fn choose_wallpaper(&self, cx: &mut Context<Self>) {
        self.pick_paths(
            "Choose picture",
            PathPick::File,
            cx,
            |shell, mut paths, cx| {
                if let Some(path) = paths.pop() {
                    shell.load_wallpaper(path, cx);
                }
            },
        );
    }

    pub(super) fn load_wallpaper(&mut self, picked: PathBuf, cx: &mut Context<Self>) {
        let persistence = self.persistence.as_ref();
        let home = persistence.and_then(|persistence| persistence.path.parent());
        let folder = home.map(|home| home.join("wallpaper"));
        let loading = cx.spawn(async move |shell, cx| {
            let path = picked.clone();
            let loaded = cx
                .background_spawn(async move {
                    let image = wallpaper::load(&path)?;
                    let copy = folder.map(|folder| wallpaper::copy_in(&path, &folder));
                    image::ImageResult::Ok((image, copy))
                })
                .await;
            shell
                .update(cx, |shell, cx| {
                    let Ok((image, copy)) = loaded else {
                        shell.wallpaper.stop_waiting();
                        return;
                    };
                    let kept = copy.map(|copy| copy.and_then(OwnCopy::keep));
                    let path = match kept {
                        Some(Ok(kept)) => kept,
                        Some(Err(error)) => {
                            eprintln!("kratos: wallpaper not copied: {error}");
                            picked
                        }
                        None => picked,
                    };
                    shell.wallpaper.set_image(image, path);
                    shell.save_immediately(cx);
                    cx.notify();
                })
                .ok();
        });
        self.wallpaper.wait_for(loading);
    }

    pub(super) fn handle_settings_change(
        &mut self,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Change::BringBack(row) = change {
            self.bring_back(row, window, cx);
        } else if let Change::Section(section) = change {
            self.show_section(section);
            if section == Section::Projects {
                self.load_projects(window, cx);
            }
        } else if let Change::Shortcut(change) = change {
            self.change_shortcut(change, cx);
        } else if let Change::Reviewer(change) = change {
            self.handle_reviewer_change(change, cx);
        } else if let Change::Advisor(change) = change {
            self.handle_advisor_change(change, cx);
        } else if let Change::CodeWriter(code_writer) = change {
            self.save_code_writer(code_writer, cx);
        } else if !self.apply_default_change(change, cx) {
            self.apply_appearance_change(change, window, cx);
        }
        cx.notify();
    }

    pub(super) fn show_section(&mut self, section: Section) {
        self.settings.recording = None;
        self.settings.section = section;
        self.appearance.theme_menu_open = false;
        self.settings.scroll.jump_to(0.);
    }

    fn change_shortcut(&mut self, change: ShortcutChange, cx: &mut Context<Self>) {
        match change {
            ShortcutChange::Record(target) => {
                self.settings.recording = Some(Recording {
                    target,
                    problem: None,
                });
            }
            ShortcutChange::Reset(target) => {
                self.set_shortcut(target, target.default_binding(), cx)
            }
            ShortcutChange::ResetAll => {
                self.settings.shortcuts = keys::Shortcuts::default();
                self.apply_shortcuts(cx);
            }
        }
    }

    pub(super) fn record_shortcut(&mut self, key: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(recording) = &self.settings.recording else {
            return false;
        };
        if key.key == "escape" {
            self.settings.recording = None;
        } else {
            self.set_shortcut(recording.target, &key.unparse(), cx);
        }
        true
    }

    fn set_shortcut(&mut self, target: ShortcutId, binding: &str, cx: &mut Context<Self>) {
        let Some(key) = keys::recordable(binding) else {
            return;
        };
        match self.settings.shortcuts.assign(target, &key) {
            Ok(()) => self.apply_shortcuts(cx),
            Err(other) => {
                self.settings.recording = Some(Recording {
                    target,
                    problem: Some(other),
                })
            }
        }
    }

    fn apply_shortcuts(&mut self, cx: &mut Context<Self>) {
        self.settings.recording = None;
        self.settings.shortcuts.bind(cx);
        self.schedule_save(cx);
    }

    fn apply_default_change(&mut self, change: Change, cx: &mut Context<Self>) -> bool {
        match change {
            Change::Model(model) => self.defaults.set_model(model),
            Change::Effort(effort) => self.defaults.set_effort(effort),
            Change::Access(access) => self.defaults.access = access,
            Change::Plan(enabled) => self.defaults.plan = enabled,
            Change::Notice(switch) => self.notices.switches.toggle(switch),
            Change::Shell(index) => self
                .panes
                .terminal
                .update(cx, |terminal, _| terminal.set_default(index)),
            Change::Wallpaper(wallpaper) => {
                self.handle_wallpaper_change(wallpaper, cx);
                return true;
            }
            Change::Connect(provider) => {
                self.connect
                    .update(cx, |connect, cx| connect.start(provider, cx));
                return true;
            }
            Change::HelperSameAsChat(kind) => {
                self.save_helper_model(kind, HelperModel::SameAsChat, cx);
                return true;
            }
            Change::Palette(_)
            | Change::Shortcut(_)
            | Change::ColorSlot(_)
            | Change::Theme(_)
            | Change::ComposerQuota
            | Change::TextSize(_)
            | Change::ToolRule(_)
            | Change::BringBack(_)
            | Change::Project(_)
            | Change::CodeWriter(_)
            | Change::Reviewer(_)
            | Change::Advisor(_)
            | Change::Section(_) => {
                return false;
            }
        }
        self.schedule_save(cx);
        true
    }

    fn apply_appearance_change(
        &mut self,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match change {
            Change::Palette(index) => {
                self.appearance.effort_colors = effort::PRESETS[index].colors;
                self.sync_slot_hex(window, cx);
                self.schedule_save(cx);
            }
            Change::ColorSlot(slot) => {
                self.appearance.color_slot = slot;
                self.sync_slot_hex(window, cx);
            }
            Change::Theme(change) => self.handle_theme_change(change, window, cx),
            Change::ComposerQuota => {
                self.appearance.composer_quota = match self.appearance.composer_quota {
                    ComposerQuota::Shown => ComposerQuota::Hidden,
                    ComposerQuota::Hidden => ComposerQuota::Shown,
                };
                self.schedule_save(cx);
            }
            Change::TextSize(size) => self.set_text_size(size, window, cx),
            Change::ToolRule(change) => self.handle_tool_rule_change(change, window, cx),
            Change::Project(change) => self.handle_project_change(change, window, cx),
            Change::Model(_)
            | Change::Shortcut(_)
            | Change::Effort(_)
            | Change::Access(_)
            | Change::Plan(_)
            | Change::Shell(_)
            | Change::Connect(_)
            | Change::CodeWriter(_)
            | Change::HelperSameAsChat(_)
            | Change::Reviewer(_)
            | Change::Advisor(_)
            | Change::BringBack(_)
            | Change::Section(_)
            | Change::Notice(_)
            | Change::Wallpaper(_) => {}
        }
    }

    fn handle_tool_rule_change(
        &mut self,
        change: ToolRuleChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = self.settings.tool_name.read(cx).value();
        let Some(request) = self.settings.tool_rules.request(change, &typed) else {
            return;
        };
        if matches!(change, ToolRuleChange::AddTyped(_)) {
            self.settings
                .tool_name
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        self.save_tool_rule(request, cx);
    }

    fn handle_wallpaper_change(&mut self, change: WallpaperChange, cx: &mut Context<Self>) {
        match change {
            WallpaperChange::Choose => self.choose_wallpaper(cx),
            WallpaperChange::Settings(settings) => {
                self.wallpaper.settings = settings;
                self.schedule_save(cx);
            }
            WallpaperChange::Remove => {
                self.remove_wallpaper(cx);
                self.save_immediately(cx);
            }
        }
    }

    fn handle_theme_change(
        &mut self,
        change: ThemeChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match change {
            ThemeChange::Menu(open) => {
                self.appearance.theme_menu_open = open;
                if open {
                    let showing = self.appearance.showing();
                    self.appearance
                        .theme_list_scroll
                        .scroll_to_item(appearance::chosen_line(
                            &self.appearance.themes,
                            &self.appearance.theme_choice,
                            showing,
                        ));
                }
                return;
            }
            ThemeChange::Mode(mode) => self.appearance.theme_choice.mode = mode,
            ThemeChange::Glass(glass) => self.appearance.theme_choice.glass = glass,
            ThemeChange::Theme(index) => {
                self.appearance.theme_menu_open = false;
                self.appearance
                    .theme_choice
                    .choose(&self.appearance.themes[index]);
            }
        }
        self.apply_theme(window, cx);
        self.schedule_save(cx);
    }

    fn sync_slot_hex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hex = format!(
            "{:06X}",
            self.appearance
                .effort_colors
                .get(self.appearance.color_slot)
        );
        self.appearance
            .color_hex
            .update(cx, |state, cx| state.set_value(hex, window, cx));
    }

    fn to_saved_settings(&self, cx: &App) -> Saved {
        let terminal = self.panes.terminal.read(cx);
        Saved {
            defaults: self.defaults,
            colors: self.appearance.effort_colors,
            favorites: self.picker.read(cx).favorites.clone(),
            recent_models: self.picker.read(cx).recent.clone(),
            wallpaper: self.wallpaper.path().map(Path::to_path_buf),
            wallpaper_settings: self.wallpaper.settings,
            shell: terminal
                .shell_names()
                .get(terminal.default_shell())
                .map(|name| (*name).to_owned()),
            theme: self.appearance.theme_choice.clone(),
            text_size: self.appearance.text_size,
            composer_quota: self.appearance.composer_quota,
            shortcuts: self.settings.shortcuts.clone(),
            notices: self.notices.switches.clone(),
            closed_alerts: self.closed_alerts.clone(),
            window: Some(self.window_place),
            looks: self.looks.clone(),
            panel_actions: self.panel_actions.clone(),
            missing_tests_said: self.missing_tests_said.clone(),
            layout: Layout {
                sidebar_open: self.sidebar.is_open(),
                sidebar_width: self.panes.sidebar_width,
                column_width: self.panes.column_width,
                terminal_height: self.panes.terminal_height,
            },
        }
    }

    pub(super) fn read_desktop_shade(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == super::RunMode::Test {
            return;
        }
        cx.spawn_in(window, async move |shell, cx| {
            let shade = cx.background_spawn(async { desktop::shade() }).await;
            shell
                .update_in(cx, |shell, window, cx| {
                    theme::set_desktop(shade);
                    shell.apply_theme(window, cx);
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn save_now(&mut self, cx: &mut Context<Self>) {
        let Some(persistence) = self.persistence.as_mut() else {
            return;
        };
        if matches!(persistence.state, SaveState::Clean) {
            return;
        }
        let path = persistence.path.clone();
        persistence.state = SaveState::Clean;
        let snapshot = self.to_saved_settings(cx);
        if let Err(error) = saved::store(&path, &snapshot) {
            eprintln!("kratos: settings not saved to {}: {error}", path.display());
        }
    }

    pub(super) fn save_immediately(&mut self, cx: &mut Context<Self>) {
        let Some(persistence) = self.persistence.as_mut() else {
            return;
        };
        persistence.generation += 1;
        persistence.state = SaveState::Dirty;
        self.save_now(cx);
    }

    pub(super) fn schedule_save(&mut self, cx: &mut Context<Self>) {
        const SAVE_DEBOUNCE: Duration = Duration::from_millis(400);
        let Some(persistence) = self.persistence.as_mut() else {
            return;
        };
        persistence.generation += 1;
        let generation = persistence.generation;
        let task = cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            shell
                .update(cx, |shell, cx| {
                    if let Some(persistence) = &shell.persistence
                        && persistence.generation == generation
                    {
                        shell.save_now(cx);
                    }
                })
                .ok();
        });
        if let Some(persistence) = self.persistence.as_mut() {
            persistence.state = SaveState::Scheduled { _task: task };
        }
    }
}

pub(super) fn map_window_appearance(appearance: WindowAppearance) -> theme::Appearance {
    match appearance {
        WindowAppearance::Light | WindowAppearance::VibrantLight => theme::Appearance::Light,
        WindowAppearance::Dark | WindowAppearance::VibrantDark => theme::Appearance::Dark,
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext};

    use super::*;
    use crate::{
        shell::long_thread::{open_threads, settle},
        threads::Place,
    };

    #[gpui::test]
    fn switching_between_dark_themes_replaces_the_code_palette(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        shell.update_in(cx, |shell, window, cx| {
            shell.appearance.themes = Rc::new(theme_catalog::built_in());
            shell.appearance.theme_choice = ThemeChoice::default();
            shell.apply_theme(window, cx);
            let before = shell.code_style.palette;
            let index = shell
                .appearance
                .themes
                .iter()
                .position(|theme| theme.name == "Tokyo Night")
                .expect("Tokyo Night");
            let expected = shell.appearance.themes[index].code;
            shell.handle_theme_change(ThemeChange::Theme(index), window, cx);
            assert_eq!(shell.code_style.palette, expected);
            assert_ne!(before.tokens, expected.tokens);
            assert_ne!(before.surface, expected.surface);
        });
    }

    #[gpui::test]
    fn appearance_switch_changes_the_saved_composer_quota(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2]);
        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(Place::Settings, window, cx);
            shell.show_section(Section::Appearance);
        });
        settle(cx);
        for expected in [ComposerQuota::Hidden, ComposerQuota::Shown] {
            let switch = cx.debug_bounds("composer-quota").expect("the quota switch");
            cx.simulate_click(switch.center(), Modifiers::none());
            settle(cx);
            shell.read_with(cx, |shell, cx| {
                assert_eq!(shell.to_saved_settings(cx).composer_quota, expected);
            });
        }
    }
}
