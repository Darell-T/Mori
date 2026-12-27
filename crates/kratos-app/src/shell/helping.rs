use gpui::{
    AnyElement, Context, IntoElement as _, ParentElement as _, Styled as _, Window, div, px,
};
use kratos_protocol::HelperId;

use super::Shell;
use crate::{
    agent::Act,
    approval_box,
    helper_panel::{Contents, helpers_chat, helpers_talk},
    helper_tiles::{HelperAct, Room, Tile, Waits},
    helpers::Helper,
    side_panel::PanelView,
    theme::{self, Backing},
    threads::{Thread, ThreadId},
};

fn waits_for(chat: &Thread) -> Waits {
    match chat.wish() {
        Some(wish) => Waits::Approval(wish),
        None if chat.open_question().is_some() => Waits::Answer,
        None => Waits::Nothing,
    }
}

impl Thread {
    pub(super) fn wish(&self) -> Option<approval_box::Wish> {
        let (_, approvals) = self.waiting_approvals()?;
        approvals.first().map(|approval| {
            let folder = self.workspace.working_folder();
            approval_box::wish(approval, folder, &self.workspace.place_label())
        })
    }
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
            self.with_what_they_wait_for(tiles)
        });
        let room = current.map_or(Room::Plenty, |thread| self.helper_room(thread, window));
        let color = current.map_or_else(theme::text, |thread| self.agent_color(thread));
        self.helper_tiles.update(cx, |shown, _| {
            shown.show(tiles.unwrap_or_default(), room, (color, behind_chat));
        });
        let contents = self.helper_contents(self.panes.drawn_view());
        self.helper_panel
            .update(cx, |panel, _| panel.show(contents, color));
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
        let Some(PanelView::Helper(id)) = self.panes.dock.view() else {
            return None;
        };
        self.with_helper(id)?;
        self.helper_chat(id)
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
            }
        }
        tiles
    }

    fn helper_contents(&self, view: &PanelView) -> Contents {
        let folder = &self.panes.folder;
        match view {
            PanelView::Tabs => Contents::Nothing,
            PanelView::AllHelpers => {
                let tiles = self
                    .current()
                    .map(|thread| self.with_what_they_wait_for(thread.helpers.all(folder)))
                    .unwrap_or_default();
                if tiles.is_empty() {
                    Contents::Nothing
                } else {
                    Contents::All(tiles)
                }
            }
            PanelView::Helper(id) => self
                .with_helper(id)
                .map_or(Contents::Nothing, |(_, helper)| {
                    Contents::One(Box::new(helper.tile(folder)))
                }),
        }
    }

    pub(super) fn is_showing_helpers(&self) -> bool {
        self.panes
            .dock
            .view()
            .is_some_and(|view| self.helper_contents(view) != Contents::Nothing)
    }

    pub(super) fn show_helpers(&mut self, view: PanelView, cx: &mut Context<Self>) {
        if let PanelView::Helper(id) = &view {
            self.load_helper_chat(id, cx);
            if let Some(chat) = self.helper_chat(id) {
                chat.transcript.scroll_to_bottom();
            }
        }
        self.panes.helper_scroll.scroll_to_bottom();
        self.panes.dock.open_panel(view);
        cx.notify();
    }

    pub(super) fn hear_helpers(&mut self, act: &HelperAct, cx: &mut Context<Self>) {
        match act {
            HelperAct::Open(id) => self.show_helpers(PanelView::Helper(id.clone()), cx),
            HelperAct::Answer(id, answer) => {
                if let Some(chat) = self.helper_chat(id).map(|chat| chat.id) {
                    self.answer_waiting(chat, *answer, cx);
                    cx.notify();
                }
            }
            HelperAct::OpenAll => self.show_helpers(PanelView::AllHelpers, cx),
            HelperAct::Close => {
                self.panes.dock.close_panel();
                cx.notify();
            }
        }
    }

    pub(super) fn follow_open_helper(&self) {
        if self.panes.helper_scroll.is_at_end() {
            self.panes.helper_scroll.scroll_to_bottom();
        }
    }

    pub(super) fn helpers_view(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let panel = self.helper_panel.clone();
        match self.helper_contents(self.panes.drawn_view()) {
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
                let talk = helpers_talk(helper, &self.panes.helper_scroll, &scope);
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
