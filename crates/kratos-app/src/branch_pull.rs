use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use gpui::{AppContext as _, Context, Task};

use crate::{
    motion,
    pulls::{self, PullRequest},
};

const LOOK_EVERY: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) enum BranchPull {
    #[default]
    Unwatched,
    Watched {
        folder: PathBuf,
        branch: String,
        found: Option<Box<PullRequest>>,
        _looking: Task<()>,
    },
}

impl BranchPull {
    pub(crate) fn found(&self) -> Option<&PullRequest> {
        match self {
            Self::Unwatched => None,
            Self::Watched { found, .. } => found.as_deref(),
        }
    }

    fn is_watching(&self, wanted: Option<(&Path, &str)>) -> bool {
        match self {
            Self::Unwatched => wanted.is_none(),
            Self::Watched { folder, branch, .. } => wanted == Some((folder, branch)),
        }
    }

    pub(crate) fn watch(&mut self, wanted: Option<(&Path, &str)>, cx: &mut Context<Self>) {
        if self.is_watching(wanted) {
            return;
        }
        *self = match wanted {
            None => Self::Unwatched,
            Some((folder, branch)) => Self::Watched {
                folder: folder.to_path_buf(),
                branch: branch.to_owned(),
                found: None,
                _looking: Self::look(folder.to_path_buf(), branch.to_owned(), cx),
            },
        };
        cx.notify();
    }

    fn look(folder: PathBuf, branch: String, cx: &Context<Self>) -> Task<()> {
        cx.spawn(async move |watched, cx| {
            loop {
                if cx.update(|cx| motion::is_out_of_sight(cx)) {
                    cx.background_executor().timer(LOOK_EVERY).await;
                    continue;
                }
                let (folder, branch) = (folder.clone(), branch.clone());
                let answer = cx
                    .background_spawn(async move { pulls::for_branch(&folder, &branch) })
                    .await;
                let told = watched.update(cx, |watched, cx| {
                    if let (Self::Watched { found, .. }, Ok(pull)) = (watched, answer)
                        && found.as_deref() != pull.as_ref()
                    {
                        *found = pull.map(Box::new);
                        cx.notify();
                    }
                });
                if told.is_err() {
                    break;
                }
                cx.background_executor().timer(LOOK_EVERY).await;
            }
        })
    }

    #[cfg(test)]
    pub(crate) fn already_found(folder: &Path, pull: PullRequest) -> Self {
        Self::Watched {
            folder: folder.to_path_buf(),
            branch: pull.branch.clone(),
            found: Some(Box::new(pull)),
            _looking: Task::ready(()),
        }
    }
}
