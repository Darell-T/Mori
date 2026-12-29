use gpui::Window;

use crate::{
    motion::{Glide, Presence},
    project_block::ProjectBlocks,
    sidebar::Section,
    ui,
};

pub(super) struct SidebarState {
    scroll: Glide,
    blocks: ProjectBlocks,
    shown: Presence,
    folded: Vec<Section>,
    expanded: Vec<Section>,
}

impl SidebarState {
    pub(super) fn new(is_open: bool) -> Self {
        Self {
            scroll: Glide::new(),
            blocks: ProjectBlocks::default(),
            shown: Presence::new(is_open),
            folded: Vec::new(),
            expanded: Vec::new(),
        }
    }

    pub(super) fn is_open(&self) -> bool {
        self.shown.is_visible()
    }

    pub(super) fn toggle(&mut self) {
        self.shown.set_visible(!self.is_open());
    }

    pub(super) fn progress(&self, window: &mut Window) -> f32 {
        self.shown.progress(window)
    }

    pub(super) fn scroll(&self) -> &Glide {
        &self.scroll
    }

    pub(super) fn blocks(&self) -> &ProjectBlocks {
        &self.blocks
    }

    pub(super) fn folded(&self) -> &[Section] {
        &self.folded
    }

    pub(super) fn expanded(&self) -> &[Section] {
        &self.expanded
    }

    pub(super) fn toggle_section(&mut self, section: Section) {
        ui::toggle_item(&mut self.folded, section);
    }

    pub(super) fn unfold(&mut self, section: &Section) {
        self.folded.retain(|folded| folded != section);
    }

    pub(super) fn toggle_older(&mut self, section: Section) {
        ui::toggle_item(&mut self.expanded, section);
    }
}
