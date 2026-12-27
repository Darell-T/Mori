use std::path::{Path, PathBuf};

use super::git::{self, CHECKOUT};
use super::{PlaceError, Worktrees};

const MAX_PATCH_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    tree: String,
}

impl Snapshot {
    pub(crate) fn of_tree(tree: String) -> Snapshot {
        Snapshot { tree }
    }

    pub(crate) fn into_tree(self) -> String {
        self.tree
    }
}

impl Worktrees {
    pub(crate) async fn snapshot(&self, folder: &Path) -> Result<Snapshot, PlaceError> {
        let index_args = ["rev-parse", "--path-format=absolute", "--git-path", "index"];
        let index = self.git.run(folder, &index_args, git::QUICK).await?;
        let index = PathBuf::from(index.trim());
        let scratch = self.scratch_index();
        if let Err(source) = tokio::fs::copy(&index, &*scratch).await
            && source.kind() != std::io::ErrorKind::NotFound
        {
            return Err(PlaceError::io(&index, source));
        }
        self.git
            .run_in_index(folder, &["add", "--all", "--", "."], CHECKOUT, &scratch)
            .await?;
        let tree = self
            .git
            .run_in_index(folder, &["write-tree"], git::QUICK, &scratch)
            .await?;
        Ok(Snapshot {
            tree: tree.trim().to_owned(),
        })
    }

    pub(crate) async fn files_between(
        &self,
        folder: &Path,
        before: &Snapshot,
        after: &Snapshot,
    ) -> Result<Vec<String>, PlaceError> {
        if before == after {
            return Ok(Vec::new());
        }
        let args = [
            "diff",
            "--name-only",
            "--no-renames",
            "--relative",
            "-z",
            &before.tree,
            &after.tree,
        ];
        let listed = self.git.run(folder, &args, git::QUICK).await?;
        Ok(listed
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect())
    }

    pub(crate) async fn patch_between(
        &self,
        folder: &Path,
        before: &Snapshot,
        after: &Snapshot,
    ) -> Result<String, PlaceError> {
        let args = [
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--relative",
            "--unified=10",
            &before.tree,
            &after.tree,
        ];
        let patch = self
            .git
            .read_in_index(
                folder,
                &args,
                git::QUICK,
                &self.scratch_index(),
                MAX_PATCH_BYTES,
            )
            .await?;
        Ok(patch.text)
    }

    pub(crate) async fn uncommitted_files(&self, folder: &Path) -> Result<usize, PlaceError> {
        let args = [
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--no-renames",
            "-z",
        ];
        let listed = self.git.run(folder, &args, git::QUICK).await?;
        Ok(listed.split('\0').filter(|line| !line.is_empty()).count())
    }
}
