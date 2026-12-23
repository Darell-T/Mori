use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use kratos_protocol::crews::{CrewRole, CrewRunId, RosterSlotId};
use kratos_protocol::{PlaceRequest, WorktreeId};
use kratos_store::{NewPlace, StoreError};

use crate::store_thread::StoreThread;
use crate::worktrees::{PlaceError, Worktrees};

#[derive(Debug, thiserror::Error)]
pub enum CrewFolderError {
    #[error("invalid {kind} `{value}` for crew folder path")]
    InvalidSegment { kind: &'static str, value: String },
    #[error("{0}")]
    Worktree(String),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("worktree {0} is missing from the store")]
    MissingWorktree(WorktreeId),
    #[error("builder worktree {0} has no branch checked out")]
    DetachedBuilder(PathBuf),
    #[error("plan file {} is not a plain file", path.display())]
    NotPlainFile { path: PathBuf },
    #[error("cannot access {}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

const PLAN_FILE: &str = "plan.md";

impl From<PlaceError> for CrewFolderError {
    fn from(error: PlaceError) -> CrewFolderError {
        CrewFolderError::Worktree(error.to_string())
    }
}

pub fn run_dir(kratos_home: &Path, run_id: &CrewRunId) -> PathBuf {
    kratos_home.join("crews").join(run_id.as_str())
}

pub fn run_plan_path(kratos_home: &Path, run_id: &CrewRunId) -> PathBuf {
    run_dir(kratos_home, run_id).join(PLAN_FILE)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunFolder {
    dir: PathBuf,
}

impl RunFolder {
    pub fn open(kratos_home: &Path, run_id: &CrewRunId) -> Result<RunFolder, CrewFolderError> {
        validate_segment("run id", run_id.as_str())?;
        let dir = run_dir(kratos_home, run_id);
        fs::create_dir_all(&dir).map_err(|source| io_error(&dir, source))?;
        Ok(RunFolder { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn plan_path(&self) -> PathBuf {
        self.dir.join(PLAN_FILE)
    }

    pub fn read_plan(&self) -> Result<String, CrewFolderError> {
        let path = self.ensure_plain_plan()?;
        fs::read_to_string(&path).map_err(|source| io_error(&path, source))
    }

    pub fn write_plan(&self, markdown: &str) -> Result<(), CrewFolderError> {
        match self.ensure_plain_plan() {
            Ok(path) => fs::write(&path, markdown).map_err(|source| io_error(&path, source)),
            Err(CrewFolderError::Io { path, source })
                if source.kind() == io::ErrorKind::NotFound =>
            {
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                    .and_then(|mut file| file.write_all(markdown.as_bytes()))
                    .map_err(|source| io_error(&path, source))
            }
            Err(error) => Err(error),
        }
    }

    fn ensure_plain_plan(&self) -> Result<PathBuf, CrewFolderError> {
        let path = self.plan_path();
        let meta = fs::symlink_metadata(&path).map_err(|source| io_error(&path, source))?;
        if !is_plain_file(&meta) {
            return Err(CrewFolderError::NotPlainFile { path });
        }
        Ok(path)
    }
}

fn is_plain_file(meta: &fs::Metadata) -> bool {
    let file_type = meta.file_type();
    if !file_type.is_file() || file_type.is_symlink() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return false;
        }
    }
    true
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuilderWorktree {
    pub worktree_id: WorktreeId,
    pub slot_id: RosterSlotId,
    pub path: PathBuf,
    pub branch: String,
    pub build_dir: PathBuf,
}

impl BuilderWorktree {
    pub fn check_folder(&self) -> CheckFolder {
        CheckFolder {
            path: self.path.clone(),
            build_dir: self.build_dir.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckFolder {
    pub path: PathBuf,
    pub build_dir: PathBuf,
}

impl CheckFolder {
    pub fn build_env(&self) -> [(&'static str, &Path); 1] {
        [("CARGO_TARGET_DIR", self.build_dir.as_path())]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleCopy {
    pub role: CrewRole,
    pub path: PathBuf,
    pub commit: String,
}

pub(crate) fn copies_root(kratos_home: &Path, run_id: &CrewRunId) -> PathBuf {
    kratos_home.join("crew-copies").join(run_id.as_str())
}

pub fn role_copy_dir(kratos_home: &Path, run_id: &CrewRunId, role: CrewRole) -> PathBuf {
    copies_root(kratos_home, run_id).join(role.as_str())
}

pub fn builder_build_dir(
    kratos_home: &Path,
    run_id: &CrewRunId,
    slot_id: &RosterSlotId,
) -> PathBuf {
    copies_root(kratos_home, run_id)
        .join("builds")
        .join("builders")
        .join(slot_id.as_str())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrewFolders {
    kratos_home: PathBuf,
    run_id: CrewRunId,
    project: PathBuf,
}

impl CrewFolders {
    pub fn new(
        kratos_home: PathBuf,
        run_id: CrewRunId,
        project: PathBuf,
    ) -> Result<CrewFolders, CrewFolderError> {
        validate_segment("run id", run_id.as_str())?;
        Ok(CrewFolders {
            kratos_home,
            run_id,
            project,
        })
    }

    pub fn ensure_run_folder(&self) -> Result<RunFolder, CrewFolderError> {
        RunFolder::open(&self.kratos_home, &self.run_id)
    }

    pub async fn prepare_builder(
        &self,
        worktrees: &Worktrees,
        store: &StoreThread,
        slot_id: &RosterSlotId,
        title: &str,
    ) -> Result<BuilderWorktree, CrewFolderError> {
        validate_segment("slot id", slot_id.as_str())?;
        let place = worktrees
            .prepare(store, &self.project, &PlaceRequest::NewWorktree, title)
            .await?;
        let NewPlace::Created(worktree_id) = place else {
            return Err(CrewFolderError::Worktree(
                "expected a new worktree for crew builder".to_owned(),
            ));
        };
        self.open_builder(worktrees, store, slot_id, &worktree_id)
            .await
    }

    pub(crate) async fn open_builder(
        &self,
        worktrees: &Worktrees,
        store: &StoreThread,
        slot_id: &RosterSlotId,
        worktree_id: &WorktreeId,
    ) -> Result<BuilderWorktree, CrewFolderError> {
        let (path, branch) = builder_checkout(worktrees, store, worktree_id).await?;
        let build_dir = builder_build_dir(&self.kratos_home, &self.run_id, slot_id);
        tokio::fs::create_dir_all(&build_dir)
            .await
            .map_err(|source| io_error(&build_dir, source))?;
        Ok(BuilderWorktree {
            worktree_id: worktree_id.clone(),
            slot_id: slot_id.clone(),
            path,
            branch,
            build_dir,
        })
    }

    pub async fn sync_orchestrator_copy(
        &self,
        worktrees: &Worktrees,
        crew_branch: &str,
    ) -> Result<RoleCopy, CrewFolderError> {
        self.sync_role_copy(worktrees, CrewRole::Orchestrator, crew_branch)
            .await
    }

    pub async fn sync_reviewer_copy(
        &self,
        worktrees: &Worktrees,
        round_commit: &str,
    ) -> Result<RoleCopy, CrewFolderError> {
        self.sync_role_copy(worktrees, CrewRole::Reviewer, round_commit)
            .await
    }

    pub(crate) async fn prepare_base_copy(
        &self,
        worktrees: &Worktrees,
        base_commit: &str,
    ) -> Result<CheckFolder, CrewFolderError> {
        let copies = copies_root(&self.kratos_home, &self.run_id);
        let path = copies.join("base");
        worktrees
            .sync_detached_copy(&self.project, &path, base_commit)
            .await?;
        let build_dir = copies.join("builds").join("base");
        tokio::fs::create_dir_all(&build_dir)
            .await
            .map_err(|source| io_error(&build_dir, source))?;
        Ok(CheckFolder { path, build_dir })
    }

    pub(crate) async fn remove_base_copy(&self, worktrees: &Worktrees, copy: &CheckFolder) {
        let _ = worktrees
            .remove_detached_copy(&self.project, &copy.path)
            .await;
        let _ = tokio::fs::remove_dir_all(&copy.build_dir).await;
    }

    async fn sync_role_copy(
        &self,
        worktrees: &Worktrees,
        role: CrewRole,
        target_ref: &str,
    ) -> Result<RoleCopy, CrewFolderError> {
        let path = role_copy_dir(&self.kratos_home, &self.run_id, role);
        let commit = worktrees
            .sync_detached_copy(&self.project, &path, target_ref)
            .await?;
        Ok(RoleCopy { role, path, commit })
    }
}

async fn builder_checkout(
    worktrees: &Worktrees,
    store: &StoreThread,
    worktree_id: &WorktreeId,
) -> Result<(PathBuf, String), CrewFolderError> {
    let lookup = worktree_id.clone();
    let record = store
        .call(move |store| store.kratos_worktree(&lookup))
        .await?
        .ok_or_else(|| CrewFolderError::MissingWorktree(worktree_id.clone()))?;
    let path = PathBuf::from(&record.path);
    let branch = worktrees
        .branch_name(&path)
        .await?
        .ok_or_else(|| CrewFolderError::DetachedBuilder(path.clone()))?;
    Ok((path, branch))
}

pub(crate) fn validate_segment(kind: &'static str, value: &str) -> Result<(), CrewFolderError> {
    let invalid = value.is_empty()
        || matches!(value, "." | "..")
        || value
            .chars()
            .any(|ch| matches!(ch, '/' | '\\' | ':') || ch.is_control());
    if invalid {
        return Err(CrewFolderError::InvalidSegment {
            kind,
            value: value.to_owned(),
        });
    }
    Ok(())
}

fn io_error(path: &Path, source: io::Error) -> CrewFolderError {
    CrewFolderError::Io {
        path: path.to_path_buf(),
        source,
    }
}
