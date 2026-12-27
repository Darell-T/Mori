use gpui::{AppContext as _, Context, SharedString, Window};
use kratos_api_client::ClientError;

use super::Shell;
use crate::{
    proof::Offer,
    proof_line::ProofAct,
    test_runs::TestsNow,
    theme::Backing,
    threads::{Entry, Thread, ThreadId, WorkspaceTarget},
};

impl Shell {
    pub(super) fn act_on_proof(
        &mut self,
        chat: ThreadId,
        entry: usize,
        act: ProofAct,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match act {
            ProofAct::Toggle(part) => {
                let Some(thread) = self.thread_mut(chat) else {
                    return;
                };
                if let Some(checked) = thread.checked_work_at(entry) {
                    checked.toggle(part);
                }
                if thread.transcript.is_at_end() {
                    thread.transcript.scroll_to_bottom();
                }
            }
            ProofAct::OpenChange(path) => self.show_change(&path, cx),
            ProofAct::Take(Offer::Run(command)) => self.run_tests(chat, command, cx),
            ProofAct::Take(Offer::CountAsTest(command)) => {
                self.count_as_test(chat, command, cx);
            }
            ProofAct::Take(Offer::SetTestCommand) => self.show_projects(window, cx),
        }
    }

    fn run_tests(&mut self, chat: ThreadId, command: String, cx: &mut Context<Self>) {
        let (Some(engine), Some(remote)) = (self.engine.connected().cloned(), self.remote_of(chat))
        else {
            return;
        };
        let Some(thread) = self.thread_mut(chat) else {
            return;
        };
        if !thread.tests.can_start() {
            return;
        }
        thread.tests = TestsNow::Asked;
        let asked = cx.background_spawn(async move { engine.run_tests(&remote, &command) });
        cx.spawn(async move |shell, cx| {
            let answer = asked.await;
            shell
                .update(cx, |shell, cx| {
                    if let Some(thread) = shell.thread_mut(chat) {
                        match answer {
                            Ok(run) => thread.tests.accepted(run),
                            Err(error) => {
                                thread.tests.refused(why("The tests didn't start", &error))
                            }
                        }
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn stop_tests(&mut self, chat: ThreadId, cx: &mut Context<Self>) {
        let engine = self.engine.connected().cloned();
        let remote = self.remote_of(chat);
        let Some(run) = self
            .thread_mut(chat)
            .and_then(|thread| thread.tests.stop_asked())
        else {
            return;
        };
        let stopped = cx.background_spawn(async move {
            let (Some(engine), Some(remote)) = (engine, remote) else {
                return Err("Kratos's engine isn't connected.".into());
            };
            engine
                .stop_tests(&remote)
                .map_err(|error| why("The tests are still running", &error))
        });
        cx.spawn(async move |shell, cx| {
            let Err(problem) = stopped.await else {
                return;
            };
            shell
                .update(cx, |shell, cx| {
                    if let Some(thread) = shell.thread_mut(chat) {
                        thread.tests.not_stopped(&run, problem);
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn ask_about_tests(&mut self, cx: &mut Context<Self>) {
        let chats: Vec<ThreadId> = [self.current(), self.chat_in_panel()]
            .into_iter()
            .flatten()
            .map(|thread| thread.id)
            .collect();
        for chat in chats {
            let (Some(engine), Some(remote)) =
                (self.engine.connected().cloned(), self.remote_of(chat))
            else {
                continue;
            };
            let read = cx.background_spawn(async move {
                let command = engine.projects_test_command(&remote);
                (engine.running_tests(&remote), command)
            });
            cx.spawn(async move |shell, cx| {
                let (run, command) = read.await;
                shell
                    .update(cx, |shell, cx| {
                        if let Some(thread) = shell.thread_mut(chat) {
                            if let Ok(run) = run {
                                thread.tests.found(run);
                            }
                            if let Ok(command) = command {
                                thread.projects_test_command = command;
                            }
                        }
                        cx.notify();
                    })
                    .ok();
            })
            .detach();
        }
    }

    pub(super) fn sync_test_rows(&self, behind_chat: Backing, cx: &mut Context<Self>) {
        for (row, thread, backing) in [
            (&self.test_row, self.current(), behind_chat),
            (&self.side_test_row, self.chat_in_panel(), Backing::Glass),
        ] {
            let runs = thread.map(Thread::running_tests).unwrap_or_default();
            let chat = thread.map(|thread| thread.id);
            row.update(cx, |row, _| row.show(chat, runs, backing));
        }
    }

    pub(super) fn say_once_that_tests_are_missing(
        &mut self,
        chat: ThreadId,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.threads.get_mut(chat) else {
            return;
        };
        let WorkspaceTarget::Project { folder, .. } = &thread.workspace else {
            return;
        };
        let project = folder.to_string_lossy().into_owned();
        let known = self.missing_tests_said.len();
        for entry in &mut thread.entries {
            let Entry::Agent(turn) = entry else {
                continue;
            };
            let (Some(checked), Some(id)) = (&mut turn.checked, &turn.live.turn) else {
                continue;
            };
            if !checked.has_no_tests_to_run() {
                continue;
            }
            let said_under = self
                .missing_tests_said
                .entry(project.clone())
                .or_insert_with(|| id.clone());
            if said_under == id {
                checked.say_tests_are_missing();
            }
        }
        if self.missing_tests_said.len() > known {
            self.schedule_save(cx);
        }
    }
}

fn why(what: &str, error: &ClientError) -> SharedString {
    match error {
        ClientError::Unexpected { body, .. } if body["error"].is_string() => {
            body["error"].as_str().unwrap_or_default().to_owned().into()
        }
        _ => format!("{what}: {error}").into(),
    }
}
