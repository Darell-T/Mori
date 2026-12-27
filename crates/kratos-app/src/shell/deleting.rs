use std::time::Duration;

use gpui::{AppContext as _, Context, FocusHandle, SharedString, Task, Window};
use kratos_api_client::ClientError;

use super::{Overlay, Shell};
use crate::{
    deleted::{DeletedChat, DeletedChats, Note, Return, UndoAction, UndoCard},
    engine::{Engine, Saved},
    motion,
    threads::{Place, Thread, ThreadId},
};

const TIME_TO_UNDO: Duration = Duration::from_secs(8);
const REFUSED: u16 = 409;

enum CardTime {
    Paused,
    RunningOut { _timer: Task<()> },
}

enum Stage {
    Deleting,
    Deleted(CardTime),
    UndoAsked,
}

struct Removed {
    thread: Thread,
    side_chat: Option<Thread>,
    row: usize,
    on_screen: OnScreen,
    stage: Stage,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OnScreen {
    Shown,
    Elsewhere,
}

#[derive(Default)]
enum Last {
    #[default]
    Nothing,
    Fading {
        id: ThreadId,
        _fade: Task<()>,
    },
    Removed(Box<Removed>),
    Failed {
        title: SharedString,
        note: Note,
        time: CardTime,
    },
}

pub(super) struct Deleting {
    last: Last,
    undo: FocusHandle,
}

impl Deleting {
    pub(super) fn new(undo: FocusHandle) -> Self {
        Self {
            last: Last::Nothing,
            undo,
        }
    }

    pub(super) fn is_fading(&self, id: ThreadId) -> bool {
        matches!(self.last, Last::Fading { id: fading, .. } if fading == id)
    }

    pub(super) fn card(&self) -> Option<UndoCard> {
        let (title, note) = match &self.last {
            Last::Nothing | Last::Fading { .. } => return None,
            Last::Removed(removed) => {
                let note = match removed.stage {
                    Stage::Deleting | Stage::Deleted(_) => Note::Deleted,
                    Stage::UndoAsked => Note::ComingBack,
                };
                (removed.thread.title.clone(), note)
            }
            Last::Failed { title, note, .. } => (title.clone(), *note),
        };
        Some(UndoCard {
            title,
            note,
            focus: self.undo.clone(),
        })
    }

    fn removed(&mut self, id: ThreadId) -> Option<&mut Removed> {
        match &mut self.last {
            Last::Removed(removed) if removed.thread.id == id => Some(removed),
            _ => None,
        }
    }

    fn set_card_time(&mut self, new: CardTime) {
        match &mut self.last {
            Last::Failed { time, .. } => *time = new,
            Last::Removed(removed) => {
                if let Stage::Deleted(time) = &mut removed.stage {
                    *time = new;
                }
            }
            Last::Nothing | Last::Fading { .. } => {}
        }
    }

    fn take_removed(&mut self) -> Option<Removed> {
        match std::mem::take(&mut self.last) {
            Last::Removed(removed) => Some(*removed),
            other => {
                self.last = other;
                None
            }
        }
    }
}

impl Shell {
    pub(super) fn delete_thread(
        &mut self,
        id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            self.overlay,
            Overlay::ThreadMenu(target) | Overlay::Renaming(target, _) if target == id
        ) {
            self.overlay = Overlay::None;
        }
        self.finish_fading(window, cx);
        self.forget_last_deleted();
        if self.thread(id).is_some_and(Thread::is_working) {
            self.fail_to_delete(id, Note::StillWorking, window, cx);
            return;
        }
        let fade = cx.spawn_in(window, async move |shell, cx| {
            cx.background_executor().timer(motion::FADE_OUT).await;
            shell
                .update_in(cx, |shell, window, cx| shell.finish_fading(window, cx))
                .ok();
        });
        self.deleting.last = Last::Fading { id, _fade: fade };
        if cx.reduce_motion() {
            self.finish_fading(window, cx);
        }
        cx.notify();
    }

    fn finish_fading(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Last::Fading { id, .. } = self.deleting.last else {
            return;
        };
        self.deleting.last = Last::Nothing;
        let Some(row) = self.threads.row_of(id) else {
            return;
        };
        let left = self.place();
        let on_screen = if left == Place::Thread(id) {
            OnScreen::Shown
        } else {
            OnScreen::Elsewhere
        };
        if let Some(next) = self.chat_beside(id)
            && on_screen == OnScreen::Shown
        {
            self.tabs.front_mut().replace(Place::Thread(next));
        }
        let side_chat = self.threads.side_chat_about(id).map(|thread| thread.id);
        let Some(thread) = self.threads.take(id) else {
            return;
        };
        let side_chat = side_chat.and_then(|side| self.threads.take(side));
        self.tabs.forget(id);
        self.deleting.last = Last::Removed(Box::new(Removed {
            thread,
            side_chat,
            row,
            on_screen,
            stage: Stage::Deleting,
        }));
        self.finish_navigation(left, window, cx);
        self.delete_in_engine(id, window, cx);
    }

