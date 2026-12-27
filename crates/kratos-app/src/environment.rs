use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, AppContext as _, Context, Div, EventEmitter, FocusHandle,
    InteractiveElement, IntoElement, ParentElement, Render, Rgba, SharedString,
    StatefulInteractiveElement, Styled, Task, Window, div, point, px,
};

use crate::{
    assets::Icon,
    escape::back_to_typing,
    git::{self, RepoState, WorktreeEntry},
    menu,
    motion::Presence,
    theme,
    threads::{ProjectPlace, WorkspaceTarget},
    ui::{WindowAction, file_name},
};

const CONTROL_HEIGHT: f32 = 28.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuSection {
    Folder,
    Worktree,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WorktreeChoice {
    NewWorktree,
    LocalCheckout,
    Existing { path: PathBuf, label: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EnvironmentEvent {
    ProjectChanged,
    ProjectChecked,
}

impl EventEmitter<EnvironmentEvent> for Environment {}

pub(crate) fn machine_name() -> SharedString {
    ["COMPUTERNAME", "HOSTNAME"]
        .into_iter()
        .find_map(|key| std::env::var(key).ok())
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .map(SharedString::from)
        .unwrap_or_else(|| "This machine".into())
}

enum Project {
    None,
    Checking {
        folder: PathBuf,
        _check: Task<()>,
    },
    WithoutGit {
        folder: PathBuf,
    },
    Git {
        folder: PathBuf,
        branch: String,
        worktrees: Vec<WorktreeEntry>,
    },
}

impl Project {
    fn checked(folder: PathBuf, repo: RepoState) -> Self {
        match repo {
            RepoState::NoRepo => Self::WithoutGit { folder },
            RepoState::Git { branch, worktrees } => Self::Git {
                folder,
                branch,
                worktrees,
            },
        }
    }

    fn folder(&self) -> Option<&Path> {
        match self {
            Self::None => None,
            Self::Checking { folder, .. }
            | Self::WithoutGit { folder }
            | Self::Git { folder, .. } => Some(folder),
        }
    }
}

pub(crate) struct Environment {
    project: Project,
    pub(crate) choice: WorktreeChoice,
    known_projects: Vec<PathBuf>,
    worktree_on: Presence,
    open_menu: Option<MenuSection>,
    rows: FocusHandle,
    choose_folder: WindowAction,
}

impl Environment {
    pub(crate) fn new(
        folder: PathBuf,
        choose_folder: WindowAction,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            project: Project::None,
            choice: WorktreeChoice::NewWorktree,
            known_projects: Vec::new(),
            worktree_on: Presence::new(false),
            open_menu: None,
            rows: cx.focus_handle(),
            choose_folder,
        };
        this.set_folder(folder, cx);
        this
    }

    pub(crate) fn folder(&self) -> Option<&Path> {
        self.project.folder()
    }

    pub(crate) fn set_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.remember_projects([folder.clone()]);
        if matches!(self.choice, WorktreeChoice::Existing { .. }) {
            self.choice = WorktreeChoice::NewWorktree;
        }
        self.project = if folder.as_os_str().is_empty() {
            Project::None
        } else {
            Self::check(folder, cx)
        };
        self.sync_worktree_presence();
        cx.emit(EnvironmentEvent::ProjectChanged);
        cx.notify();
    }

    pub(crate) fn remember_projects(&mut self, folders: impl IntoIterator<Item = PathBuf>) {
        for folder in folders {
            if !folder.as_os_str().is_empty() && !self.known_projects.contains(&folder) {
                self.known_projects.push(folder);
            }
        }
    }

    pub(crate) fn workspace_target(&self) -> Option<WorkspaceTarget> {
        let (folder, place) = match &self.project {
            Project::None => return Some(WorkspaceTarget::NoProject),
            Project::Checking { .. } => return None,
            Project::WithoutGit { folder } => (folder, ProjectPlace::LocalCheckout),
            Project::Git { folder, .. } => (folder, self.chosen_place()),
        };
        Some(WorkspaceTarget::Project {
            name: file_name(folder),
            folder: folder.clone(),
            place,
        })
    }

    fn chosen_place(&self) -> ProjectPlace {
        match &self.choice {
            WorktreeChoice::NewWorktree => ProjectPlace::NewWorktree,
            WorktreeChoice::LocalCheckout => ProjectPlace::LocalCheckout,
            WorktreeChoice::Existing { path, label } => ProjectPlace::ExistingWorktree {
                path: path.clone(),
                label: label.clone().into(),
            },
        }
    }

    fn check(folder: PathBuf, cx: &mut Context<Self>) -> Project {
        let checked = folder.clone();
        let check = cx.spawn(async move |this, cx| {
            let looked_in = checked.clone();
            let repo = cx
                .background_spawn(async move { git::worktrees(&looked_in) })
                .await;
            this.update(cx, |this, cx| {
                this.project = Project::checked(checked, repo);
                this.sync_worktree_presence();
                cx.emit(EnvironmentEvent::ProjectChecked);
                cx.notify();
            })
            .ok();
        });
        Project::Checking {
            folder,
            _check: check,
        }
    }

    #[cfg(test)]
    pub(crate) fn show_repo(
        &mut self,
        folder: PathBuf,
        repo: RepoState,
        choice: WorktreeChoice,
        cx: &mut Context<Self>,
    ) {
        self.project = Project::checked(folder, repo);
        self.choice = choice;
        self.sync_worktree_presence();
        cx.notify();
    }

    fn sync_worktree_presence(&mut self) {
        let active = matches!(self.project, Project::Git { .. })
            && matches!(
                self.choice,
                WorktreeChoice::NewWorktree | WorktreeChoice::Existing { .. }
            );
        self.worktree_on.set_visible(active);
    }

    fn pick_worktree(
        &mut self,
        choice: WorktreeChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        back_to_typing(window, cx);
        self.choice = choice;
        self.open_menu = None;
        self.sync_worktree_presence();
        cx.notify();
    }

    fn pick_folder(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        back_to_typing(window, cx);
        self.open_menu = None;
        self.set_folder(folder, cx);
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.open_menu = None;
        cx.notify();
    }

    fn menu_items(&self, section: MenuSection, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match section {
            MenuSection::Folder => self.folder_menu(cx),
            MenuSection::Worktree => self.worktree_menu(cx),
        }
    }

    fn folder_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut items = vec![menu::heading("Project folder").into_any_element()];
        let no_project = matches!(self.project, Project::None);
        items.push(
            menu::choice(
                "no-project",
                Some((Icon::FOLDER, theme::text_faint())),
                "No project",
                no_project,
            )
            .debug_selector(|| "env-no-project".to_owned())
            .on_click(
                cx.listener(|this, _, window, cx| this.pick_folder(PathBuf::new(), window, cx)),
            )
            .into_any_element(),
        );
        if !self.known_projects.is_empty() {
            let mut project_items = Vec::with_capacity(self.known_projects.len());
            for (index, folder) in self.known_projects.iter().enumerate() {
                let chosen = self.folder() == Some(folder.as_path());
                let picked = folder.clone();
                project_items.push(
                    menu::choice(
                        ("known-project", index),
                        Some((Icon::FOLDER, theme::text_muted())),
                        file_name(folder),
                        chosen,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick_folder(picked.clone(), window, cx);
                    }))
                    .into_any_element(),
                );
            }
            items.push(
                div()
                    .id("project-list")
                    .occlude()
                    .max_h(px(180.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(project_items)
                    .into_any_element(),
            );
        }
        items.push(menu::separator().into_any_element());
        items.push(
            menu::item("choose-folder")
                .on_click(cx.listener(|this, _, window, cx| {
                    back_to_typing(window, cx);
                    this.close_menu(cx);
                    (this.choose_folder)(window, cx);
                }))
                .child(Icon::PLUS.render(14., theme::text_muted()))
                .child("Choose folder…")
                .into_any_element(),
        );
        items
    }

    fn worktree_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match &self.project {
            Project::Checking { .. } => vec![
                menu::heading("Worktree").into_any_element(),
                menu_note("Looking at this folder…"),
            ],
            Project::None => {
                Self::local_only_menu("Choose a project folder to use git worktrees.", cx)
            }
            Project::WithoutGit { .. } => {
                Self::local_only_menu("This folder is not a git repository yet.", cx)
            }
            Project::Git {
                branch, worktrees, ..
            } => self.git_menu(branch, worktrees, cx),
        }
    }

    fn local_only_menu(note: &'static str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        vec![
            menu::heading("Worktree").into_any_element(),
            menu::choice(
                "local-only",
                Some((Icon::BRANCH, theme::text_faint())),
                "Local checkout",
                true,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                back_to_typing(window, cx);
                this.close_menu(cx);
            }))
            .into_any_element(),
            menu_note(note),
        ]
    }

    fn git_menu(
        &self,
        branch: &str,
        worktrees: &[WorktreeEntry],
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut items = vec![
            menu::heading("Worktree").into_any_element(),
            menu::choice(
                "new-worktree",
                Some((Icon::BRANCH, theme::text_muted())),
                "New worktree",
                self.choice == WorktreeChoice::NewWorktree,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.pick_worktree(WorktreeChoice::NewWorktree, window, cx);
            }))
            .into_any_element(),
            menu::choice(
                "local-checkout",
                Some((Icon::FOLDER, theme::text_muted())),
                format!("Local checkout ({branch})"),
                self.choice == WorktreeChoice::LocalCheckout,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.pick_worktree(WorktreeChoice::LocalCheckout, window, cx);
            }))
            .into_any_element(),
        ];
        let linked: Vec<_> = worktrees.iter().filter(|entry| !entry.is_main).collect();
        if !linked.is_empty() {
            items.push(menu::separator().into_any_element());
            items.push(menu::heading("Available worktrees").into_any_element());
            let mut list_items = Vec::with_capacity(linked.len());
            for (index, entry) in linked.into_iter().enumerate() {
                let selected = matches!(
                    &self.choice,
                    WorktreeChoice::Existing { path, .. } if *path == entry.path
                );
                let target = WorktreeChoice::Existing {
                    path: entry.path.clone(),
                    label: entry.label.clone(),
                };
                list_items.push(
                    menu::choice(
                        ("worktree-entry", index),
                        Some((Icon::BRANCH, theme::text_muted())),
                        entry.label.clone(),
                        selected,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick_worktree(target.clone(), window, cx);
                    }))
                    .into_any_element(),
                );
            }
            items.push(
                div()
                    .id("worktree-list")
                    .occlude()
                    .max_h(px(180.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(list_items)
                    .into_any_element(),
            );
        }
        items
    }

    fn worktree_selector_label(&self) -> SharedString {
        match &self.project {
            Project::None => "No repo".into(),
            Project::Checking { .. } => "Looking…".into(),
            Project::WithoutGit { .. } => "Local checkout".into(),
            Project::Git { branch, .. } => match &self.choice {
                WorktreeChoice::NewWorktree => "New worktree".into(),
                WorktreeChoice::LocalCheckout => branch.clone().into(),
                WorktreeChoice::Existing { label, .. } => label.clone().into(),
            },
        }
    }

    fn selector(
        &self,
        section: MenuSection,
        icon: Icon,
        icon_color: Rgba,
        label: SharedString,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_open = self.open_menu == Some(section);
        let (id, corner) = match section {
            MenuSection::Folder => ("env-folder", Anchor::TopLeft),
            MenuSection::Worktree => ("env-worktree", Anchor::TopLeft),
        };
        let opening = cx.weak_entity();
        let control = menu::opens_menu(
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .h(px(CONTROL_HEIGHT))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(8.))
                .rounded(px(8.))
                .cursor_pointer()
                .when(is_open, |control| control.bg(theme::hover()))
                .hover(|style| style.bg(theme::hover()).text_color(theme::text())),
            is_open,
            &self.rows,
            move |_, cx| {
                opening
                    .update(cx, |environment, cx| {
                        environment.open_menu = Some(section);
                        cx.notify();
                    })
                    .ok();
            },
        )
        .child(icon.render(14., icon_color))
        .child(div().flex_1().min_w_0().truncate().child(label));
        div()
            .relative()
            .min_w_0()
            .child(control)
            .when(is_open, |container| {
                container.child(menu::corner_popover(
                    "environment-menu",
                    corner,
                    point(px(0.), px(CONTROL_HEIGHT + 10.)),
                    260.,
                    cx.listener(|this, _, _, cx| this.close_menu(cx)),
                    [menu::arrow_key_rows(
                        &self.rows,
                        self.menu_items(section, cx),
                    )],
                ))
            })
    }
}

impl Render for Environment {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (folder_label, folder_tint) = match self.folder() {
            None => ("No project".into(), theme::text_faint()),
            Some(folder) => (file_name(folder), theme::text_soft()),
        };
        let folder = self.selector(
            MenuSection::Folder,
            Icon::FOLDER,
            folder_tint,
            folder_label,
            cx,
        );
        let lit = self.worktree_on.progress(window);
        let worktree = self.selector(
            MenuSection::Worktree,
            Icon::BRANCH,
            theme::blend(theme::text_faint(), theme::text_soft(), lit),
            self.worktree_selector_label(),
            cx,
        );
        div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .child(folder)
            .child(worktree)
    }
}

fn menu_note(note: &'static str) -> AnyElement {
    div()
        .px(px(9.))
        .py(px(6.))
        .text_size(px(11.5))
        .line_height(px(15.))
        .text_color(theme::text_faint())
        .child(note)
        .into_any_element()
}
