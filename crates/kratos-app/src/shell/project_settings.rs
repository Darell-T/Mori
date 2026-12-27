use gpui::{AppContext as _, Context, Window};

use super::Shell;
use crate::threads::{Place, ThreadId};

impl Shell {
    pub(super) fn show_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate_to(Place::Settings, window, cx);
    }

    pub(super) fn count_as_test(
        &mut self,
        chat: ThreadId,
        command: String,
        cx: &mut Context<Self>,
    ) {
        let (Some(engine), Some(remote)) = (self.engine.connected().cloned(), self.remote_of(chat))
        else {
            return;
        };
        let save = cx.background_spawn(async move { engine.count_as_test(&remote, &command) });
        cx.spawn(async move |shell, cx| {
            let saved = save.await;
            shell
                .update(cx, |shell, cx| {
                    let thread = shell.thread_mut(chat);
                    match (thread, saved) {
                        (Some(thread), Ok(tests)) => {
                            let command = tests.test_command.command().map(str::to_owned);
                            thread.projects_test_command = command;
                        }
                        (Some(thread), Err(error)) => {
                            let problem = format!("The test command wasn't saved: {error}");
                            thread.tests.could_not(problem.into());
                        }
                        (None, _) => {}
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }
}
