use gpui::{Context, SharedString};

use super::Shell;
use crate::{
    git::Head,
    project_chip::{OnBranch, WorksOn},
    side_panel::PanelTab,
    threads::{Thread, ThreadId, WorkspaceTarget},
};

impl Shell {
    pub(super) fn keep_early_look(
        &mut self,
        id: ThreadId,
        engine_title: &str,
        cx: &mut Context<Self>,
    ) {
        let is_changed = self
            .thread(id)
            .is_some_and(|thread| thread.pinned || thread.title != engine_title);
        if is_changed {
            self.remember_look(id, cx);
        }
    }

    pub(super) fn works_on(&self, thread: &Thread, cx: &Context<Self>) -> WorksOn {
        let WorkspaceTarget::Project { name, .. } = &thread.workspace else {
            return WorksOn::NoProject;
        };
        let head = self.panes.git.read(cx).branch().map(|branch| &branch.head);
        WorksOn::Project {
            name: name.clone(),
            path: thread
                .workspace
                .working_folder()
                .display()
                .to_string()
                .into(),
            branch: branch_name(head).map(|name| OnBranch {
                name,
                show_changes: Self::action(cx, |shell, _, _| shell.show_tab(PanelTab::Changes)),
            }),
        }
    }
}

fn branch_name(head: Option<&Head>) -> Option<SharedString> {
    match head {
        Some(Head::Branch(branch)) => Some(branch.clone().into()),
        Some(Head::Detached) | None => None,
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext, px, size};

    use super::*;
    use crate::{
        shell::{
            git_link::tests::repo_on,
            long_thread::{open_threads, settle},
        },
        threads::ProjectPlace,
    };

    #[gpui::test]
    fn the_row_under_the_message_box_says_where_the_agent_works(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let branch =
            "a-branch-name-that-is-much-too-long-to-fit-beside-the-model-in-a-small-window";
        let folder = repo_on(branch);
        let (shell, cx) = open_threads(cx, [2]);
        assert!(cx.debug_bounds("reply-folder").is_some(), "No project");
        assert!(cx.debug_bounds("reply-branch").is_none());
        shell.update_in(cx, |shell, window, cx| {
            shell.thread_mut(0).expect("the thread").workspace = WorkspaceTarget::Project {
                name: "Kratos".into(),
                folder: folder.path().to_path_buf(),
                place: ProjectPlace::LocalCheckout,
            };
            shell.sync_panes_folder(window, cx);
            shell.panes.git.clone().update(cx, |git, cx| {
                git.watch(Some(crate::git_tab::Pace::Closely), cx)
            });
            cx.notify();
        });
        cx.run_until_parked();
        let wide = cx.debug_bounds("reply-folder").expect("the project shows");
        cx.simulate_resize(size(px(640.), px(700.)));
        settle(cx);
        let tray = cx.debug_bounds("reply-tray").expect("the row");
        let folder = cx.debug_bounds("reply-folder").expect("the project shows");
        let branch = cx.debug_bounds("reply-branch").expect("the branch shows");
        let context = cx.debug_bounds("reply-context").expect("the ring shows");
        assert_eq!(
            folder.size.width, wide.size.width,
            "only the branch shortens"
        );
        assert!(folder.right() <= branch.left());
        assert!(context.right() <= tray.right(), "{context:?} {tray:?}");
        cx.simulate_click(branch.center(), Modifiers::none());
        shell.read_with(cx, |shell, _| {
            assert!(shell.panes.panel.shows(PanelTab::Changes));
        });
    }
}
