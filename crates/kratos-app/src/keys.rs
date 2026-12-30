use std::collections::BTreeMap;

use gpui::{App, KeyBinding, KeyBindingMetaIndex, Keystroke, actions};
use serde::{Deserialize, Serialize};

use crate::{assets::Icon, palette, text_size::SizeStep};

actions!(
    kratos,
    [FocusNext, FocusPrevious, BackToTyping, CopySelection]
);

macro_rules! shortcuts {
    ($($action:ident, $default:literal, $description:literal;)+) => {
        actions!(kratos, [$($action),+]);

        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub(crate) enum ShortcutId { $($action),+ }

        pub(crate) const SHORTCUTS: &[ShortcutId] = &[$(ShortcutId::$action),+];

        impl ShortcutId {
            pub(crate) fn description(self) -> &'static str {
                match self { $(Self::$action => $description),+ }
            }

            pub(crate) fn default_binding(self) -> &'static str {
                match self { $(Self::$action => $default),+ }
            }

            fn bind(self, binding: &str) -> KeyBinding {
                let context = binding_context(binding);
                match self { $(Self::$action => KeyBinding::new(binding, $action, context)),+ }
            }
        }
    };
}

shortcuts! {
    NewThread, "secondary-n", "New thread";
    NewTab, "secondary-t", "New tab";
    CloseTab, "secondary-w", "Close tab";
    OpenPalette, "secondary-k", "Search threads, files and actions";
    FindInThread, "secondary-f", "Find in this thread";
    ToggleSidebar, "secondary-b", "Show or hide the sidebar";
    ToggleTerminal, "ctrl-`", "Show or hide the terminal";
    ToggleDetails, "secondary-alt-b", "Show or hide the session card";
    TogglePanelLauncher, "secondary-.", "Open something in the side panel";
    GoBack, "alt-left", "Back";
    GoForward, "alt-right", "Forward";
    OpenSettings, "secondary-,", "Settings";
    ViewChanges, "secondary-shift-g", "Review and commit changes";
    ToggleFullscreen, "f11", "Full screen";
    BiggerText, "secondary-=", "Make chat text bigger";
    SmallerText, "secondary--", "Make chat text smaller";
}

pub(crate) const COMPOSER_SHORTCUTS: [(&str, &str); 2] = [
    ("Shift Tab", "Turn plan mode on or off, in the composer"),
    ("↑", "Bring back your last message, in an empty composer"),
];

const PLUS: &str = "secondary-+";
const EDITABLE: KeyBindingMetaIndex = KeyBindingMetaIndex(1);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "serde_json::Value")]
pub(crate) struct Shortcuts(BTreeMap<ShortcutId, String>);

impl From<serde_json::Value> for Shortcuts {
    fn from(value: serde_json::Value) -> Self {
        let mut shortcuts = Self::default();
        let serde_json::Value::Object(entries) = value else {
            return shortcuts;
        };
        for (name, binding) in entries {
            if let Ok(id) = ShortcutId::deserialize(serde_json::Value::String(name))
                && let Some(text) = binding.as_str()
                && let Some(key) = recordable(text)
                && !id.is_default(&key)
            {
                shortcuts.0.insert(id, key.unparse());
            }
        }
        while let Some(id) = shortcuts
            .0
            .keys()
            .copied()
            .find(|&id| shortcuts.conflict(id, &shortcuts.key(id)).is_some())
        {
            shortcuts.0.remove(&id);
        }
        shortcuts
    }
}

pub(crate) fn recordable(text: &str) -> Option<Keystroke> {
    let key = Keystroke::parse(text).ok()?;
    let ignored = matches!(
        key.key.as_str(),
        "" | "escape" | "control" | "alt" | "shift" | "platform" | "function"
    );
    (!ignored && key.key_char.is_none() && !text.contains(char::is_whitespace)).then_some(key)
}

fn parsed(binding: &str) -> Keystroke {
    Keystroke::parse(binding).expect("validated shortcut")
}

impl ShortcutId {
    fn is_default(self, key: &Keystroke) -> bool {
        *key == parsed(self.default_binding()) || (self == Self::BiggerText && *key == parsed(PLUS))
    }
}

