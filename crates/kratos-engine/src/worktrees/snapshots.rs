use std::io;
use std::path::{Path, PathBuf};

use uuid::Uuid;

use super::git::{self, CHECKOUT, Git};
use super::{PlaceError, Worktrees};

const MAX_PATCH_BYTES: usize = 8 * 1024 * 1024;
const MAX_UNTRACKED_FILE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    tree: String,
}

impl Snapshot {
    pub(crate) fn of_tree(tree: String) -> Snapshot {
        Snapshot { tree }
    }

    pub(crate) fn tree(&self) -> &str {
        &self.tree
    }
}

pub(super) struct OwnGit {
    pub git: Git,
    users_index: PathBuf,
}

impl Worktrees {
    pub(crate) async fn snapshot(&self, folder: &Path) -> Result<Snapshot, PlaceError> {
        let own = self.own_git(folder).await?;
        let scratch = self.scratch_index();
        copy_index(own.users_index.clone(), scratch.to_path_buf())
            .await
            .map_err(|source| PlaceError::io(&own.users_index, source))?;
        let update = own
            .git
            .run_in_index(folder, &["add", "--update"], CHECKOUT, &scratch);
        let listing = own.git.run_bytes(
            folder,
            &[
                "ls-files",
                "--others",
                "--exclude-standard",
                "-z",
                "--",
                ".",
            ],
            CHECKOUT,
        );
        let (_, untracked) = tokio::try_join!(update, listing)?;
        let small = small_files(folder.to_path_buf(), untracked)
            .await
            .map_err(|source| PlaceError::io(folder, source))?;
        if !small.is_empty() {
            let args = [
                "update-index",
                "--add",
                "--remove",
                "--replace",
                "-z",
                "--stdin",
            ];
            own.git
                .run_in_index_with_input(folder, &args, small, CHECKOUT, &scratch)
                .await?;
        }
        let tree = own
            .git
            .run_in_index(folder, &["write-tree"], git::QUICK, &scratch)
            .await?;
        Ok(Snapshot { tree })
    }

    pub(super) async fn own_git(&self, folder: &Path) -> Result<OwnGit, PlaceError> {
        let args = ["--git-path", "index", "--git-path", "objects"];
        let lines = self
            .rev_parse_lines(folder, &args)
            .await?
            .ok_or_else(|| PlaceError::NotARepository(folder.display().to_string()))?;
        let [index, objects] = lines.as_slice() else {
            return Err(PlaceError::UnreadableGit {
                command: format!("rev-parse --path-format=absolute {}", args.join(" ")),
                output: lines.join("\n"),
            });
        };
        let own_objects = self.own_objects_beside(objects).await?;
        Ok(OwnGit {
            git: self.git.writing_objects_to(own_objects),
            users_index: PathBuf::from(index),
        })
    }

    async fn own_objects_beside(&self, users_objects: &str) -> Result<PathBuf, PlaceError> {
        let name = Uuid::new_v5(&Uuid::NAMESPACE_URL, users_objects.as_bytes());
        let folder = self.objects.join(name.to_string());
        let info = folder.join("info");
        let alternates = info.join("alternates");
        let wanted = format!("{users_objects}\n");
        let _one_at_a_time = self.preparing_objects.lock().await;
        let written = tokio::fs::read_to_string(&alternates).await;
        if written.is_ok_and(|written| written == wanted) {
            return Ok(folder);
        }
        tokio::fs::create_dir_all(&info)
            .await
            .map_err(|source| PlaceError::io(&info, source))?;
        tokio::fs::write(&alternates, wanted)
            .await
            .map_err(|source| PlaceError::io(&alternates, source))?;
        Ok(folder)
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
        let own = self.own_git(folder).await?;
        let listed = own.git.run(folder, &args, git::QUICK).await?;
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
        let own = self.own_git(folder).await?;
        let patch = own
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

async fn copy_index(users_index: PathBuf, copy: PathBuf) -> io::Result<()> {
    off_the_runtime(move || {
        let modified = match std::fs::metadata(&users_index) {
            Ok(about) => about.modified()?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        std::fs::copy(&users_index, &copy)?;
        std::fs::File::options()
            .write(true)
            .open(&copy)?
            .set_modified(modified)
    })
    .await
}

async fn small_files(folder: PathBuf, listed: Vec<u8>) -> io::Result<Vec<u8>> {
    off_the_runtime(move || {
        let mut small = Vec::new();
        for path in listed.split(|&byte| byte == 0) {
            if is_small_file(&folder, path) {
                small.extend_from_slice(path);
                small.push(0);
            }
        }
        Ok(small)
    })
    .await
}

fn is_small_file(folder: &Path, path: &[u8]) -> bool {
    if path.is_empty() || path.ends_with(b"/") {
        return false;
    }
    git::file_in(folder, path)
        .and_then(|file| std::fs::symlink_metadata(file).ok())
        .is_some_and(|about| about.len() <= MAX_UNTRACKED_FILE_BYTES)
}

async fn off_the_runtime<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}
