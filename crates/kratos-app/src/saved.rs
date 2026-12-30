use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
};

use gpui::{Bounds, Pixels, WindowBounds, point, px, size};
use kratos_protocol::{HOME_VAR, TurnId, engine_home};
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeStruct as _};

use crate::{
    access::Access,
    effort::{self, Colors, Effort},
    keys::Shortcuts,
    notifications::NoticeSwitches,
    provider::{Model, Provider},
    side_panel, sidebar, terminal_panel,
    text_size::TextSize,
    theme::Glass,
    theme_catalog::{Mode, ThemeChoice},
    threads::{QueuedMessage, ReplyMode, ThreadDefaults},
    usage_alerts::ClosedAlerts,
    wallpaper::WallpaperSettings,
};

const FILE_NAME: &str = "app-settings.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ComposerQuota {
    #[default]
    Shown,
    Hidden,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Saved {
    #[serde(flatten)]
    pub(crate) defaults: ThreadDefaults,
    #[serde(rename = "effortColors", with = "serde_colors")]
    pub(crate) colors: Colors,
    #[serde(with = "serde_models")]
    pub(crate) favorites: Vec<Model>,
    #[serde(with = "serde_models")]
    pub(crate) recent_models: Vec<Model>,
    pub(crate) wallpaper: Option<PathBuf>,
    #[serde(
        rename = "wallpaperLook",
        deserialize_with = "deserialize_wallpaper_look"
    )]
    pub(crate) wallpaper_settings: WallpaperSettings,
    pub(crate) shell: Option<String>,
    #[serde(flatten)]
    pub(crate) layout: Layout,
    #[serde(flatten)]
    pub(crate) theme: ThemeChoice,
    pub(crate) text_size: TextSize,
    pub(crate) composer_quota: ComposerQuota,
    #[serde(skip_serializing_if = "Shortcuts::is_empty")]
    pub(crate) shortcuts: Shortcuts,
    pub(crate) notices: NoticeSwitches,
    #[serde(deserialize_with = "deserialize_closed_alerts")]
    pub(crate) closed_alerts: ClosedAlerts,
    pub(crate) window: Option<WindowPlace>,
    #[serde(rename = "threads")]
    pub(crate) looks: BTreeMap<String, Look>,
    pub(crate) missing_tests_said: BTreeMap<String, TurnId>,
    #[serde(default, skip_serializing_if = "PanelActions::is_empty")]
    pub(crate) panel_actions: PanelActions,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PanelAction {
    pub(crate) name: String,
    pub(crate) command: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct PanelActions(BTreeMap<String, Vec<PanelAction>>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemovedAction {
    project: String,
    pub(crate) index: usize,
    pub(crate) action: PanelAction,
}

impl PanelActions {
    fn key(project: &Path) -> String {
        project
            .canonicalize()
            .or_else(|_| std::path::absolute(project))
            .unwrap_or_else(|_| project.to_path_buf())
            .to_string_lossy()
            .into_owned()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn of(&self, project: &Path) -> &[PanelAction] {
        self.0.get(&Self::key(project)).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn add(&mut self, project: &Path, action: PanelAction) {
        self.0.entry(Self::key(project)).or_default().push(action);
    }

    pub(crate) fn remove(&mut self, project: &Path, index: usize) -> Option<RemovedAction> {
        let project = Self::key(project);
        let actions = self.0.get_mut(&project)?;
        if index >= actions.len() {
            return None;
        }
        let action = actions.remove(index);
        if actions.is_empty() {
            self.0.remove(&project);
        }
        Some(RemovedAction {
            project,
            index,
            action,
        })
    }

    pub(crate) fn put_back(&mut self, removed: RemovedAction) {
        let actions = self.0.entry(removed.project).or_default();
        actions.insert(removed.index.min(actions.len()), removed.action);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Look {
    pub(crate) title: Option<String>,
    pub(crate) pinned: bool,
    pub(crate) session_card: SessionCard,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) queued: Vec<WaitingMessage>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct WaitingMessage {
    text: String,
    files: Vec<String>,
}

impl WaitingMessage {
    pub(crate) fn all_of(replies: &ReplyMode) -> Vec<Self> {
        replies.queued().iter().map(Self::of).collect()
    }

    fn of((text, files): &QueuedMessage) -> Self {
        Self {
            text: text.to_string(),
            files: files.iter().map(ToString::to_string).collect(),
        }
    }
}

impl From<WaitingMessage> for QueuedMessage {
    fn from(waiting: WaitingMessage) -> Self {
        let files = waiting.files.into_iter().map(Into::into).collect();
        (waiting.text.into(), files)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SessionCard {
    #[default]
    Shown,
    Hidden,
}

impl SessionCard {
    pub(crate) fn toggled(self) -> Self {
        match self {
            Self::Shown => Self::Hidden,
            Self::Hidden => Self::Shown,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WindowPlace {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    maximized: bool,
}

impl WindowPlace {
    const MIN_VISIBLE_PX: f32 = 120.;

    pub(crate) fn of(bounds: WindowBounds) -> Self {
        let (restore, maximized) = match bounds {
            WindowBounds::Windowed(restore) => (restore, false),
            WindowBounds::Maximized(restore) | WindowBounds::Fullscreen(restore) => (restore, true),
        };
        Self {
            x: restore.origin.x.into(),
            y: restore.origin.y.into(),
            width: restore.size.width.into(),
            height: restore.size.height.into(),
            maximized,
        }
    }

    pub(crate) fn on(self, screens: &[Bounds<Pixels>]) -> Option<WindowBounds> {
        let restore = Bounds::new(
            point(px(self.x), px(self.y)),
            size(px(self.width), px(self.height)),
        );
        let visible = screens.iter().any(|screen| {
            let intersection = screen.intersect(&restore).size;
            f32::from(intersection.width) >= Self::MIN_VISIBLE_PX
                && f32::from(intersection.height) >= Self::MIN_VISIBLE_PX
        });
        visible.then_some(if self.maximized {
            WindowBounds::Maximized(restore)
        } else {
            WindowBounds::Windowed(restore)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Layout {
    pub(crate) sidebar_open: bool,
    pub(crate) sidebar_width: f32,
    pub(crate) column_width: f32,
    pub(crate) terminal_height: f32,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            sidebar_open: true,
            sidebar_width: sidebar::WIDTH,
            column_width: side_panel::WIDTH,
            terminal_height: terminal_panel::HEIGHT,
        }
    }
}

pub(crate) fn path() -> Option<PathBuf> {
    engine_home(env::var_os(HOME_VAR), env::home_dir().as_deref()).map(|home| home.join(FILE_NAME))
}

pub(crate) fn load(path: &Path) -> Saved {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Saved::default(),
        Err(error) => {
            eprintln!("kratos: settings not read from {}: {error}", path.display());
            return defaults_for_unreadable_file();
        }
    };
    match serde_json::from_str::<Saved>(&text) {
        Ok(saved) => saved,
        Err(error) => {
            eprintln!(
                "kratos: settings in {} not understood: {error}",
                path.display()
            );
            defaults_for_unreadable_file()
        }
    }
}

fn defaults_for_unreadable_file() -> Saved {
    let mut saved = Saved::default();
    saved.defaults.access = Access::STRICTEST;
    saved
}

pub(crate) fn store(path: &Path, saved: &Saved) -> io::Result<()> {
    let text = serde_json::to_string_pretty(saved).map_err(io::Error::other)?;
    write_atomic(path, text)
}

pub(crate) fn write_atomic(path: &Path, contents: impl AsRef<[u8]>) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp_path = path.with_extension("json.next");
    fs::write(&temp_path, contents)?;
    match fs::rename(&temp_path, path) {
        Ok(()) => Ok(()),
        Err(_) if path.exists() => {
            fs::remove_file(path)?;
            fs::rename(&temp_path, path)
        }
        Err(error) => Err(error),
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct ModelRef {
    subscription: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
}

impl ModelRef {
    fn from_model(model: Model) -> Self {
        Self {
            subscription: model.subscription.name().to_owned(),
            name: model.name.to_owned(),
            id: model
                .engine_name
                .filter(|_| !model.is_listed())
                .map(ToOwned::to_owned),
        }
    }

    fn resolve(self) -> Option<Model> {
        let subscription = find_by_name(&Provider::ALL, &self.subscription, Provider::name)?;
        match self.id {
            Some(id) => Some(subscription.custom_or_listed(&id, &self.name)),
            None => subscription.model_named(&self.name),
        }
    }
}

impl Serialize for ThreadDefaults {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("ThreadDefaults", 4)?;
        state.serialize_field("model", &ModelRef::from_model(self.model))?;
        state.serialize_field("effort", self.effort().name())?;
        state.serialize_field("access", self.access.name())?;
        state.serialize_field("plan", &self.plan)?;
        state.end()
    }
}

impl<'de> Deserialize<'de> for ThreadDefaults {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Default, Deserialize)]
        #[serde(default, rename_all = "camelCase")]
        struct Wire {
            #[serde(deserialize_with = "deserialize_model")]
            model: Model,
            #[serde(deserialize_with = "deserialize_effort")]
            effort: Effort,
            #[serde(deserialize_with = "deserialize_access")]
            access: Access,
            plan: bool,
        }

        let wire = Wire::deserialize(deserializer)?;
        Ok(Self::new(wire.model, wire.effort, wire.access, wire.plan))
    }
}

impl Serialize for ThemeChoice {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("ThemeChoice", 4)?;
        state.serialize_field("themeMode", self.mode.name())?;
        state.serialize_field("lightTheme", self.light.as_ref())?;
        state.serialize_field("darkTheme", self.dark.as_ref())?;
        state.serialize_field("windowGlass", self.glass.name())?;
        state.end()
    }
}

impl<'de> Deserialize<'de> for ThemeChoice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(default, rename_all = "camelCase")]
        struct Wire {
            #[serde(deserialize_with = "deserialize_mode")]
            theme_mode: Mode,
            light_theme: String,
            dark_theme: String,
            #[serde(deserialize_with = "deserialize_glass")]
            window_glass: Glass,
        }

        impl Default for Wire {
            fn default() -> Self {
                let theme = ThemeChoice::default();
                Self {
                    theme_mode: theme.mode,
                    light_theme: theme.light.to_string(),
                    dark_theme: theme.dark.to_string(),
                    window_glass: theme.glass,
                }
            }
        }

        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            mode: wire.theme_mode,
            light: wire.light_theme.into(),
            dark: wire.dark_theme.into(),
            glass: wire.window_glass,
        })
    }
}

fn deserialize_named<'de, T: Copy + Default, D: Deserializer<'de>>(
    items: &[T],
    label_of: fn(T) -> &'static str,
    deserializer: D,
) -> Result<T, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .and_then(|name| find_by_name(items, &name, label_of))
        .unwrap_or_default())
}

fn deserialize_model<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Model, D::Error> {
    let Some(saved) = Option::<ModelRef>::deserialize(deserializer)? else {
        return Ok(Model::default());
    };
    let was_antigravity = saved.subscription == Provider::Antigravity.name();
    Ok(saved.resolve().unwrap_or_else(|| {
        if was_antigravity {
            Provider::Antigravity.default_model()
        } else {
            Model::default()
        }
    }))
}

fn deserialize_effort<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Effort, D::Error> {
    deserialize_named(&Effort::ALL, Effort::name, deserializer)
}

fn deserialize_mode<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Mode, D::Error> {
    deserialize_named(&Mode::ALL, Mode::name, deserializer)
}

fn deserialize_glass<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Glass, D::Error> {
    deserialize_named(&Glass::ALL, Glass::name, deserializer)
}

const FORMER_YOLO_NAME: &str = "Full access";

fn deserialize_access<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Access, D::Error> {
    let saved = Option::<String>::deserialize(deserializer)?;
    Ok(match saved.as_deref() {
        None => Access::default(),
        Some(FORMER_YOLO_NAME) => Access::Yolo,
        Some(name) => find_by_name(&Access::ALL, name, Access::name).unwrap_or(Access::STRICTEST),
    })
}

fn deserialize_closed_alerts<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<ClosedAlerts, D::Error> {
    let saved = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(saved).unwrap_or_default())
}