impl Shortcuts {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn is_custom(&self, id: ShortcutId) -> bool {
        self.0.contains_key(&id)
    }

    fn binding(&self, id: ShortcutId) -> &str {
        self.0.get(&id).map_or(id.default_binding(), String::as_str)
    }

    fn key(&self, id: ShortcutId) -> Keystroke {
        parsed(self.binding(id))
    }

    pub(crate) fn label(&self, id: ShortcutId) -> String {
        format_key(&self.key(id))
    }

    fn conflict(&self, target: ShortcutId, key: &Keystroke) -> Option<ShortcutId> {
        SHORTCUTS
            .iter()
            .copied()
            .find(|&id| id != target && (self.key(id) == *key || self.plus_in_use(id, key)))
    }

    fn plus_in_use(&self, id: ShortcutId, key: &Keystroke) -> bool {
        id == ShortcutId::BiggerText && !self.is_custom(id) && *key == parsed(PLUS)
    }

    pub(crate) fn assign(&mut self, id: ShortcutId, key: &Keystroke) -> Result<(), ShortcutId> {
        if let Some(other) = self.conflict(id, key) {
            return Err(other);
        }
        if id.is_default(key) {
            if id == ShortcutId::BiggerText {
                for alias in [id.default_binding(), PLUS] {
                    if let Some(other) = self.conflict(id, &parsed(alias)) {
                        return Err(other);
                    }
                }
            }
            self.0.remove(&id);
        } else {
            self.0.insert(id, key.unparse());
        }
        Ok(())
    }

    pub(crate) fn bind(&self, cx: &mut App) {
        let other: Vec<_> = cx
            .key_bindings()
            .borrow()
            .bindings()
            .filter(|binding| binding.meta() != Some(EDITABLE))
            .cloned()
            .collect();
        cx.clear_key_bindings();
        cx.bind_keys(other);
        let primary = SHORTCUTS.iter().map(|&id| id.bind(self.binding(id)));
        let plus =
            (!self.is_custom(ShortcutId::BiggerText)).then(|| ShortcutId::BiggerText.bind(PLUS));
        cx.bind_keys(
            primary
                .chain(plus)
                .map(|binding| binding.with_meta(EDITABLE)),
        );
    }
}

pub(crate) fn bind(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("secondary-c", CopySelection, Some("!Terminal && !Input")),
        KeyBinding::new("tab", FocusNext, Some("!Terminal")),
        KeyBinding::new("shift-tab", FocusPrevious, Some("!Terminal")),
    ]);
}

fn binding_context(binding: &str) -> Option<&'static str> {
    let key = parsed(binding);
    let modifiers = key.modifiers;
    if modifiers.alt
        || (modifiers.control && binding != ShortcutId::ToggleTerminal.default_binding())
    {
        return Some("!Terminal");
    }
    if !modifiers.platform && (key.key.chars().count() == 1 || key.key == "space") {
        return Some("!Terminal && !Input");
    }
    None
}

pub(crate) fn fixed_label(binding: &str) -> String {
    format_key(&parsed(binding))
}

