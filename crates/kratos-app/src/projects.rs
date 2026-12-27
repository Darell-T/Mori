use gpui::prelude::FluentBuilder as _;
use gpui::{
    Div, Entity, FontWeight, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
};
use gpui_base::input::TextareaState;
use kratos_protocol::{
    ProjectTests, RequiredText, RunTestsWhen, SetProjectTests, TestCommand, WorkspaceId,
};

use crate::{
    as_shown,
    assets::Icon,
    reviewer_settings::{ReviewerSettings, project_file_row},
    settings_page::{Change, OnChange, label, on_pick, option_button, row, section, segmented},
    text_box::TextBox,
    theme,
};

const COMMAND_WIDTH: f32 = 270.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Project {
    pub(crate) name: SharedString,
    pub(crate) tests: ProjectTests,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProjectChange {
    OpenOrClose(usize),
    RunWhen(RunTestsWhen),
    SharedReviewFile,
    ChooseReviewFile,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Projects {
    listed: Vec<Project>,
    open: Option<WorkspaceId>,
    notice: Notice,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Notice {
    #[default]
    Loading,
    Nothing,
    Problem(SharedString),
}

impl Projects {
    pub(crate) fn show(&mut self, listed: Vec<Project>) {
        self.listed = listed;
        self.notice = Notice::Nothing;
    }

    pub(crate) fn fail(&mut self, problem: SharedString) {
        self.notice = Notice::Problem(problem);
    }

    pub(crate) fn saved(&mut self, tests: ProjectTests) {
        self.notice = Notice::Nothing;
        let known = self
            .listed
            .iter_mut()
            .find(|project| project.tests.workspace_id == tests.workspace_id);
        if let Some(project) = known {
            project.tests = tests;
        }
    }

    pub(crate) fn open_or_close(&mut self, row: usize) -> SharedString {
        let picked = self.listed.get(row).map(|project| &project.tests);
        let picked = picked.filter(|tests| self.open.as_ref() != Some(&tests.workspace_id));
        let command = picked.and_then(|tests| tests.test_command.command());
        let command = command.unwrap_or_default().to_owned().into();
        self.open = picked.map(|tests| tests.workspace_id.clone());
        command
    }

    pub(crate) fn close(&mut self) {
        self.open = None;
    }

    pub(crate) fn opened_project(&self) -> Option<&WorkspaceId> {
        self.open.as_ref()
    }

    fn opened(&self) -> Option<&ProjectTests> {
        self.listed
            .iter()
            .map(|project| &project.tests)
            .find(|tests| Some(&tests.workspace_id) == self.open.as_ref())
    }

    pub(crate) fn wanted(
        &self,
        typed: &str,
        run_when: Option<RunTestsWhen>,
    ) -> Option<(WorkspaceId, SetProjectTests)> {
        let tests = self.opened()?;
        let is_same_command = typed.trim() == tests.test_command.command().unwrap_or_default();
        let test_command = if is_same_command {
            chosen_command(&tests.test_command)
        } else {
            RequiredText::new(typed.trim())
        };
        let run_when = run_when.unwrap_or(tests.run_when);
        let is_new = !is_same_command || run_when != tests.run_when;
        let request = SetProjectTests {
            test_command,
            run_when,
        };
        is_new.then(|| (tests.workspace_id.clone(), request))
    }
}

fn chosen_command(command: &TestCommand) -> Option<RequiredText> {
    match command {
        TestCommand::User { command } => Some(command.clone()),
        TestCommand::Project { .. } | TestCommand::Unknown => None,
    }
}

pub(crate) fn projects_section(
    projects: &Projects,
    reviewer: &ReviewerSettings,
    command: &Entity<TextareaState>,
    on_change: &OnChange,
) -> Div {
    let said: Option<SharedString> = match &projects.notice {
        Notice::Loading => Some("Looking for your projects…".into()),
        Notice::Problem(problem) => Some(problem.clone()),
        Notice::Nothing if projects.listed.is_empty() => {
            Some("Projects show up here once you start a chat in one.".into())
        }
        Notice::Nothing => None,
    };
    let said = said.into_iter().chain(reviewer.problem().cloned());
    let said = said.map(|said| {
        div()
            .debug_selector(|| "projects-notice".to_owned())
            .text_color(theme::text_muted())
            .child(said)
            .into_any_element()
    });
    let rows = projects.listed.iter().enumerate().map(|(index, project)| {
        let is_open = projects.open.as_ref() == Some(&project.tests.workspace_id);
        let review_file = is_open.then(|| {
            let own = reviewer.file_of(&project.tests.workspace_id);
            project_file_row(index, own, on_change)
        });
        project_row(index, project, is_open.then_some(command), on_change)
            .children(review_file)
            .into_any_element()
    });
    section(
        "Projects",
        "How Kratos tests and reviews each project.",
        said.chain(rows).collect(),
    )
}

fn project_row(
    index: usize,
    project: &Project,
    open: Option<&Entity<TextareaState>>,
    on_change: &OnChange,
) -> Div {
    let summary = open.is_none().then(|| summary(&project.tests.test_command));
    let icon = if open.is_some() {
        Icon::CHEVRON_DOWN
    } else {
        Icon::CHEVRON_RIGHT
    };
    let head = div()
        .id(("project", index))
        .debug_selector(move || format!("project-{index}"))
        .tab_index(0)
        .min_h(px(36.))
        .flex()
        .items_center()
        .gap(px(10.))
        .cursor_pointer()
        .on_click(on_pick(
            on_change,
            Change::Project(ProjectChange::OpenOrClose(index)),
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(13.5))
                .font_weight(FontWeight::MEDIUM)
                .child(project.name.clone()),
        )
        .children(summary)
        .child(icon.render(12., theme::text_muted()));
    div()
        .flex()
        .flex_col()
        .child(head)
        .when_some(open, |row, command| {
            row.child(choices(&project.tests, command, on_change))
        })
}

fn summary(command: &TestCommand) -> Div {
    let words = div()
        .min_w_0()
        .max_w(px(COMMAND_WIDTH))
        .truncate()
        .debug_selector(|| "project-command".to_owned())
        .text_size(px(12.5))
        .text_color(theme::text_muted());
    match command.command() {
        Some(command) => words
            .font_family(theme::MONO_FONT)
            .child(as_shown::short_command(command)),
        None => words.child("No test command"),
    }
}

fn choices(tests: &ProjectTests, command: &Entity<TextareaState>, on_change: &OnChange) -> Div {
    let found = match tests.test_command {
        TestCommand::User { .. } => "Leave it empty to use the one Kratos finds.",
        TestCommand::Project { .. } => "Found by Kratos",
        TestCommand::Unknown => "No command found",
    };
    let input = div()
        .debug_selector(|| "project-test-command".to_owned())
        .w(px(COMMAND_WIDTH))
        .h(px(30.))
        .px(px(10.))
        .flex()
        .items_center()
        .rounded(px(7.))
        .bg(theme::on_glass())
        .font_family(theme::MONO_FONT)
        .text_size(px(12.5))
        .child(div().flex_1().min_w_0().child(TextBox::new(command)));
    let times = RunTestsWhen::ALL.map(|when| {
        let words = match when {
            RunTestsWhen::Asked => "Only when I press Run",
            RunTestsWhen::FilesChanged => "After each task that changed files",
        };
        option_button(
            ("run-tests-when", when as usize),
            when == tests.run_when,
            div().child(words),
        )
        .debug_selector(move || format!("run-tests-{}", when.as_str()))
        .on_click(on_pick(
            on_change,
            Change::Project(ProjectChange::RunWhen(when)),
        ))
        .into_any_element()
    });
    div()
        .pt(px(8.))
        .pb(px(14.))
        .flex()
        .flex_col()
        .gap(px(14.))
        .child(row("Test command", found, input))
        .child(
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(10.))
                .child(label(
                    "When Kratos runs it",
                    "Agents can always run it. Kratos only runs it by itself in Yolo chats.",
                ))
                .child(segmented(times)),
        )
}

#[cfg(test)]
pub(crate) mod samples {
    use super::*;

    pub(crate) fn project(name: &str, test_command: TestCommand) -> Project {
        Project {
            name: name.to_owned().into(),
            tests: ProjectTests {
                workspace_id: WorkspaceId::new(name.into()),
                test_command,
                run_when: RunTestsWhen::Asked,
            },
        }
    }

    pub(crate) fn found(command: &str) -> TestCommand {
        TestCommand::Project {
            command: RequiredText::new(command).expect("a command"),
        }
    }

    pub(crate) fn chosen(command: &str) -> TestCommand {
        TestCommand::User {
            command: RequiredText::new(command).expect("a command"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        samples::{chosen, found, project},
        *,
    };

    fn opened(command: TestCommand) -> Projects {
        let mut projects = Projects::default();
        projects.show(vec![project("app", command)]);
        projects.open_or_close(0);
        projects
    }

    #[test]
    fn typing_saves_only_what_is_new() {
        let projects = opened(found("cargo test"));
        assert_eq!(projects.wanted(" cargo test ", None), None);
        let (_, request) = projects.wanted("cargo nextest run", None).expect("news");
        assert_eq!(request.test_command, RequiredText::new("cargo nextest run"));
        let projects = opened(chosen("make check"));
        let (_, request) = projects.wanted("  ", None).expect("news");
        assert_eq!(request.test_command, None);
    }

    #[test]
    fn choosing_when_to_run_never_turns_a_found_command_into_a_chosen_one() {
        let when = Some(RunTestsWhen::FilesChanged);
        let command_sent = |projects: Projects, typed: &str| {
            let (_, request) = projects.wanted(typed, when).expect("news");
            assert_eq!(request.run_when, RunTestsWhen::FilesChanged);
            request.test_command
        };
        let find = || opened(found("cargo test"));
        assert_eq!(command_sent(find(), "cargo test"), None);
        assert_eq!(
            command_sent(find(), "make check"),
            RequiredText::new("make check")
        );
        assert_eq!(
            command_sent(opened(chosen("make check")), "make check"),
            RequiredText::new("make check")
        );
        let same = opened(TestCommand::Unknown).wanted("", Some(RunTestsWhen::Asked));
        assert_eq!(same, None);
    }

    #[test]
    fn one_row_is_open_at_a_time_and_a_second_click_closes_it() {
        let mut projects = Projects::default();
        projects.show(vec![
            project("app", found("cargo test")),
            project("site", TestCommand::Unknown),
        ]);
        assert_eq!(projects.open_or_close(0), "cargo test");
        assert_eq!(projects.open_or_close(1), "");
        assert_eq!(projects.open, Some(WorkspaceId::new("site".into())));
        projects.open_or_close(1);
        assert_eq!(projects.wanted("npm test", None), None);
    }
}
