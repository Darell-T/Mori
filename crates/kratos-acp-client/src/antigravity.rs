use std::ffi::OsStr;
use std::path::PathBuf;

use kratos_process::is_runnable;

const PROGRAM: &str = if cfg!(windows) { "agy.exe" } else { "agy" };

pub fn locate_agy(agy_exe: Option<&OsStr>, path: Option<&OsStr>) -> Result<PathBuf, LocateError> {
    if let Some(chosen) = agy_exe.filter(|value| !value.is_empty()).map(PathBuf::from) {
        return if is_runnable(&chosen) {
            Ok(chosen)
        } else {
            Err(LocateError::InvalidOverride(chosen))
        };
    }
    path.into_iter()
        .flat_map(std::env::split_paths)
        .map(|folder| folder.join(PROGRAM))
        .find(|candidate| is_runnable(candidate))
        .ok_or(LocateError::NotOnPath)
}

#[derive(Debug, thiserror::Error)]
pub enum LocateError {
    #[error("AGY_EXE names {}, which is not a runnable file", .0.display())]
    InvalidOverride(PathBuf),
    #[error("cannot find agy on PATH; install the Antigravity CLI or set AGY_EXE")]
    NotOnPath,
}