fn deserialize_wallpaper_look<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<WallpaperSettings, D::Error> {
    Ok(Option::<WallpaperSettings>::deserialize(deserializer)?
        .map(WallpaperSettings::clamped)
        .unwrap_or_default())
}

fn format_hex(color: u32) -> String {
    format!("#{color:06X}")
}

mod serde_colors {
    use super::*;

    #[derive(Serialize, Deserialize)]
    struct Wire {
        levels: Vec<String>,
        spark: String,
    }

    pub(super) fn serialize<S: Serializer>(
        colors: &Colors,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        Wire {
            levels: colors.levels.map(format_hex).to_vec(),
            spark: format_hex(colors.spark),
        }
        .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Colors, D::Error> {
        let Some(wire) = Option::<Wire>::deserialize(deserializer)? else {
            return Ok(Colors::default());
        };
        let levels = wire
            .levels
            .iter()
            .map(|text| effort::parse_hex(text))
            .collect::<Option<Vec<u32>>>()
            .and_then(|list| list.try_into().ok());
        Ok(match (levels, effort::parse_hex(&wire.spark)) {
            (Some(levels), Some(spark)) => Colors { levels, spark },
            _ => Colors::default(),
        })
    }
}

mod serde_models {
    use super::*;

    pub(super) fn serialize<S: Serializer>(
        models: &[Model],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let refs: Vec<ModelRef> = models.iter().copied().map(ModelRef::from_model).collect();
        refs.serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<Model>, D::Error> {
        let refs = Option::<Vec<ModelRef>>::deserialize(deserializer)?.unwrap_or_default();
        Ok(refs.into_iter().filter_map(ModelRef::resolve).collect())
    }
}

fn find_by_name<T: Copy>(items: &[T], name: &str, label_of: fn(T) -> &'static str) -> Option<T> {
    items.iter().copied().find(|item| label_of(*item) == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        provider::{Maker, ModelIcon},
        wallpaper::InChats,
    };

    #[test]
    fn panel_actions_round_trip_by_project_and_removal_is_undoable() {
        let dir = tempfile::tempdir().expect("project");
        let folder = dir.path();
        let mut saved = sample_saved();
        let old = serde_json::to_value(&saved).expect("settings");
        assert!(old.get("panelActions").is_none());
        assert_eq!(
            serde_json::from_value::<Saved>(old).expect("old settings"),
            saved
        );
        for name in ["build", "test"] {
            saved.panel_actions.add(
                folder,
                PanelAction {
                    name: name.into(),
                    command: format!("cargo {name}"),
                },
            );
        }
        let json = serde_json::to_value(&saved).expect("settings");
        assert!(json["panelActions"].is_object());
        let mut loaded: Saved = serde_json::from_value(json).expect("actions");
        assert_eq!(loaded, saved);
        assert!(loaded.panel_actions.of(&folder.join("other")).is_empty());
        assert!(loaded.panel_actions.remove(folder, 2).is_none());
        let undo = loaded
            .panel_actions
            .remove(&folder.join("."), 0)
            .expect("remove build");
        assert_eq!(loaded.panel_actions.of(folder)[0].command, "cargo test");
        let undo_last = loaded.panel_actions.remove(folder, 0).expect("remove test");
        assert!(loaded.panel_actions.is_empty());
        assert!(
            serde_json::to_value(&loaded)
                .expect("settings")
                .get("panelActions")
                .is_none()
        );
        loaded.panel_actions.put_back(undo_last);
        loaded.panel_actions.put_back(undo);
        assert_eq!(loaded, saved);
    }

    fn sample_saved() -> Saved {
        let mut colors = Colors::default();
        colors.levels[2] = 0x123456;
        Saved {
            defaults: ThreadDefaults::new(
                Provider::OpenAi.models()[2],
                Effort::Ultra,
                Access::Yolo,
                true,
            ),
            colors,
            favorites: vec![
                Provider::Claude.models()[1],
                Provider::GrokBuild.models()[0],
            ],
            recent_models: vec![Provider::OpenAi.models()[0]],
            wallpaper: Some(PathBuf::from("pictures/wall.jpg")),
            wallpaper_settings: WallpaperSettings {
                in_chats: InChats::Shown,
                shows_in_chat: 65,
                dither: false,
                brightness: 80,
                blur: 6,
                fade: 64,
                dim: 16,
            },
            shell: Some("PowerShell".to_owned()),
            layout: Layout {
                sidebar_open: false,
                sidebar_width: 333.,
                column_width: 777.,
                terminal_height: 222.,
            },
            theme: ThemeChoice {
                mode: Mode::System,
                light: "GitHub Light".into(),
                dark: "Tokyo Night".into(),
                glass: Glass::Solid,
            },
            text_size: TextSize::Large,
            composer_quota: ComposerQuota::Hidden,
            shortcuts: serde_json::from_str(r#"{"newThread":"ctrl-shift-j"}"#).unwrap(),
            notices: ["sound".to_owned()].to_vec().into(),
            closed_alerts: serde_json::from_value(serde_json::json!([
                { "provider": "claude", "period": "5-hour", "resetsAt": null }
            ]))
            .expect("a closed alert"),
            window: Some(WindowPlace {
                x: 40.,
                y: 30.,
                width: 1200.,
                height: 800.,
                maximized: true,
            }),
            looks: BTreeMap::from([(
                "thread-1".to_owned(),
                Look {
                    title: Some("Renamed".to_owned()),
                    pinned: true,
                    session_card: SessionCard::Hidden,
                    queued: vec![WaitingMessage {
                        text: "And the tests".to_owned(),
                        files: vec!["stats.py:3".to_owned()],
                    }],
                },
            )]),
            panel_actions: PanelActions::default(),
            missing_tests_said: BTreeMap::from([(
                "C:/code/app".to_owned(),
                TurnId::new("turn-1".into()),
            )]),
        }
    }

    #[test]
    fn shortcuts_are_optional_and_only_valid_overrides_round_trip() {
        let old: Saved = serde_json::from_str("{}").unwrap();
        assert!(old.shortcuts.is_empty());
        assert!(
            serde_json::to_value(old)
                .unwrap()
                .get("shortcuts")
                .is_none()
        );
        let saved: Saved = serde_json::from_value(serde_json::json!({
            "shortcuts": {
                "newThread": "shift-ctrl-j",
                "openPalette": "alt-p",
                "newTab": "secondary-t",
                "closeTab": "ctrl-x ctrl-w",
                "goBack": "shift",
                "unknownAction": "alt-z"
            }
        }))
        .unwrap();
        let json = serde_json::to_value(&saved).unwrap();
        assert_eq!(
            json["shortcuts"],
            serde_json::json!({
                "newThread": "ctrl-shift-j",
                "openPalette": "alt-p"
            })
        );
        assert_eq!(
            serde_json::from_value::<Saved>(json).unwrap().shortcuts,
            saved.shortcuts
        );
    }

    #[test]
    fn composer_quota_defaults_to_shown_and_round_trips() {
        let mut saved: Saved = serde_json::from_str("{}").unwrap();
        assert_eq!(saved.composer_quota, ComposerQuota::Shown);
        saved.composer_quota = ComposerQuota::Hidden;
        let json = serde_json::to_value(&saved).unwrap();
        assert_eq!(json["composerQuota"], "hidden");
        assert_eq!(serde_json::from_value::<Saved>(json).unwrap(), saved);
    }

    #[test]
    fn store_and_load_round_trip() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("nested").join(FILE_NAME);
        store(&path, &sample_saved()).unwrap();
        assert_eq!(load(&path), sample_saved());
        store(&path, &Saved::default()).unwrap();
        assert_eq!(load(&path), Saved::default());
        assert!(!path.with_extension("json.next").exists());
    }

    #[test]
    fn a_missing_file_starts_in_yolo_and_an_unreadable_one_asks() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(FILE_NAME);
        assert_eq!(load(&path), Saved::default());
        assert_eq!(load(&path).defaults.access, Access::Yolo);

        fs::write(&path, "{ not json").unwrap();
        let unreadable = load(&path);
        assert_eq!(unreadable.defaults.access, Access::Ask);
        assert_eq!(unreadable.colors, Saved::default().colors);
    }

