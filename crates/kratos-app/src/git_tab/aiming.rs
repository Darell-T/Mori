use gpui::Context;

use super::{ChatFile, GitTab, Reading, Showing, is_feature_branch};
use crate::git::{Scope, Snapshot};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Aiming {
    #[default]
    Settled,
    AtFirstFiles,
    TryingTheBranch,
}

fn has_own_commits(snapshot: &Snapshot) -> bool {
    let branch = &snapshot.status.branch;
    is_feature_branch(branch, snapshot.base()) || (branch.ahead > 0 && snapshot.base().is_some())
}

impl GitTab {
    pub(crate) fn aim_at_first_files(&mut self, cx: &mut Context<Self>) {
        self.aiming = Aiming::AtFirstFiles;
        self.keep_aiming(cx);
    }

    pub(super) fn keep_aiming(&mut self, cx: &mut Context<Self>) {
        let wanted = match self.aiming {
            Aiming::Settled => return,
            Aiming::AtFirstFiles => self.first_scope_with_files(),
            Aiming::TryingTheBranch => self.branch_unless_empty(),
        };
        let Some(wanted) = wanted else {
            return;
        };
        let is_first_try = self.aiming == Aiming::AtFirstFiles;
        self.aiming = if is_first_try && wanted == Showing::Repo(Scope::Branch) {
            Aiming::TryingTheBranch
        } else {
            Aiming::Settled
        };
        self.turn_to(wanted, cx);
    }

    fn first_scope_with_files(&self) -> Option<Showing> {
        let is_in_chat = match &self.chat.read {
            Reading::Loading => return None,
            Reading::Read(files) => !files.is_empty(),
            Reading::Failed(_) => false,
        };
        if is_in_chat {
            return Some(Showing::ThisChat);
        }
        match &self.project.read {
            Reading::Loading => None,
            Reading::Failed(_) => Some(self.usual_scope()),
            Reading::Read(looked) => Some(self.first_repo_scope(&looked.snapshot)),
        }
    }

    fn first_repo_scope(&self, snapshot: &Snapshot) -> Showing {
        if !snapshot.status.files.is_empty() {
            Showing::Repo(Scope::Uncommitted)
        } else if has_own_commits(snapshot) {
            Showing::Repo(Scope::Branch)
        } else {
            self.usual_scope()
        }
    }

    fn branch_unless_empty(&self) -> Option<Showing> {
        match &self.project.read {
            Reading::Loading => None,
            Reading::Read(looked) if !looked.snapshot.diffs.is_empty() => {
                Some(Showing::Repo(Scope::Branch))
            }
            Reading::Read(_) | Reading::Failed(_) => Some(self.usual_scope()),
        }
    }

    fn usual_scope(&self) -> Showing {
        if self.chat.chat().is_some() {
            Showing::ThisChat
        } else {
            Showing::Repo(Scope::Uncommitted)
        }
    }

    pub(super) fn files_in(&self, showing: Showing) -> Option<usize> {
        match showing {
            Showing::ThisChat => self.chat.files().map(<[ChatFile]>::len),
            Showing::Repo(Scope::Uncommitted) => {
                self.snapshot().map(|snapshot| snapshot.status.files.len())
            }
            Showing::Repo(Scope::Branch) => None,
        }
    }
}
