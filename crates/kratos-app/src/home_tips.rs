use std::time::{SystemTime, UNIX_EPOCH};

use crate::keys::{self, ShortcutId, Shortcuts};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TipKeys {
    Shortcut(ShortcutId),
    Fixed(&'static str),
    Typed(&'static str),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Tip {
    pub(crate) words: &'static str,
    keys: TipKeys,
}

impl Tip {
    const fn new(words: &'static str, keys: TipKeys) -> Self {
        Self { words, keys }
    }

    pub(crate) fn key_labels(&self, shortcuts: &Shortcuts) -> Vec<String> {
        let label = match self.keys {
            TipKeys::Shortcut(id) => shortcuts.label(id),
            TipKeys::Fixed(binding) => keys::fixed_label(binding),
            TipKeys::Typed(text) => text.to_owned(),
        };
        label.split_whitespace().map(str::to_owned).collect()
    }
}

const TIPS: [Tip; 13] = [
    Tip::new(
        "Search threads, files and actions with",
        TipKeys::Shortcut(ShortcutId::OpenPalette),
    ),
    Tip::new("Turn plan mode on or off with", TipKeys::Fixed("shift-tab")),
    Tip::new("Mention a file or folder with", TipKeys::Typed("@")),
    Tip::new(
        "Show or hide the terminal with",
        TipKeys::Shortcut(ShortcutId::ToggleTerminal),
    ),
    Tip::new("Ask a side question in a chat with", TipKeys::Typed("/btw")),
    Tip::new(
        "Start a new thread with",
        TipKeys::Shortcut(ShortcutId::NewThread),
    ),
    Tip::new("Add a new line with", TipKeys::Fixed("shift-enter")),
    Tip::new(
        "Open something in the side panel with",
        TipKeys::Shortcut(ShortcutId::TogglePanelLauncher),
    ),
    Tip::new(
        "Review and commit changes with",
        TipKeys::Shortcut(ShortcutId::ViewChanges),
    ),
    Tip::new(
        "In an empty reply box, bring back your last message with",
        TipKeys::Fixed("up"),
    ),
    Tip::new(
        "Find text in the open thread with",
        TipKeys::Shortcut(ShortcutId::FindInThread),
    ),
    Tip::new("Open a new tab with", TipKeys::Shortcut(ShortcutId::NewTab)),
    Tip::new(
        "Show or hide the sidebar with",
        TipKeys::Shortcut(ShortcutId::ToggleSidebar),
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TipTurn(usize);

impl TipTurn {
    pub(crate) fn by_the_clock() -> Self {
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        Self((seconds % TIPS.len() as u64) as usize)
    }

    pub(crate) fn turn(&mut self) {
        self.0 = (self.0 + 1) % TIPS.len();
    }

    pub(crate) fn tip(self) -> &'static Tip {
        &TIPS[self.0]
    }
}

#[cfg(test)]
mod tests {
    use gpui::Keystroke;

    use super::*;
    use crate::mention::{Sign, Typing, command_in};

    fn tip_for(keys: TipKeys) -> &'static Tip {
        TIPS.iter().find(|tip| tip.keys == keys).expect("a tip")
    }

    #[test]
    fn shortcut_tips_show_the_binding_in_use() {
        let mut shortcuts = Shortcuts::default();
        let search = tip_for(TipKeys::Shortcut(ShortcutId::OpenPalette));
        let shown = |mac: &str, plain: &[&str]| -> Vec<String> {
            if cfg!(target_os = "macos") {
                vec![mac.to_owned()]
            } else {
                plain.iter().map(ToString::to_string).collect()
            }
        };
        assert_eq!(search.key_labels(&shortcuts), shown("⌘K", &["Ctrl", "K"]));
        let plan = tip_for(TipKeys::Fixed("shift-tab"));
        assert_eq!(
            plan.key_labels(&shortcuts),
            shown("⇧Tab", &["Shift", "Tab"])
        );
        let moved = Keystroke::parse("alt-j").expect("a key");
        shortcuts
            .assign(ShortcutId::OpenPalette, &moved)
            .expect("a free key");
        assert_eq!(search.key_labels(&shortcuts), shown("⌥J", &["Alt", "J"]));
    }

    #[test]
    fn typed_tips_name_what_the_composer_understands() {
        for tip in &TIPS {
            let TipKeys::Typed(text) = tip.keys else {
                continue;
            };
            let opens_files =
                Typing::at(text, text.len()).is_some_and(|typing| typing.sign == Sign::File);
            assert!(opens_files || command_in(text).is_some(), "{text}");
        }
    }

    #[test]
    fn turning_shows_every_tip_once_before_starting_over() {
        let first = TipTurn::by_the_clock();
        let mut turn = first;
        let mut seen = Vec::new();
        for _ in &TIPS {
            assert!(!seen.contains(&turn.tip().words));
            seen.push(turn.tip().words);
            turn.turn();
        }
        assert_eq!(turn, first);
    }
}
