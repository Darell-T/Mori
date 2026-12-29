use gpui::ScrollHandle;

use crate::{
    pulls_page::Opening,
    threads::{Place, Tab, ThreadId},
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ScreenChange {
    Changed,
    Unchanged,
}

pub(crate) struct Tabs {
    open: Vec<Tab>,
    in_front: usize,
    scroll: ScrollHandle,
}

impl Tabs {
    pub(crate) fn new(place: Place) -> Self {
        Self {
            open: vec![Tab::new(place)],
            in_front: 0,
            scroll: ScrollHandle::new(),
        }
    }

    pub(crate) fn place(&self) -> Place {
        self.front().place()
    }

    pub(crate) fn front(&self) -> &Tab {
        &self.open[self.in_front]
    }

    pub(crate) fn front_mut(&mut self) -> &mut Tab {
        &mut self.open[self.in_front]
    }

    pub(crate) fn front_index(&self) -> usize {
        self.in_front
    }

    pub(crate) fn places(&self) -> impl Iterator<Item = Place> {
        self.open.iter().map(Tab::place)
    }

    pub(crate) fn scroll(&self) -> &ScrollHandle {
        &self.scroll
    }

    pub(crate) fn scroll_to_front(&self) {
        self.scroll.scroll_to_item(self.in_front);
    }

    pub(crate) fn go_to(&mut self, place: Place) {
        match self.index_of(place) {
            Some(index) => self.in_front = index,
            None => self.front_mut().go(place),
        }
    }

    pub(crate) fn add_in_front(&mut self, place: Place) {
        self.open.push(Tab::new(place));
        self.in_front = self.open.len() - 1;
    }

    pub(crate) fn open(&mut self, place: Place, opening: Opening) -> ScreenChange {
        match (opening, self.index_of(place)) {
            (Opening::Here, _) => self.front_mut().go(place),
            (Opening::Behind, Some(_)) => return ScreenChange::Unchanged,
            (Opening::Behind, None) => {
                self.open.push(Tab::new(place));
                return ScreenChange::Unchanged;
            }
            (Opening::InFront, Some(index)) => self.in_front = index,
            (Opening::InFront, None) => self.add_in_front(place),
        }
        ScreenChange::Changed
    }

    pub(crate) fn select(&mut self, index: usize) {
        self.in_front = index.min(self.open.len() - 1);
    }

    pub(crate) fn close(&mut self, index: usize) {
        if self.open.len() == 1 {
            self.open[0] = Tab::new(Place::Home);
        } else if index < self.open.len() {
            self.open.remove(index);
            if self.in_front >= index && self.in_front > 0 {
                self.in_front -= 1;
            }
        }
    }

    pub(crate) fn forget(&mut self, id: ThreadId) {
        for tab in &mut self.open {
            tab.forget(id);
        }
    }

    fn index_of(&self, place: Place) -> Option<usize> {
        self.places().position(|open| open == place)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::threads::PullPageId;

    fn tabs_at(places: &[Place]) -> Tabs {
        let mut tabs = Tabs::new(places[0]);
        for &place in &places[1..] {
            tabs.add_in_front(place);
        }
        tabs
    }

    fn all(tabs: &Tabs) -> (Vec<Place>, usize) {
        (tabs.places().collect(), tabs.front_index())
    }

    #[test]
    fn opening_here_navigates_active_tab_and_preserves_back_history() {
        let mut tabs = tabs_at(&[Place::Home, Place::PullRequests]);
        let change = tabs.open(Place::PullRequest(PullPageId(7)), Opening::Here);
        assert_eq!(change, ScreenChange::Changed);
        assert_eq!(
            all(&tabs),
            (vec![Place::Home, Place::PullRequest(PullPageId(7))], 1)
        );
        tabs.front_mut().back();
        assert_eq!(tabs.place(), Place::PullRequests);
    }

    #[test]
    fn opening_behind_deduplicates_tabs_without_switching_focus() {
        let mut tabs = Tabs::new(Place::PullRequests);
        for number in [3, 4, 3] {
            let change = tabs.open(Place::PullRequest(PullPageId(number)), Opening::Behind);
            assert_eq!(change, ScreenChange::Unchanged);
        }
        assert_eq!(
            all(&tabs),
            (
                vec![
                    Place::PullRequests,
                    Place::PullRequest(PullPageId(3)),
                    Place::PullRequest(PullPageId(4)),
                ],
                0
            )
        );
    }

    #[test]
    fn opening_in_front_reuses_existing_tab_or_appends_one() {
        let mut tabs = tabs_at(&[Place::PullRequests, Place::PullRequest(PullPageId(3))]);
        tabs.select(0);
        tabs.open(Place::PullRequest(PullPageId(3)), Opening::InFront);
        assert_eq!((tabs.places().count(), tabs.front_index()), (2, 1));
        let change = tabs.open(Place::PullRequest(PullPageId(9)), Opening::InFront);
        assert_eq!(change, ScreenChange::Changed);
        assert_eq!(
            (tabs.place(), tabs.front_index()),
            (Place::PullRequest(PullPageId(9)), 2)
        );
    }

    #[test]
    fn closing_the_only_tab_leaves_a_new_thread() {
        let mut tabs = Tabs::new(Place::Settings);
        tabs.close(0);
        assert_eq!(all(&tabs), (vec![Place::Home], 0));
    }

    #[test]
    fn closing_a_tab_before_the_one_in_front_keeps_your_place() {
        let mut tabs = tabs_at(&[Place::Home, Place::Settings, Place::PullRequests]);
        tabs.close(0);
        assert_eq!(tabs.place(), Place::PullRequests);
        tabs.close(1);
        assert_eq!(tabs.place(), Place::Settings);
    }
}
