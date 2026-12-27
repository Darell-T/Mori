use std::path::Path;

use gpui::{App, Entity};

use crate::{pull_page::PullPage, pulls_page::PullsPage, threads::PullPageId};

pub(super) struct PullRequests {
    list: Entity<PullsPage>,
    pages: Vec<Entity<PullPage>>,
}

impl PullRequests {
    pub(super) fn new(list: Entity<PullsPage>) -> Self {
        Self {
            list,
            pages: Vec::new(),
        }
    }

    pub(super) fn list(&self) -> &Entity<PullsPage> {
        &self.list
    }

    pub(super) fn pages(&self) -> &[Entity<PullPage>] {
        &self.pages
    }

    pub(super) fn page(&self, PullPageId(index): PullPageId) -> &Entity<PullPage> {
        &self.pages[index]
    }

    pub(super) fn find(&self, folder: &Path, number: u32, cx: &App) -> Option<PullPageId> {
        let index = self.pages.iter().position(|page| {
            let page = page.read(cx);
            page.pull().number == number && page.folder() == folder
        });
        index.map(PullPageId)
    }

    pub(super) fn add(&mut self, page: Entity<PullPage>) -> PullPageId {
        self.pages.push(page);
        PullPageId(self.pages.len() - 1)
    }
}
