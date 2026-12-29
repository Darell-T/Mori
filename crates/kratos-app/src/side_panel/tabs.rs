use gpui::SharedString;
use kratos_protocol::HelperId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileKeep {
    Preview,
    Kept,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PanelTab {
    Plan,
    Changes,
    Files,
    File { path: SharedString, kept: FileKeep },
    SideChat,
    Helpers,
    Helper(HelperId),
    Follow,
}

impl PanelTab {
    fn same_view(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::File { path, .. }, Self::File { path: other, .. }) => path == other,
            _ => self == other,
        }
    }

    pub(crate) fn is_a_chat(&self) -> bool {
        matches!(self, Self::SideChat | Self::Helpers | Self::Helper(_))
    }

    pub(crate) fn is_preview(&self) -> bool {
        matches!(
            self,
            Self::File {
                kept: FileKeep::Preview,
                ..
            }
        )
    }

    fn keep(&mut self) {
        if let Self::File { kept, .. } = self {
            *kept = FileKeep::Kept;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TabSlot {
    One(PanelTab),
    Pair(PanelTab, PanelTab),
}

impl TabSlot {
    pub(crate) fn first(&self) -> &PanelTab {
        match self {
            Self::One(left) | Self::Pair(left, _) => left,
        }
    }

    pub(crate) fn second(&self) -> Option<&PanelTab> {
        match self {
            Self::One(_) => None,
            Self::Pair(_, right) => Some(right),
        }
    }

    pub(crate) fn tabs(&self) -> impl Iterator<Item = &PanelTab> {
        std::iter::once(self.first()).chain(self.second())
    }

    fn find_mut(&mut self, matches: impl Fn(&PanelTab) -> bool) -> Option<&mut PanelTab> {
        match self {
            Self::One(left) | Self::Pair(left, _) if matches(left) => Some(left),
            Self::Pair(_, right) if matches(right) => Some(right),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Launcher {
    #[default]
    Closed,
    Open,
    Half,
    Search,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseOutcome {
    StillOpen,
    ClosedLast,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SidePanel {
    pub(crate) slots: Vec<TabSlot>,
    pub(crate) active: usize,
    pub(crate) launcher: Launcher,
}

impl SidePanel {
    pub(crate) fn current(&self) -> Option<&TabSlot> {
        self.slots.get(self.active)
    }

    pub(crate) fn shows_its_tabs(&self) -> bool {
        matches!(self.launcher, Launcher::Closed | Launcher::Half)
    }

    pub(crate) fn is_split(&self) -> bool {
        self.launcher == Launcher::Half || matches!(self.current(), Some(TabSlot::Pair(..)))
    }

    pub(crate) fn tabs(&self) -> impl Iterator<Item = &PanelTab> {
        self.slots.iter().flat_map(TabSlot::tabs)
    }

    pub(crate) fn shows(&self, tab: PanelTab) -> bool {
        self.current()
            .is_some_and(|slot| slot.tabs().any(|view| view.same_view(&tab)))
    }

    pub(crate) fn has(&self, tab: &PanelTab) -> bool {
        self.index_of(tab).is_some()
    }

    pub(crate) fn follows_agent(&self) -> bool {
        self.tabs().any(|tab| *tab == PanelTab::Follow)
    }

    fn index_of(&self, tab: &PanelTab) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.tabs().any(|view| view.same_view(tab)))
    }

    pub(crate) fn promote_file(&mut self, path: &str) {
        if let Some(tab) = self.slots.iter_mut().find_map(|slot| {
            slot.find_mut(|view| matches!(view, PanelTab::File { path: name, .. } if name == path))
        }) {
            tab.keep();
        }
    }

    pub(crate) fn open(&mut self, tab: PanelTab) {
        self.launcher = Launcher::Closed;
        if let Some(index) = self.index_of(&tab) {
            if let PanelTab::File {
                path,
                kept: FileKeep::Kept,
            } = &tab
            {
                self.promote_file(path);
            }
            self.active = index;
        } else if tab.is_preview()
            && let Some((index, preview)) = self.preview()
        {
            *preview = tab;
            self.active = index;
        } else {
            self.active = self.slots.len();
            self.slots.push(TabSlot::One(tab));
        }
    }

    fn preview(&mut self) -> Option<(usize, &mut PanelTab)> {
        self.slots
            .iter_mut()
            .enumerate()
            .find_map(|(i, slot)| slot.find_mut(PanelTab::is_preview).map(|tab| (i, tab)))
    }

    pub(crate) fn open_beside(&mut self, tab: PanelTab) {
        if self.slots.is_empty() {
            self.open(tab);
            self.launcher = Launcher::Half;
            return;
        }
        if self.index_of(&tab) == Some(self.active) {
            self.open(tab);
            return;
        }
        let tab = self.take_for_pair(tab);
        let left = self.slots[self.active].first().clone();
        let pair = TabSlot::Pair(left, tab);
        if let TabSlot::Pair(_, right) = std::mem::replace(&mut self.slots[self.active], pair) {
            self.slots.insert(self.active + 1, TabSlot::One(right));
        }
        self.launcher = Launcher::Closed;
    }

    fn take_for_pair(&mut self, mut tab: PanelTab) -> PanelTab {
        if let Some(index) = self.index_of(&tab) {
            if self.slots[index]
                .tabs()
                .any(|other| other.same_view(&tab) && !other.is_preview())
            {
                tab.keep();
            }
            self.close(&tab);
        }
        if tab.is_preview()
            && let Some((_, previous)) = self.preview()
        {
            previous.keep();
        }
        tab
    }

    pub(crate) fn close(&mut self, tab: &PanelTab) -> CloseOutcome {
        let Some(index) = self.index_of(tab) else {
            return CloseOutcome::StillOpen;
        };
        if self.launcher == Launcher::Half {
            self.launcher = Launcher::Closed;
        }
        match self.slots.remove(index) {
            TabSlot::Pair(left, right) => {
                let other = if left.same_view(tab) { right } else { left };
                self.slots.insert(index, TabSlot::One(other));
            }
            TabSlot::One(_) if index < self.active || self.active == self.slots.len() => {
                self.active = self.active.saturating_sub(1);
            }
            TabSlot::One(_) => {}
        }
        if self.slots.is_empty() {
            self.launcher = Launcher::Closed;
            CloseOutcome::ClosedLast
        } else {
            CloseOutcome::StillOpen
        }
    }

    pub(crate) fn unpair_active(&mut self) {
        if let Some(TabSlot::Pair(left, right)) = self.current().cloned() {
            self.slots[self.active] = TabSlot::One(left);
            self.slots.insert(self.active + 1, TabSlot::One(right));
        }
    }

    pub(crate) fn retain(&mut self, keep: impl Fn(&PanelTab) -> bool) {
        let removed: Vec<_> = self.tabs().filter(|tab| !keep(tab)).cloned().collect();
        for tab in removed {
            self.close(&tab);
        }
    }

    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "Plan, side chat and helper availability are independent facts about the current chat"
    )]
    pub(crate) fn keep_available(
        &mut self,
        has_plan: bool,
        has_side_chat: bool,
        has_helpers: bool,
    ) {
        self.retain(|tab| match tab {
            PanelTab::Plan => has_plan,
            PanelTab::SideChat => has_side_chat,
            PanelTab::Helpers | PanelTab::Helper(_) => has_helpers,
            _ => true,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use CloseOutcome::{ClosedLast, StillOpen};
    use FileKeep::{Kept, Preview};
    use PanelTab::{Changes, File, Files, Follow, Helper, Helpers, Plan, SideChat};
    use TabSlot::{One, Pair};

    fn file(path: &'static str, kept: FileKeep) -> PanelTab {
        File {
            path: path.into(),
            kept,
        }
    }

    #[test]
    fn the_panel_never_shows_more_than_two_panes() {
        let mut panel = SidePanel::default();
        assert!(panel.slots.is_empty());
        assert!(!panel.follows_agent());
        for tab in [Files, Changes, Plan, SideChat, Follow, Files] {
            panel.open(tab.clone());
            assert_eq!(panel.current(), Some(&One(tab.clone())));
            panel.open_beside(Helpers);
            assert_eq!(panel.current(), Some(&Pair(tab.clone(), Helpers)));
            let shown = panel
                .tabs()
                .filter(|view| panel.shows((*view).clone()))
                .count();
            assert_eq!(shown, 2);
            panel.unpair_active();
            assert_eq!(panel.current(), Some(&One(tab)));
        }
    }

    #[test]
    fn split_puts_the_changes_beside_the_plan() {
        let mut panel = SidePanel::default();
        panel.open_beside(Plan);
        assert_eq!(panel.launcher, Launcher::Half);
        assert_eq!(panel.slots, [One(Plan)]);
        panel.open_beside(Changes);
        assert_eq!(panel.launcher, Launcher::Closed);
        assert_eq!(panel.slots, [Pair(Plan, Changes)]);
        panel.open(Files);
        panel.open(Changes);
        assert_eq!(panel.current(), Some(&Pair(Plan, Changes)));
        panel.unpair_active();
        assert_eq!(panel.slots, [One(Plan), One(Changes), One(Files)]);
        assert_eq!(panel.active, 0);
    }

    #[test]
    fn closing_the_tab_beside_an_empty_half_leaves_no_half_behind() {
        let mut panel = SidePanel::default();
        panel.open(Plan);
        panel.open(Files);
        panel.launcher = Launcher::Half;
        assert_eq!(panel.close(&Files), StillOpen);
        assert_eq!(panel.launcher, Launcher::Closed);
        panel.launcher = Launcher::Open;
        panel.open(Files);
        panel.launcher = Launcher::Open;
        assert_eq!(panel.close(&Files), StillOpen);
        assert_eq!(panel.launcher, Launcher::Open, "the plus button stays open");
    }

    #[test]
    fn asking_for_a_tab_already_on_screen_moves_nothing() {
        let mut panel = SidePanel::default();
        panel.open(Changes);
        panel.open_beside(Files);
        let before = panel.clone();
        panel.open(Files);
        panel.open_beside(Files);
        panel.open_beside(Changes);
        assert_eq!(panel, before);
    }

    #[test]
    fn replacing_a_companion_preserves_both_former_partners() {
        let mut panel = SidePanel::default();
        panel.open(Plan);
        panel.open_beside(SideChat);
        panel.open(Changes);
        panel.open_beside(Files);
        panel.open_beside(Plan);
        assert_eq!(
            panel.slots,
            [One(SideChat), Pair(Changes, Plan), One(Files)]
        );
        panel.open_beside(SideChat);
        assert_eq!(
            panel.slots,
            [Pair(Changes, SideChat), One(Plan), One(Files)]
        );
        assert_eq!(panel.active, 0);
    }

    #[test]
    fn previews_reuse_their_half_and_kept_paths_are_never_duplicated_or_demoted() {
        let mut panel = SidePanel::default();
        panel.open(Files);
        panel.open_beside(file("a", Preview));
        panel.open(Changes);
        panel.open(file("b", Preview));
        assert_eq!(panel.current(), Some(&Pair(Files, file("b", Preview))));
        panel.promote_file("b");
        panel.open(file("c", Preview));
        panel.open(file("b", Preview));
        assert_eq!(panel.current(), Some(&Pair(Files, file("b", Kept))));
        panel.open(file("c", Kept));
        assert_eq!(
            panel.slots,
            [
                Pair(Files, file("b", Kept)),
                One(Changes),
                One(file("c", Kept))
            ]
        );
        panel.open(file("d", Preview));
        panel.open_beside(file("e", Preview));
        assert_eq!(
            panel.current(),
            Some(&Pair(file("d", Kept), file("e", Preview)))
        );
        panel.open_beside(file("c", Preview));
        assert_eq!(
            panel.current(),
            Some(&Pair(file("d", Kept), file("c", Kept)))
        );
        assert_eq!(panel.tabs().filter(|tab| tab.is_preview()).count(), 1);
        assert_eq!(panel.close(&file("c", Preview)), StillOpen);
        assert_eq!(panel.current(), Some(&One(file("d", Kept))));
    }

    #[test]
    fn closing_a_half_keeps_its_partner_and_closing_a_slot_preserves_the_nearest_selection() {
        let mut panel = SidePanel::default();
        panel.open(Plan);
        panel.open(Files);
        panel.open_beside(Changes);
        panel.open(Helpers);
        assert_eq!(panel.close(&Plan), StillOpen);
        assert_eq!(panel.current(), Some(&One(Helpers)));
        assert_eq!(panel.close(&Helpers), StillOpen);
        assert_eq!(panel.current(), Some(&Pair(Files, Changes)));
        assert_eq!(panel.close(&Files), StillOpen);
        assert_eq!(panel.current(), Some(&One(Changes)));
        panel.open_beside(Follow);
        assert!(panel.follows_agent());
        panel.open(SideChat);
        assert!(panel.follows_agent());
        assert_eq!(panel.close(&Follow), StillOpen);
        assert!(!panel.follows_agent());
        panel.open(Changes);
        assert_eq!(panel.close(&Changes), StillOpen);
        assert_eq!(panel.current(), Some(&One(SideChat)));
        assert_eq!(panel.close(&SideChat), ClosedLast);
        assert_eq!(panel, SidePanel::default());
    }

    #[test]
    fn availability_unpairs_views_and_never_opens_a_fallback() {
        let mut panel = SidePanel::default();
        panel.open(Plan);
        panel.open_beside(SideChat);
        panel.open(Helpers);
        panel.open_beside(Helper(HelperId::new("reader".into())));
        panel.keep_available(false, true, false);
        assert_eq!(panel.slots, [One(SideChat)]);
        panel.keep_available(false, false, false);
        assert!(panel.slots.is_empty());
        panel.open(Changes);
        panel.open_beside(Plan);
        panel.keep_available(false, false, false);
        assert_eq!(panel.slots, [One(Changes)]);
    }
}
