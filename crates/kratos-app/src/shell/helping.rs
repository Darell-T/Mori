use std::time::SystemTime;

use gpui::{
    AnyElement, Context, IntoElement as _, ParentElement as _, SharedString, Styled as _, Window,
    div, px,
};
use kratos_protocol::HelperId;

use super::{Shell, side_chat::SideBox};
use crate::{
    agent::Act,
    helper_bar::most_pressing,
    helper_panel::{Contents, helpers_chat, helpers_talk},
    helper_tiles::{HelperAct, Room, Tile, Waits},
    helpers::{Helper, HelperOrigin},
    side_panel::PanelTab,
    theme::Backing,
    threads::{Thread, ThreadId},
};

fn waits_for(chat: &Thread) -> Waits {
    match chat.wish() {
        Some(wish) => Waits::Approval(wish),
        None if chat.open_question().is_some() => Waits::Answer,
        None => Waits::Nothing,
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) enum Steering {
    #[default]
    Nothing,
    WaitsForItsChat {
        helper: HelperId,
        written: SharedString,
    },
}

const SHORT_WINDOW: f32 = 640.;
const NARROW_CHAT: f32 = 620.;

impl Shell {
    fn helper_room(&self, thread: &Thread, window: &Window) -> Room {
        if self.asks_at_composer(thread) {
            Room::BehindMessageBox
        } else if self.chat_width(window) < NARROW_CHAT {
            Room::NamesOnly
        } else if window.viewport_size().height < px(SHORT_WINDOW)
            || self.panes.dock.is_panel_open()
        {
            Room::Little
        } else {
            Room::Plenty
        }
    }

    pub(super) fn sync_helpers(
        &self,
        behind_chat: Backing,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let folder = &self.panes.folder;
        let current = self.current();
        let tiles = current.map(|thread| {
            let tiles = thread.helpers.above_message_box(folder);
            self.with_reviewer_waiting(thread, self.with_what_they_wait_for(tiles))
        });
        let room = current.map_or(Room::Plenty, |thread| self.helper_room(thread, window));
        let frosted = self.backdrop.frosted();
        self.helper_tiles.update(cx, |shown, _| {
            shown.show(tiles.unwrap_or_default(), room, behind_chat, frosted);
        });
        let mut tabs = self
            .panes
            .panel
            .current()
            .into_iter()
            .flat_map(|slot| slot.tabs());
        for panel in &self.helper_panels {
            let contents = tabs
                .next()
                .map_or(Contents::Nothing, |tab| self.helper_contents(tab));
            panel.update(cx, |panel, _| panel.show(contents));
        }
        let pressing = self.helper_for_bar();
        self.helper_bar.update(cx, |bar, _| bar.show(pressing));
    }

    fn helper_for_bar(&self) -> Option<Tile> {
        let elsewhere = self
            .helpers_here()
            .into_iter()
            .filter(|tile| !self.is_on_show(&PanelTab::Helper(tile.id.clone())))
            .collect();
        most_pressing(elsewhere, SystemTime::now())
    }

    pub(super) fn has_helpers(&self) -> bool {
        [self.current(), self.side_chat()]
            .into_iter()
            .flatten()
            .any(|thread| !thread.helpers.is_empty())
    }

    fn with_helper(&self, id: &HelperId) -> Option<(&Thread, &Helper)> {
        [self.current(), self.side_chat()]
            .into_iter()
            .flatten()
            .find_map(|thread| Some((thread, thread.helpers.get(id)?)))
    }

    pub(super) fn helper_chat(&self, id: &HelperId) -> Option<&Thread> {
        self.threads.iter().find(|thread| {
            thread.kind.is_helper()
                && thread
                    .remote()
                    .is_some_and(|remote| remote.as_str() == id.as_str())
        })
    }

    pub(super) fn helper_chat_on_screen(&self) -> Option<&Thread> {
        if !self.panes.dock.is_panel_open() || !self.panes.panel.shows_its_tabs() {
            return None;
        }
        if self.panes.side_box == SideBox::SideChat && self.shows_side_chat() {
            return None;
        }
        self.panes
            .panel
            .current()?
            .tabs()
            .filter_map(|tab| match tab {
                PanelTab::Helper(id) => self.helper_chat(id),
                _ => None,
            })
            .max_by_key(|chat| self.panes.side_box == SideBox::Helper(chat.id))
    }

    pub(super) fn helper_id_of(&self, id: ThreadId) -> Option<HelperId> {
        let thread = self.thread(id).filter(|thread| thread.kind.is_helper())?;
        Some(HelperId::new(thread.remote()?.as_str().to_owned()))
    }

    pub(super) fn is_helper_of_open_chat(&self, id: ThreadId) -> bool {
        let is_helper = self.helper_id_of(id).is_some();
        let parent = self.threads.parent_of(id).map(|parent| parent.id);
        is_helper && parent.is_some() && parent == self.current().map(|thread| thread.id)
    }

    pub(super) fn needs_you_from(&self, thread: &Thread) -> bool {
        let is_reachable = !thread.kind.is_helper() || self.threads.parent_of(thread.id).is_some();
        is_reachable && thread.needs_you()
    }

    fn with_what_they_wait_for(&self, mut tiles: Vec<Tile>) -> Vec<Tile> {
        let in_panel = self.helper_chat_on_screen().map(|chat| chat.id);
        for tile in &mut tiles {
            if let Some(chat) = self.helper_chat(&tile.id) {
                tile.waits = match waits_for(chat) {
                    Waits::Approval(_) if in_panel == Some(chat.id) => Waits::ApprovalInPanel,
                    waits => waits,
                };
                tile.advisor = self.advisor_display_for(chat);
                tile.telemetry.context = chat.context;
                tile.telemetry.effort = chat.known_effort();
            }
        }
        tiles
    }

    pub(super) fn helpers_here(&self) -> Vec<Tile> {
        match self.helper_contents(&PanelTab::Helpers) {
            Contents::All(tiles) => tiles,
            Contents::Nothing | Contents::One(_) => Vec::new(),
        }
    }

    pub(super) fn helper_here(&self, id: &HelperId) -> Option<Tile> {
        let (_, helper) = self.with_helper(id)?;
        let tile = helper.tile(&self.panes.folder);
        self.with_what_they_wait_for(vec![tile]).pop()
    }

    fn helper_contents(&self, view: &PanelTab) -> Contents {
        let folder = &self.panes.folder;
        match view {
            PanelTab::Helpers => {
                let tiles = [self.current(), self.side_chat()]
                    .into_iter()
                    .flatten()
                    .flat_map(|thread| thread.helpers.all(folder))
                    .collect();
                Contents::All(self.with_what_they_wait_for(tiles))
            }
            PanelTab::Helper(id) => self
                .with_helper(id)
                .map_or(Contents::Nothing, |(_, helper)| {
                    Contents::One(Box::new(helper.tile(folder)))
                }),
            _ => Contents::Nothing,
        }
    }

    pub(super) fn show_helpers(
        &mut self,
        view: PanelTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.panes.steering = Steering::Nothing;
        if let PanelTab::Helper(id) = &view {
            self.load_helper_chat(id, cx);
            if let Some(chat) = self.helper_chat(id) {
                chat.transcript.scroll_to_bottom();
            }
            self.panes.steering = Steering::WaitsForItsChat {
                helper: id.clone(),
                written: self.reply.read(cx).value(),
            };
        }
        self.show_tab(view);
        self.panes.helper_scroll[0].scroll_to_bottom();
        self.settle_steering(window, cx);
        cx.notify();
    }

    pub(super) fn settle_steering(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Steering::WaitsForItsChat { helper, written } = &self.panes.steering else {
            return;
        };
        let is_writing_elsewhere = self.reply.read(cx).value() != *written;
        if is_writing_elsewhere || !self.is_on_show(&PanelTab::Helper(helper.clone())) {
            self.panes.steering = Steering::Nothing;
            return;
        }
        let Some(chat) = self.helper_chat(helper).map(|chat| chat.id) else {
            return;
        };
        self.panes.steering = Steering::Nothing;
        self.select_side_box(SideBox::Helper(chat), window, cx);
        self.side_reply
            .update(cx, |reply, cx| crate::text_box::type_in(reply, window, cx));
    }

    pub(super) fn hear_helpers(
        &mut self,
        act: &HelperAct,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match act {
            HelperAct::Open(id) => self.show_helpers(PanelTab::Helper(id.clone()), window, cx),
            HelperAct::Answer(id, answer) => {
                if let Some(chat) = self.helper_chat(id).map(|chat| chat.id) {
                    self.answer_waiting(chat, *answer, cx);
                    cx.notify();
                }
            }
            HelperAct::OpenAll => self.show_helpers(PanelTab::Helpers, window, cx),
            HelperAct::Stop(id) => self.stop_helper(id, cx),
        }
    }

    pub(super) fn stop_helper(&mut self, id: &HelperId, cx: &mut Context<Self>) {
        if let Some(chat) = self.helper_chat(id).map(|chat| chat.id) {
            self.stop_turn(chat, cx);
            return;
        }
        let origin = self.with_helper(id).map(|(_, helper)| helper.origin());
        if origin != Some(HelperOrigin::KratosThread) {
            return;
        }
        let remote = kratos_protocol::ThreadId::new(id.as_str().to_owned());
        self.spawn_engine(
            cx,
            move |engine| engine.stop(&remote),
            |_, stopped, _| {
                if let Err(error) = stopped {
                    eprintln!("kratos: the helper was not stopped: {error}");
                }
            },
        );
    }

    pub(super) fn follow_open_helper(&self) {
        for scroll in &self.panes.helper_scroll {
            if scroll.is_at_end() {
                scroll.scroll_to_bottom();
            }
        }
    }

    pub(super) fn helpers_view(
        &self,
        index: usize,
        tab: &PanelTab,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let panel = self.helper_panels[index].clone();
        match self.helper_contents(tab) {
            Contents::Nothing => None,
            Contents::All(_) => Some(panel.into_any_element()),
            Contents::One(tile) => {
                let (thread, helper) = self.with_helper(&tile.id)?;
                if let Some(chat) = self.helper_chat(&tile.id) {
                    let composer = self.side_composer(Some(chat), window, cx);
                    let chat = helpers_chat(helper, self.side_conversation(chat, composer, cx));
                    let view = div().size_full().flex().flex_col().child(panel).child(chat);
                    return Some(view.into_any_element());
                }
                let (chat, id) = (thread.id, tile.id.clone());
                let act = Self::callback2(cx, move |shell, _: usize, act, window, cx| {
                    shell.act_on_helper((chat, &id), act, window, cx);
                });
                let mut scope = self.scope_of(thread, &act);
                scope.selection = None;
                let talk = helpers_talk(helper, &self.panes.helper_scroll[index], &scope);
                let view = div().size_full().flex().flex_col().child(panel).child(talk);
                Some(view.into_any_element())
            }
        }
    }

    fn act_on_helper(
        &mut self,
        (chat, id): (ThreadId, &HelperId),
        act: Act,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let helper = self
            .thread_mut(chat)
            .and_then(|thread| thread.helpers.get_mut(id));
        match (act, helper) {
            (Act::Toggle(step), Some(helper)) => helper.turn.toggle(step),
            (
                act @ (Act::OpenLink(_)
                | Act::OpenSnippet { .. }
                | Act::SeePictures(_)
                | Act::OpenHelper(_)
                | Act::CopyText { .. }),
                _,
            ) => self.act_in_thread(chat, (usize::MAX, act), window, cx),
            _ => {}
        }
        cx.notify();
    }
}