    fn chat_beside(&self, id: ThreadId) -> Option<ThreadId> {
        let folder = self.thread(id)?.workspace.folder();
        let chats: Vec<_> = self.threads.listed().collect();
        let here = chats.iter().position(|thread| thread.id == id)?;
        let (before, after) = (&chats[..here], &chats[here + 1..]);
        let mut nearest = after.iter().chain(before.iter().rev());
        nearest
            .clone()
            .find(|thread| thread.workspace.folder() == folder)
            .or_else(|| nearest.next())
            .map(|thread| thread.id)
    }

    fn delete_in_engine(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let engine = self.engine.connected().cloned();
        let Some(removed) = self.deleting.removed(id) else {
            return;
        };
        let Some(chat) = removed.thread.remote().cloned() else {
            self.deleted_in_engine(id, Ok(()), window, cx);
            return;
        };
        let Some(engine) = engine else {
            self.deleted_in_engine(id, Err(Note::NotDeleted), window, cx);
            return;
        };
        let side_chat = removed
            .side_chat
            .as_ref()
            .and_then(|side| side.remote().cloned());
        let deleted = cx.background_spawn(async move {
            engine.archive(&chat).map_err(|error| why_not(&error))?;
            if let Some(Err(error)) = side_chat.map(|side| engine.archive(&side)) {
                eprintln!("kratos: the side chat was not archived: {error}");
            }
            Ok(())
        });
        cx.spawn_in(window, async move |shell, cx| {
            let deleted = deleted.await;
            shell
                .update_in(cx, |shell, window, cx| {
                    shell.deleted_in_engine(id, deleted, window, cx);
                })
                .ok();
        })
        .detach();
    }

    fn deleted_in_engine(
        &mut self,
        id: ThreadId,
        deleted: Result<(), Note>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(removed) = self.deleting.removed(id) else {
            return;
        };
        let undo_asked = matches!(removed.stage, Stage::UndoAsked);
        if let Err(note) = deleted {
            self.put_back(window, cx);
            if !undo_asked {
                self.fail_to_delete(id, note, window, cx);
            }
            return;
        }
        removed.stage = Stage::Deleted(CardTime::Paused);
        self.load_deleted_chats(cx);
        if undo_asked {
            self.undo_delete(window, cx);
        } else {
            self.leave_soon(window, cx);
        }
        cx.notify();
    }

    fn fail_to_delete(
        &mut self,
        id: ThreadId,
        note: Note,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(title) = self.thread(id).map(|thread| thread.title.clone()) else {
            return;
        };
        self.deleting.last = Last::Failed {
            title,
            note,
            time: CardTime::Paused,
        };
        self.leave_soon(window, cx);
        cx.notify();
    }

