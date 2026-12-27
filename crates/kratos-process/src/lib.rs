pub mod output;
mod search_path;
pub mod transport;

pub use output::MAX_LINE_BYTES;
pub use search_path::search_path;
pub use transport::{ChildExit, StdoutReader, Transport, TransportLease, WriteQueue};

use std::ffi::{OsStr, OsString};
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix::Tree;
#[cfg(windows)]
use windows::Tree;

#[cfg(windows)]
pub use windows::contain_current_process;

pub fn command_without_window(program: impl AsRef<OsStr>) -> Command {
    let command = Command::new(program);
    #[cfg(windows)]
    let command = windows::without_window(command);
    command
}

#[derive(Clone, Debug)]
pub struct ChildLaunch {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub env_remove: Vec<OsString>,
    pub env_set: Vec<(OsString, OsString)>,
}

impl ChildLaunch {
    pub fn spawn(&self) -> io::Result<OwnedChild> {
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .current_dir(&self.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in &self.env_remove {
            command.env_remove(name);
        }
        for (name, value) in &self.env_set {
            command.env(name, value);
        }
        OwnedChild::spawn(command)
    }
}

#[derive(Debug)]
pub struct OwnedChild {
    tree: Tree,
    child: Child,
}

impl OwnedChild {
    pub fn spawn(mut command: Command) -> io::Result<OwnedChild> {
        let (tree, child) = Tree::spawn(&mut command)?;
        Ok(OwnedChild { tree, child })
    }

    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.child.stderr.take()
    }

    pub fn end_tree(&mut self) -> io::Result<()> {
        self.tree.end()
    }

    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        self.tree.wait(&mut self.child).await
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        let _ = self.end_tree();
    }
}

pub async fn wait_with_shutdown(
    child: &mut OwnedChild,
    shutdown: impl Future<Output = Duration>,
) -> io::Result<ExitStatus> {
    let status = tokio::select! {
        status = child.wait() => status,
        timeout = shutdown => {
            match tokio::time::timeout(timeout, child.wait()).await {
                Ok(status) => status,
                Err(_) => {
                    let _ = child.end_tree();
                    child.wait().await
                }
            }
        }
    };
    let _ = child.end_tree();
    status
}

pub fn is_runnable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::OwnedChild;

    #[test]
    fn wait_future_is_send() {
        fn assert_send<T: Send>(_: T) {}
        fn check(child: &mut OwnedChild) {
            assert_send(child.wait());
        }
        let _ = check as fn(&mut OwnedChild);
    }
}