    #[test]
    fn a_saved_permission_keeps_its_meaning_and_an_unknown_one_asks() {
        for (saved, expected) in [
            (r#"{ "access": "Ask me" }"#, Access::Ask),
            (r#"{ "access": "Approve for me" }"#, Access::Approve),
            (r#"{ "access": "Yolo" }"#, Access::Yolo),
            (r#"{ "access": "Full access" }"#, Access::Yolo),
            (r#"{ "access": "Something else" }"#, Access::Ask),
            ("{}", Access::Yolo),
        ] {
            let defaults: ThreadDefaults = serde_json::from_str(saved).unwrap();
            assert_eq!(defaults.access, expected, "{saved}");
        }
    }

    #[test]
    fn unknown_names_fall_back_per_field() {
        let saved: Saved = serde_json::from_str(
            r##"{
                "model": { "subscription": "Grok Build", "name": "Grok 9" },
                "effort": "Ultrathink",
                "access": "Yolo",
                "effortColors": { "levels": ["#000000"], "lobes": [], "spark": "#FFFFFF" },
                "agentColors": { "Claude": "orange", "Grok Build": "#00ff00", "Cursor": "#123456" },
                "favorites": [{ "subscription": "Claude", "name": "Opus 5.5" }, { "subscription": "Gone", "name": "X" }],
                "cardWidth": 280,
                "columnWidth": 500
            }"##,
        )
        .unwrap();
        assert_eq!(saved.defaults.model, Model::default());
        assert_eq!(saved.defaults.effort(), Effort::Ultrathink);
        assert_eq!(saved.defaults.access, Access::Yolo);
        assert_eq!(saved.colors, Colors::default());
        assert_eq!(saved.favorites, [Provider::Claude.models()[0]]);
        assert_eq!(saved.layout.column_width, 500.);
        assert_eq!(saved.layout.terminal_height, terminal_panel::HEIGHT);
        assert_eq!(saved.wallpaper_settings, WallpaperSettings::default());
    }

    #[test]
    fn picks_saved_before_a_model_was_renamed_or_retired_are_kept() {
        for (subscription, name, engine_name) in [
            ("Claude", "Sonnet 5.5", "sonnet"),
            ("ChatGPT", "GPT-5.6-Terra", "gpt-5.6-terra"),
        ] {
            let pick = serde_json::json!({ "subscription": subscription, "name": name });
            let saved: Saved = serde_json::from_value(serde_json::json!({
                "model": pick, "favorites": [pick], "recentModels": [pick],
            }))
            .unwrap();
            let kept = [&saved.favorites[..], &saved.recent_models[..]].concat();
            assert_eq!(saved.defaults.model.engine_name, Some(engine_name));
            assert_eq!(kept, [saved.defaults.model; 2]);
        }
    }

    #[test]
    fn an_antigravity_pick_that_is_no_longer_offered_stays_with_antigravity() {
        for name in ["Default model", "Orchestrator (Neon)"] {
            let saved: Saved = serde_json::from_value(serde_json::json!({
                "model": { "subscription": "Antigravity", "name": name },
                "favorites": [{ "subscription": "Antigravity", "name": name }],
            }))
            .unwrap();
            assert_eq!(saved.defaults.model, Provider::Antigravity.default_model());
            assert!(saved.favorites.is_empty());
        }
    }

    #[test]
    fn partial_wallpaper_look_keeps_defaults_and_clamps_out_of_range_values() {
        let saved: Saved =
            serde_json::from_str(r#"{ "wallpaperLook": { "blur": 99, "brightness": 10 } }"#)
                .unwrap();
        assert_eq!(
            saved.wallpaper_settings,
            WallpaperSettings {
                in_chats: InChats::Shown,
                shows_in_chat: 55,
                dither: true,
                brightness: 50,
                blur: 20,
                fade: 0,
                dim: 0,
            }
        );
    }

    #[test]
    fn window_restores_only_when_visible_on_an_active_screen() {
        let screen = Bounds::new(point(px(0.), px(0.)), size(px(1920.), px(1080.)));
        let left = Bounds::new(point(px(-1920.), px(0.)), size(px(1920.), px(1080.)));
        let place = |x: f32, maximized| WindowPlace {
            x,
            y: 100.,
            width: 1000.,
            height: 700.,
            maximized,
        };
        let restore = Bounds::new(point(px(-1500.), px(100.)), size(px(1000.), px(700.)));
        assert_eq!(
            place(-1500., false).on(&[screen, left]),
            Some(WindowBounds::Windowed(restore))
        );
        assert_eq!(
            place(-1500., true).on(&[screen, left]),
            Some(WindowBounds::Maximized(restore))
        );
        assert_eq!(place(-1500., false).on(&[screen]), None);
        assert_eq!(place(1850., false).on(&[screen]), None);
        assert_eq!(
            WindowPlace::of(WindowBounds::Maximized(restore)),
            place(-1500., true)
        );
    }

    #[test]
    fn ultra_effort_on_unsupported_model_falls_back_to_highest_offered() {
        let saved: Saved = serde_json::from_str(
            r#"{ "model": { "subscription": "Grok Build", "name": "Grok 4.7" }, "effort": "Ultracode" }"#,
        )
        .unwrap();
        assert_eq!(saved.defaults.effort(), Effort::ExtraHigh);
    }

    #[test]
    fn a_model_the_user_added_is_kept_with_its_maker() {
        let added = [
            Provider::OpenAi.model_known_as("deepseek"),
            Provider::OpenAi.model_known_as("my-local-model"),
            Provider::Claude.model_known_as("claude-opus-5-5"),
            Provider::GrokBuild.model_known_as("qwen-3"),
        ];
        let saved = Saved {
            defaults: ThreadDefaults::new(added[0], Effort::High, Access::Ask, false),
            favorites: added.to_vec(),
            recent_models: added.to_vec(),
            ..Saved::default()
        };
        let json = serde_json::to_value(&saved).unwrap();
        assert_eq!(json["model"]["id"], "deepseek");
        let loaded: Saved = serde_json::from_value(json).unwrap();
        assert_eq!(loaded, saved);
        let labels: Vec<_> = loaded.favorites.iter().map(Model::label).collect();
        assert_eq!(labels, ["DeepSeek", "my-local-model", "Opus 5.5", "qwen-3"]);
        assert_eq!(
            loaded.favorites[0].icon(),
            ModelIcon::Maker(Maker::DeepSeek)
        );
        assert_eq!(loaded.favorites[2].icon(), ModelIcon::Maker(Maker::Claude));
        assert_eq!(loaded.favorites[0].maker, Maker::DeepSeek);
        assert_eq!(loaded.favorites[1].maker, Maker::Unknown);
    }

    #[test]
    fn a_listed_model_is_saved_without_an_id_and_an_added_one_that_is_listed_now_is_that_model() {
        let saved = Saved {
            favorites: vec![Provider::Claude.models()[0]],
            ..Saved::default()
        };
        let json = serde_json::to_value(&saved).unwrap();
        assert!(json["favorites"][0].get("id").is_none());
        let loaded: Saved = serde_json::from_value(serde_json::json!({
            "favorites": [{ "subscription": "Claude", "name": "My Opus", "id": "opus" }]
        }))
        .unwrap();
        assert_eq!(loaded.favorites[0].name, "Opus 5.6");
    }
}