    fn put_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(removed) = self.deleting.take_removed() else {
            return;
        };
        let id = removed.thread.id;
        self.threads.put_back(removed.row, removed.thread);
        if let Some(side_chat) = removed.side_chat {
            self.threads.add_last(side_chat);
        }
        if removed.on_screen == OnScreen::Shown {
            self.navigate_to(Place::Thread(id), window, cx);
        }
        cx.notify();
    }

    pub(super) fn handle_undo_action(
        &mut self,
        action: UndoAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            UndoAction::Undo => self.undo_delete(window, cx),
            UndoAction::Hover(true) => self.deleting.set_card_time(CardTime::Paused),
            UndoAction::Hover(false) => self.leave_soon(window, cx),
        }
    }

    fn undo_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let engine = self.engine.connected().cloned();
        let Last::Removed(removed) = &mut self.deleting.last else {
            return;
        };
        let stage = std::mem::replace(&mut removed.stage, Stage::UndoAsked);
        cx.notify();
        if !matches!(stage, Stage::Deleted(_)) {
            return;
        }
        let chats: Vec<_> = std::iter::once(&removed.thread)
            .chain(&removed.side_chat)
            .filter_map(|thread| thread.remote().cloned())
            .collect();
        if chats.is_empty() {
            self.put_back(window, cx);
            return;
        }
        let id = removed.thread.id;
        let restored = cx.background_spawn(async move {
            let engine = engine?;
            let mut chats = chats.iter();
            engine.restore(chats.next()?).ok()?;
            for side_chat in chats {
                engine.restore(side_chat).ok()?;
            }
            Some(())
        });
        cx.spawn_in(window, async move |shell, cx| {
            let restored = restored.await;
            shell
                .update_in(cx, |shell, window, cx| {
                    shell.undone(id, restored, window, cx);
                })
                .ok();
        })
        .detach();
    }

    fn undone(
        &mut self,
        id: ThreadId,
        restored: Option<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(removed) = self.deleting.removed(id) else {
            return;
        };
        if restored.is_some() {
            self.put_back(window, cx);
        } else {
            let title = removed.thread.title.clone();
            self.forget_last_deleted();
            self.deleting.last = Last::Failed {
                title,
                note: Note::NotBroughtBack,
                time: CardTime::Paused,
            };
            self.leave_soon(window, cx);
        }
        self.load_deleted_chats(cx);
        cx.notify();
    }

    fn leave_soon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let timer = cx.spawn_in(window, async move |shell, cx| {
            loop {
                cx.background_executor().timer(TIME_TO_UNDO).await;
                let left = shell.update_in(cx, |shell, window, cx| shell.leave(window, cx));
                if left.unwrap_or(true) {
                    return;
                }
            }
        });
        self.deleting
            .set_card_time(CardTime::RunningOut { _timer: timer });
    }

    fn leave(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let is_waiting = match &self.deleting.last {
            Last::Nothing | Last::Fading { .. } => return true,
            Last::Removed(removed) => {
                !matches!(removed.stage, Stage::Deleted(_)) || self.deleting.undo.is_focused(window)
            }
            Last::Failed { .. } => false,
        };
        if !is_waiting {
            self.forget_last_deleted();
            cx.notify();
        }
        !is_waiting
    }

    fn forget_last_deleted(&mut self) {
        if let Some(removed) = self.deleting.take_removed() {
            self.engine.stop_following(removed.thread.id);
            if let Some(side_chat) = removed.side_chat {
                self.engine.stop_following(side_chat.id);
            }
        }
        self.deleting.last = Last::Nothing;
    }

    pub(super) fn load_deleted_chats(&mut self, cx: &mut Context<Self>) {
        if self.place() != Place::Settings {
            return;
        }
        let Some(engine) = self.engine.connected().cloned() else {
            self.settings.deleted_chats = DeletedChats::Unavailable;
            return;
        };
        cx.spawn(async move |shell, cx| {
            let deleted = cx
                .background_spawn(async move { engine.deleted_threads() })
                .await;
            shell
                .update(cx, |shell, cx| {
                    shell.settings.deleted_chats = match deleted {
                        Ok(deleted) => DeletedChats::Loaded(shell.name_deleted(deleted)),
                        Err(_) => DeletedChats::Unavailable,
                    };
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    fn name_deleted(&self, deleted: Vec<Saved>) -> Vec<DeletedChat> {
        let name = |saved: Saved| {
            let chat = &saved.details.thread;
            let renamed = self
                .looks
                .get(chat.id.as_str())
                .and_then(|look| look.title.clone());
            DeletedChat {
                title: renamed.unwrap_or_else(|| chat.title.clone()).into(),
                saved,
                coming_back: Return::NotAsked,
            }
        };
        deleted.into_iter().map(name).collect()
    }

    pub(super) fn bring_back(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.connected().cloned() else {
            return;
        };
        let Some(chat) = self.settings.deleted_chats.get_mut(row) else {
            return;
        };
        chat.coming_back = Return::OnItsWay;
        let saved = chat.saved.clone();
        if self.can_undo(&saved) {
            self.undo_delete(window, cx);
            return;
        }
        cx.spawn(async move |shell, cx| {
            let (saved, restored) = cx
                .background_spawn(async move {
                    let restored = restore(&engine, &saved);
                    (saved, restored)
                })
                .await;
            shell
                .update(cx, |shell, cx| shell.brought_back(saved, restored, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    fn can_undo(&self, saved: &Saved) -> bool {
        matches!(&self.deleting.last, Last::Removed(removed)
            if removed.thread.remote() == Some(&saved.details.thread.id))
    }

    fn brought_back(
        &mut self,
        saved: Saved,
        restored: Result<(), ClientError>,
        cx: &mut Context<Self>,
    ) {
        let id = saved.details.thread.id.clone();
        if restored.is_ok() {
            let before = self.threads.len();
            self.show_saved_threads(vec![saved], cx);
            let added = self.threads.len() - before;
            self.threads.move_last_to_front(added);
        }
        if let DeletedChats::Loaded(chats) = &mut self.settings.deleted_chats {
            match restored {
                Ok(()) => chats.retain(|chat| chat.saved.details.thread.id != id),
                Err(_) => {
                    for chat in chats {
                        if chat.saved.details.thread.id == id {
                            chat.coming_back = Return::Failed;
                        }
                    }
                }
            }
        }
        cx.notify();
    }
}

fn restore(engine: &Engine, saved: &Saved) -> Result<(), ClientError> {
    engine.restore(&saved.details.thread.id)
}

fn why_not(error: &ClientError) -> Note {
    eprintln!("kratos: the thread was not archived: {error}");
    match error {
        ClientError::Unexpected { status, .. } if *status == REFUSED => Note::StillWorking,
        _ => Note::NotDeleted,
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point, px};
    use serde_json::json;

    use super::*;
    use crate::{
        engine::fake::{FakeEngine, thread_details},
        shell::long_thread::{open_threads, settle},
    };

    const REMOTES: [&str; 3] = ["t", "u", "v"];

    fn with_engine(cx: &mut TestAppContext) -> (Entity<Shell>, FakeEngine, &mut VisualTestContext) {
        cx.executor().allow_parking();
        let engine = FakeEngine::start();
        let (shell, cx) = open_threads(cx, [2, 2, 2]);
        shell.update(cx, |shell, cx| {
            shell.engine.connect(engine.engine());
            for (thread, remote) in shell.threads.iter_mut().zip(REMOTES) {
                thread.set_remote(kratos_protocol::ThreadId::new(remote.into()));
            }
            cx.notify();
        });
        settle(cx);
        (shell, engine, cx)
    }

    fn delete(shell: &Entity<Shell>, id: ThreadId, cx: &mut VisualTestContext) {
        shell.update_in(cx, |shell, window, cx| {
            shell.delete_thread(id, window, cx);
        });
    }

    #[track_caller]
    fn wait_until(
        shell: &Entity<Shell>,
        cx: &mut VisualTestContext,
        is_done: impl Fn(&Shell) -> bool,
    ) {
        for _ in 0..200 {
            cx.run_until_parked();
            if shell.read_with(cx, |shell, _| is_done(shell)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the shell never got there");
    }

    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        let place = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is drawn"));
        cx.simulate_click(place.center(), Modifiers::none());
    }

    fn chats(shell: &Shell) -> Vec<ThreadId> {
        shell.threads.iter().map(|thread| thread.id).collect()
    }

    fn note(shell: &Shell) -> Option<Note> {
        shell.deleting.card().map(|card| card.note)
    }

    fn is_deleted(shell: &Shell) -> bool {
        matches!(&shell.deleting.last, Last::Removed(removed) if matches!(removed.stage, Stage::Deleted(_)))
    }

    #[gpui::test]
    fn undo_puts_a_deleted_chat_back_where_it_was_and_opens_it(cx: &mut TestAppContext) {
        let (shell, engine, cx) = with_engine(cx);
        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(Place::Thread(1), window, cx);
        });
        delete(&shell, 1, cx);
        assert_eq!(shell.read_with(cx, |shell, _| chats(shell)), [0, 1, 2]);
        settle(cx);
        wait_until(&shell, cx, is_deleted);
        shell.read_with(cx, |shell, _| {
            assert_eq!(chats(shell), [0, 2]);
            assert!(shell.place() == Place::Thread(2));
        });
        assert_eq!(engine.sent_to("/api/threads/u/archive").len(), 1);

        settle(cx);
        click("undo-delete", cx);
        wait_until(&shell, cx, |shell| shell.threads.len() == 3);

        shell.read_with(cx, |shell, _| {
            assert_eq!(chats(shell), [0, 1, 2]);
            assert!(shell.place() == Place::Thread(1));
            assert_eq!(note(shell), None);
        });
        assert_eq!(engine.sent_to("/api/threads/u/restore").len(), 1);
    }

    #[gpui::test]
    fn the_undo_card_goes_after_eight_seconds_but_waits_under_the_mouse(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = with_engine(cx);
        delete(&shell, 1, cx);
        settle(cx);
        wait_until(&shell, cx, is_deleted);
        settle(cx);
        let card = cx.debug_bounds("undo-card").expect("the card is drawn");
        cx.simulate_mouse_move(card.center(), None, Modifiers::none());
        cx.executor().advance_clock(TIME_TO_UNDO * 2);
        cx.run_until_parked();
        assert_eq!(
            shell.read_with(cx, |shell, _| note(shell)),
            Some(Note::Deleted)
        );

        cx.simulate_mouse_move(point(px(900.), px(300.)), None, Modifiers::none());
        cx.executor().advance_clock(TIME_TO_UNDO);
        cx.run_until_parked();
        assert_eq!(shell.read_with(cx, |shell, _| note(shell)), None);
        assert_eq!(shell.read_with(cx, |shell, _| chats(shell)), [0, 2]);
    }

    #[gpui::test]
    fn a_chat_the_engine_would_not_delete_comes_back_and_says_why(cx: &mut TestAppContext) {
        let (shell, engine, cx) = with_engine(cx);
        let busy = json!({ "error": "a turn runs in the thread" });
        engine.answer("/api/threads/u/archive", 409, &busy);
        engine.answer("/api/threads/v/archive", 500, &json!({ "error": "disk" }));
        for (id, why) in [(1, Note::StillWorking), (2, Note::NotDeleted)] {
            delete(&shell, id, cx);
            settle(cx);
            wait_until(&shell, cx, |shell| note(shell) == Some(why));
            assert_eq!(shell.read_with(cx, |shell, _| chats(shell)), [0, 1, 2]);
            settle(cx);
            assert!(cx.debug_bounds("undo-delete").is_none());
        }
    }

    #[gpui::test]
    fn settings_lists_deleted_chats_and_brings_one_back(cx: &mut TestAppContext) {
        let (shell, engine, cx) = with_engine(cx);
        let at = "2026-12-20T10:00:00.000Z";
        engine.answer(
            "/api/workspaces",
            200,
            &json!([{ "id": "w", "name": "kratos", "path": "/kratos", "createdAt": at }]),
        );
        let mut old = thread_details("old");
        old["title"] = "Try a lighter theme".into();
        old["archivedAt"] = at.into();
        engine.answer(
            "/api/threads?workspaceId=w",
            200,
            &json!([thread_details("t"), old]),
        );
        engine.answer("/api/threads/old", 200, &old);
        let is_listed = |shell: &Shell| match &shell.settings.deleted_chats {
            DeletedChats::Loaded(chats) => {
                chats.iter().any(|chat| chat.title == "Try a lighter theme")
            }
            _ => false,
        };

        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(Place::Settings, window, cx);
        });
        wait_until(&shell, cx, is_listed);
        engine.answer("/api/threads/old/restore", 500, &json!({ "error": "disk" }));
        shell.update_in(cx, |shell, window, cx| shell.bring_back(0, window, cx));
        wait_until(&shell, cx, |shell| {
            matches!(&shell.settings.deleted_chats, DeletedChats::Loaded(chats)
                if chats[0].coming_back == Return::Failed)
        });

        engine.answer("/api/threads/old/restore", 200, &old);
        shell.update_in(cx, |shell, window, cx| shell.bring_back(0, window, cx));
        wait_until(&shell, cx, |shell| !is_listed(shell));

        shell.read_with(cx, |shell, _| {
            assert_eq!(chats(shell), [3, 0, 1, 2]);
            assert_eq!(shell.threads[0].title, "Try a lighter theme");
        });
    }

    #[gpui::test]
    fn a_renamed_chat_keeps_its_name_when_it_is_deleted_and_brought_back(cx: &mut TestAppContext) {
        let (shell, engine, cx) = with_engine(cx);
        let at = "2026-12-20T10:00:00.000Z";
        engine.answer(
            "/api/workspaces",
            200,
            &json!([{ "id": "w", "name": "kratos", "path": "/kratos", "createdAt": at }]),
        );
        let mut gone = thread_details("u");
        gone["archivedAt"] = at.into();
        engine.answer("/api/threads?workspaceId=w", 200, &json!([gone]));
        engine.answer("/api/threads/u", 200, &gone);
        engine.answer("/api/threads/u/restore", 200, &gone);
        shell.update(cx, |shell, cx| {
            shell.thread_mut(1).expect("the chat").title = "Fix the login".into();
            shell.remember_look(1, cx);
        });
        delete(&shell, 1, cx);
        settle(cx);
        wait_until(&shell, cx, is_deleted);
        shell.update_in(cx, |shell, window, cx| {
            assert_eq!(
                shell.deleting.card().expect("the card").title,
                "Fix the login"
            );
            shell.navigate_to(Place::Settings, window, cx);
        });
        let is_listed = |shell: &Shell| {
            matches!(&shell.settings.deleted_chats, DeletedChats::Loaded(chats)
                if chats.iter().any(|chat| chat.title == "Fix the login"))
        };
        wait_until(&shell, cx, is_listed);
        shell.update_in(cx, |shell, window, cx| shell.bring_back(0, window, cx));
        wait_until(&shell, cx, |shell| {
            chats(shell) == [0, 1, 2] && shell.threads[1].title == "Fix the login"
        });
    }
}
