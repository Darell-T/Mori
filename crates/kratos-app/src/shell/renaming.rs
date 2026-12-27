use gpui::{AppContext as _, Context, Focusable as _, Window};
use gpui_base::input::InputEvent;

use super::{Overlay, Shell};
use crate::{threads::ThreadId, ui};

impl Shell {
    pub(super) fn start_rename(
        &mut self,
        id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(title) = self.thread(id).map(|thread| thread.title.clone()) else {
            self.overlay = Overlay::None;
            return;
        };
        let input = cx.new(|cx| {
            let mut state = ui::textarea((1, 1), "", window, cx).submit_on_enter(true);
            state.set_value(title, window, cx);
            state.focus(window, cx);
            state.select_all(window, cx);
            state
        });
        cx.subscribe_in(
            &input,
            window,
            |shell, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    shell.finish_rename(true, window, cx);
                }
            },
        )
        .detach();
        self.overlay = Overlay::Renaming(id, input);
    }

    pub(super) fn finish_rename(
        &mut self,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.overlay, Overlay::Renaming(..)) {
            return;
        }
        let Overlay::Renaming(id, input) = std::mem::replace(&mut self.overlay, Overlay::None)
        else {
            return;
        };
        let title = input.read(cx).value().trim().to_owned();
        if commit
            && !title.is_empty()
            && let Some(thread) = self.thread_mut(id)
        {
            thread.title = title.into();
            self.remember_look(id, cx);
        }
        if input.focus_handle(cx).is_focused(window) {
            let active = self.active_input().clone();
            active.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point, px};
    use kratos_protocol::ThreadId as Remote;

    use super::*;
    use crate::{
        agent::Turn,
        engine::{
            self, Started,
            fake::{FakeEngine, thread_details},
        },
        shell::{
            long_thread::{open_threads, settle},
            settings::Persistence,
        },
        threads::{Entry, ProjectPlace},
    };

    fn renaming(id: ThreadId, cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        let (shell, cx) = open_threads(cx, [2, 2, 2]);
        shell.update_in(cx, |shell, window, cx| {
            for (thread, remote) in shell.threads.iter_mut().zip(["t", "u", "v"]) {
                thread.title = format!("Old {remote}").into();
                thread.set_remote(Remote::new(remote.into()));
            }
            shell.start_rename(id, window, cx);
            cx.notify();
        });
        settle(cx);
        (shell, cx)
    }

    fn title(shell: &Entity<Shell>, id: ThreadId, cx: &VisualTestContext) -> String {
        shell.read_with(cx, |shell, _| {
            shell.thread(id).expect("the chat").title.to_string()
        })
    }

    fn is_open(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
        shell.read_with(cx, |shell, _| {
            matches!(shell.overlay, Overlay::Renaming(..))
        })
    }

    #[gpui::test]
    fn typing_replaces_the_old_name_and_enter_keeps_the_new_one(cx: &mut TestAppContext) {
        let (shell, cx) = renaming(1, cx);
        cx.simulate_input("Fix the login");
        cx.simulate_keystrokes("enter");
        settle(cx);
        assert!(!is_open(&shell, cx));
        assert_eq!(title(&shell, 1, cx), "Fix the login");
        shell.read_with(cx, |shell, _| {
            let order: Vec<_> = shell.threads.iter().map(|thread| thread.id).collect();
            assert_eq!(order, [0, 1, 2]);
            assert_eq!(shell.looks["u"].title.as_deref(), Some("Fix the login"));
        });
    }

    #[gpui::test]
    fn a_click_elsewhere_keeps_the_new_name(cx: &mut TestAppContext) {
        let (shell, cx) = renaming(1, cx);
        cx.update(|window, _| window.activate_window());
        settle(cx);
        cx.simulate_input("Fix the login");
        cx.simulate_click(point(px(700.), px(400.)), Modifiers::none());
        settle(cx);
        assert!(!is_open(&shell, cx));
        assert_eq!(title(&shell, 1, cx), "Fix the login");
    }

    #[gpui::test]
    fn escape_and_an_empty_name_both_leave_the_old_one(cx: &mut TestAppContext) {
        let (shell, cx) = renaming(1, cx);
        cx.simulate_input("Something else");
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(!is_open(&shell, cx));
        assert_eq!(title(&shell, 1, cx), "Old u");

        shell.update_in(cx, |shell, window, cx| shell.start_rename(1, window, cx));
        settle(cx);
        cx.simulate_input("  ");
        cx.simulate_keystrokes("enter");
        settle(cx);
        assert!(!is_open(&shell, cx));
        assert_eq!(title(&shell, 1, cx), "Old u");
        assert!(shell.read_with(cx, |shell, _| shell.looks.is_empty()));
    }

    #[gpui::test]
    fn a_working_chat_can_be_renamed_and_goes_on_working(cx: &mut TestAppContext) {
        let (shell, cx) = renaming(0, cx);
        let entries = shell.update(cx, |shell, _| {
            let thread = shell.thread_mut(0).expect("the chat");
            thread.entries.push(Entry::Agent(Turn::live()));
            assert!(thread.is_working());
            thread.entries.len()
        });
        cx.simulate_input("Fix the login");
        cx.simulate_keystrokes("enter");
        settle(cx);
        assert_eq!(title(&shell, 0, cx), "Fix the login");
        shell.read_with(cx, |shell, _| {
            let thread = shell.thread(0).expect("the chat");
            assert!(thread.is_working());
            assert_eq!(thread.entries.len(), entries, "no message was added");
        });
    }

    fn after_a_restart(shell: &mut Shell, looks_from: &std::path::Path, cx: &mut Context<Shell>) {
        shell.save_now(cx);
        shell.looks = crate::saved::load(looks_from).looks;
        shell.threads = crate::thread_list::ThreadList::default();
        let saved = engine::Saved {
            project: "kratos".into(),
            folder: "/kratos".into(),
            details: serde_json::from_value(thread_details("t")).expect("a chat"),
        };
        shell.show_saved_threads(vec![saved], cx);
    }

    #[gpui::test]
    fn a_new_name_is_still_there_after_a_restart(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let engine = FakeEngine::start();
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("app-settings.json");
        let (shell, cx) = renaming(0, cx);
        shell.update(cx, |shell, _| {
            shell.engine.connect(engine.engine());
            shell.persistence = Some(Persistence::new(path.clone()));
        });
        cx.simulate_input("Fix the login");
        cx.simulate_keystrokes("enter");
        shell.update(cx, |shell, cx| {
            after_a_restart(shell, &path, cx);
            assert_eq!(shell.threads.len(), 1);
            assert_eq!(shell.threads[0].title, "Fix the login");
        });
    }

    #[gpui::test]
    fn a_name_given_before_the_engine_answers_is_kept_too(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let engine = FakeEngine::start();
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("app-settings.json");
        let (shell, cx) = open_threads(cx, [2]);
        shell.update_in(cx, |shell, window, cx| {
            shell.engine.connect(engine.engine());
            shell.persistence = Some(Persistence::new(path.clone()));
            shell.start_rename(0, window, cx);
            cx.notify();
        });
        settle(cx);
        cx.simulate_input("Fix the login");
        cx.simulate_keystrokes("enter");
        shell.update(cx, |shell, cx| {
            let started = Started {
                title: "A thread".into(),
                thread: Remote::new("t".into()),
                place: ProjectPlace::LocalCheckout,
            };
            shell.sent_live(0, &engine.engine(), Ok(Some(started)), cx);
            after_a_restart(shell, &path, cx);
            assert_eq!(shell.threads[0].title, "Fix the login");
        });
    }
}