fn format_key(key: &Keystroke) -> String {
    let m = key.modifiers;
    let mac = cfg!(target_os = "macos");
    let mut label = String::new();
    for (pressed, plain, symbol) in [
        (m.function, "Fn ", "Fn"),
        (m.control, "Ctrl ", "⌃"),
        (m.alt, "Alt ", "⌥"),
        (
            m.platform,
            if cfg!(windows) { "Win " } else { "Super " },
            "⌘",
        ),
        (m.shift, "Shift ", "⇧"),
    ] {
        if pressed {
            label.push_str(if mac { symbol } else { plain });
        }
    }
    match key.key.as_str() {
        "left" => label.push('←'),
        "right" => label.push('→'),
        "up" => label.push('↑'),
        "down" => label.push('↓'),
        name => {
            let mut chars = name.chars();
            label.extend(chars.next().into_iter().flat_map(char::to_uppercase));
            label.push_str(chars.as_str());
        }
    }
    label
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabCommand {
    New,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HistoryStep {
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaneCommand {
    Sidebar,
    Terminal,
    Details,
    Launcher,
    Code,
    Changes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppCommand {
    NewThread,
    OpenPalette,
    Find,
    Settings,
    Fullscreen,
    Tab(TabCommand),
    History(HistoryStep),
    Pane(PaneCommand),
    TextSize(SizeStep),
}

pub(crate) struct PaletteEntry {
    pub(crate) icon: Icon,
    pub(crate) label: &'static str,
    pub(crate) run: palette::Run,
    pub(crate) command: AppCommand,
    pub(crate) shortcut: Option<ShortcutId>,
}

pub(crate) fn palette_entries() -> [PaletteEntry; 8] {
    [
        PaletteEntry {
            icon: Icon::PEN,
            label: "New thread",
            run: palette::Run::NewThread,
            shortcut: Some(ShortcutId::NewThread),
            command: AppCommand::NewThread,
        },
        PaletteEntry {
            icon: Icon::PLUS,
            label: "New tab",
            run: palette::Run::NewTab,
            shortcut: Some(ShortcutId::NewTab),
            command: AppCommand::Tab(TabCommand::New),
        },
        PaletteEntry {
            icon: Icon::TERMINAL,
            label: "Show or hide the terminal",
            run: palette::Run::ToggleTerminal,
            shortcut: Some(ShortcutId::ToggleTerminal),
            command: AppCommand::Pane(PaneCommand::Terminal),
        },
        PaletteEntry {
            icon: Icon::PANEL_LEFT,
            label: "Show or hide the sidebar",
            run: palette::Run::ToggleSidebar,
            shortcut: Some(ShortcutId::ToggleSidebar),
            command: AppCommand::Pane(PaneCommand::Sidebar),
        },
        PaletteEntry {
            icon: Icon::DETAILS,
            label: "Show or hide the side panel",
            run: palette::Run::ToggleDetails,
            shortcut: Some(ShortcutId::ToggleDetails),
            command: AppCommand::Pane(PaneCommand::Details),
        },
        PaletteEntry {
            icon: Icon::FILE,
            label: "Look through files",
            run: palette::Run::ViewCode,
            shortcut: None,
            command: AppCommand::Pane(PaneCommand::Code),
        },
        PaletteEntry {
            icon: Icon::BRANCH,
            label: "Review and commit changes",
            run: palette::Run::ViewChanges,
            shortcut: Some(ShortcutId::ViewChanges),
            command: AppCommand::Pane(PaneCommand::Changes),
        },
        PaletteEntry {
            icon: Icon::SETTINGS,
            label: "Settings",
            run: palette::Run::Settings,
            shortcut: Some(ShortcutId::OpenSettings),
            command: AppCommand::Settings,
        },
    ]
}

pub(crate) fn app_command(run: &palette::Run) -> Option<AppCommand> {
    palette_entries()
        .into_iter()
        .find(|entry| &entry.run == run)
        .map(|entry| entry.command)
}

#[cfg(test)]
mod tests {
    use gpui::{KeyContext, Keystroke, TestAppContext};

    use super::*;

    #[test]
    fn shortcut_labels_follow_the_platform_and_the_current_binding() {
        let mut shortcuts = Shortcuts::default();
        for (id, plain, mac) in [
            (ShortcutId::NewThread, "Ctrl N", "⌘N"),
            (ShortcutId::ViewChanges, "Ctrl Shift G", "⌘⇧G"),
            (ShortcutId::GoBack, "Alt ←", "⌥←"),
            (ShortcutId::ToggleFullscreen, "F11", "F11"),
            (ShortcutId::SmallerText, "Ctrl -", "⌘-"),
        ] {
            assert_eq!(
                shortcuts.label(id),
                if cfg!(target_os = "macos") {
                    mac
                } else {
                    plain
                }
            );
        }
        shortcuts
            .assign(ShortcutId::NewThread, &parsed("alt-shift-down"))
            .unwrap();
        assert_eq!(
            shortcuts.label(ShortcutId::NewThread),
            if cfg!(target_os = "macos") {
                "⌥⇧↓"
            } else {
                "Alt Shift ↓"
            }
        );
    }

    #[test]
    fn normalized_conflicts_and_resets_never_displace_another_shortcut() {
        let mut shortcuts = Shortcuts::default();
        let sidebar = ShortcutId::ToggleSidebar;
        let thread = ShortcutId::NewThread;
        let key = parsed(if cfg!(target_os = "macos") {
            "cmd-b"
        } else {
            "ctrl-b"
        });
        assert_eq!(shortcuts.assign(thread, &key), Err(sidebar));
        shortcuts.assign(sidebar, &parsed("alt-j")).unwrap();
        shortcuts.assign(thread, &key).unwrap();
        assert_eq!(shortcuts.assign(sidebar, &key), Err(thread));
        assert_eq!(shortcuts.key(sidebar), parsed("alt-j"));
        shortcuts.assign(thread, &parsed("secondary-n")).unwrap();
        shortcuts.assign(sidebar, &key).unwrap();
        assert!(shortcuts.is_empty());
    }

    fn binds_action<A: gpui::Action>(
        cx: &mut TestAppContext,
        keys: &str,
        contexts: &[&str],
    ) -> bool {
        cx.update(|cx| {
            let stack: Vec<KeyContext> = contexts
                .iter()
                .map(|context| KeyContext::parse(context).expect("valid key context"))
                .collect();
            let keystroke = Keystroke::parse(keys).expect("valid keystroke");
            let (bindings, _) = cx
                .key_bindings()
                .borrow()
                .bindings_for_input(&[keystroke], &stack);
            bindings
                .first()
                .is_some_and(|binding| binding.action().as_any().is::<A>())
        })
    }

    #[gpui::test]
    fn focus_and_fullscreen_bindings_respect_terminal_context(cx: &mut TestAppContext) {
        cx.update(bind);
        cx.update(|cx| Shortcuts::default().bind(cx));
        assert!(binds_action::<FocusNext>(cx, "tab", &["Kratos"]));
        assert!(binds_action::<FocusPrevious>(cx, "shift-tab", &["Kratos"]));
        assert!(!binds_action::<FocusNext>(
            cx,
            "tab",
            &["Kratos", "Terminal"]
        ));
        assert!(binds_action::<ToggleFullscreen>(
            cx,
            "f11",
            &["Kratos", "Terminal"]
        ));
        assert!(!binds_action::<FocusPrevious>(
            cx,
            "shift-tab",
            &["Kratos", "Terminal"]
        ));
    }

    #[gpui::test]
    fn bigger_text_alias_tracks_the_default_and_preserves_terminal_bindings(
        cx: &mut TestAppContext,
    ) {
        let mut shortcuts = Shortcuts::default();
        let bigger = ShortcutId::BiggerText;
        let terminal = &["Kratos", "Terminal"];
        cx.update(|cx| {
            cx.bind_keys([KeyBinding::new("alt-j", BackToTyping, Some("Terminal"))]);
            shortcuts.bind(cx);
        });
        assert!(binds_action::<BiggerText>(cx, PLUS, &["Kratos"]));
        assert_eq!(
            shortcuts.assign(ShortcutId::NewTab, &parsed(PLUS)),
            Err(bigger)
        );
        shortcuts.assign(bigger, &parsed("alt-j")).unwrap();
        cx.update(|cx| shortcuts.bind(cx));
        assert!(!binds_action::<BiggerText>(cx, PLUS, &["Kratos"]));
        assert!(!binds_action::<BiggerText>(cx, "secondary-=", &["Kratos"]));
        assert!(binds_action::<BiggerText>(cx, "alt-j", &["Kratos"]));
        assert!(binds_action::<BackToTyping>(cx, "alt-j", terminal));
        shortcuts.assign(bigger, &parsed("secondary-=")).unwrap();
        cx.update(|cx| shortcuts.bind(cx));
        assert!(binds_action::<BiggerText>(cx, PLUS, &["Kratos"]));
        assert!(binds_action::<BiggerText>(cx, "secondary-=", &["Kratos"]));
        assert!(!binds_action::<BiggerText>(cx, "alt-j", &["Kratos"]));
        assert!(binds_action::<BackToTyping>(cx, "alt-j", terminal));
    }
}
