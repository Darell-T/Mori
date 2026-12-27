use gpui::{AppContext as _, Context, Entity, SharedString, Window};
use gpui_base::input::{InputEvent, TextareaState};
use kratos_protocol::{ProjectTests, RunTestsWhen};

use super::Shell;
use crate::{
    projects::ProjectChange,
    settings_page::Section,
    threads::{Place, ThreadId},
    ui,
};

pub(super) fn command_input(window: &mut Window, cx: &mut Context<Shell>) -> Entity<TextareaState> {
    let input = cx.new(|cx| ui::textarea((1, 1), "For example npm test", window, cx));
    cx.subscribe_in(
        &input,
        window,
        |shell, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                shell.save_project_row(None, window, cx);
            }
        },
    )
    .detach();
    input
}

impl Shell {
    pub(super) fn show_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_section(Section::Projects);
        self.navigate_to(Place::Settings, window, cx);
    }

    pub(super) fn load_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.connected().cloned() else {
            let off = "Kratos can't read your projects until its engine is on.";
            self.settings.projects.fail(off.into());
            return;
        };
        self.save_project_row(None, window, cx);
        self.settings.projects.close();
        let read = cx.background_spawn(async move { engine.projects() });
        cx.spawn(async move |shell, cx| {
            let projects = read.await;
            shell
                .update(cx, |shell, cx| {
                    match projects {
                        Ok(projects) => shell.settings.projects.show(projects),
                        Err(error) => shell.settings.projects.fail(error.to_string().into()),
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn handle_project_change(
        &mut self,
        change: ProjectChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match change {
            ProjectChange::OpenOrClose(row) => {
                self.save_project_row(None, window, cx);
                let command = self.settings.projects.open_or_close(row);
                self.settings
                    .test_command
                    .update(cx, |input, cx| input.set_value(command, window, cx));
            }
            ProjectChange::RunWhen(when) => self.save_project_row(Some(when), window, cx),
            ProjectChange::SharedReviewFile => {
                if let Some(project) = self.settings.projects.opened_project().cloned() {
                    self.save_projects_review_file(project, None, cx);
                }
            }
            ProjectChange::ChooseReviewFile => {
                if let Some(project) = self.settings.projects.opened_project().cloned() {
                    self.choose_projects_review_file(project, cx);
                }
            }
        }
    }

    fn save_project_row(
        &mut self,
        run_when: Option<RunTestsWhen>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = self.settings.test_command.read(cx).value();
        let Some((project, request)) = self.settings.projects.wanted(&typed, run_when) else {
            return;
        };
        let Some(engine) = self.engine.connected().cloned() else {
            return;
        };
        let save = cx.background_spawn(async move { engine.set_project_tests(&project, &request) });
        cx.spawn_in(window, async move |shell, cx| {
            let saved = save.await;
            shell
                .update_in(cx, |shell, window, cx| {
                    match saved {
                        Ok(tests) => {
                            shell.show_saved_command(&typed, &tests, window, cx);
                            shell.settings.projects.saved(tests);
                        }
                        Err(error) => {
                            let problem = format!("Not saved: {error}");
                            shell.settings.projects.fail(problem.into());
                        }
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    fn show_saved_command(
        &self,
        sent: &SharedString,
        saved: &ProjectTests,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_open = self.settings.projects.opened_project() == Some(&saved.workspace_id);
        let command = saved.test_command.command().unwrap_or_default();
        self.settings.test_command.update(cx, |input, cx| {
            if is_open && input.value() == *sent && sent.trim() != command {
                input.set_value(command.to_owned(), window, cx);
            }
        });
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
