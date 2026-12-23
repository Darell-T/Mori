use std::collections::VecDeque;
use std::process::Stdio;
use std::time::Duration;

use kratos_process::OwnedChild;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::crews::folders::CheckFolder;
use crate::crews::prompts::{CheckOutcome, CheckReceipt};
use crate::crews::runner::CrewRunnerError;

pub(super) const AUTO_CHECK_TIMEOUT: Duration = Duration::from_secs(600);
const RECEIPT_PIPE_BYTES: usize = 64 * 1024;
const REPORT_PIPE_BYTES: usize = 32 * 1024 * 1024;

pub(super) struct CheckRun {
    pub receipt: CheckReceipt,
    pub printed: Printed,
}

pub(super) enum Printed {
    Whole { stdout: String, stderr: String },
    TooMuchToKeep,
}

pub(super) async fn run_check(
    folder: &CheckFolder,
    command: &str,
    timeout: Duration,
) -> Result<CheckRun, CrewRunnerError> {
    let mut cmd = shell_command(command);
    cmd.current_dir(&folder.path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in folder.build_env() {
        cmd.env(key, value);
    }
    let mut child = OwnedChild::spawn(cmd).map_err(|error| {
        CrewRunnerError::Protocol(format!("auto-check failed to start: {error}"))
    })?;
    let stdout = child.take_stdout();
    let stderr = child.take_stderr();
    let run = async {
        let out = read_pipe(stdout, REPORT_PIPE_BYTES);
        let err = read_pipe(stderr, REPORT_PIPE_BYTES);
        let status = child.wait();
        tokio::join!(out, err, status)
    };
    let Ok((stdout, stderr, status)) = tokio::time::timeout(timeout, run).await else {
        let _ = child.end_tree();
        let seconds = timeout.as_secs();
        return Ok(CheckRun {
            receipt: receipt(
                command,
                CheckOutcome::TimedOut,
                format!("Auto-check timed out after {seconds} seconds."),
            ),
            printed: Printed::Whole {
                stdout: String::new(),
                stderr: String::new(),
            },
        });
    };
    let status = status.map_err(|error| {
        CrewRunnerError::Protocol(format!("auto-check failed to complete: {error}"))
    })?;
    let outcome = if status.success() {
        CheckOutcome::Passed
    } else {
        CheckOutcome::Failed {
            exit_code: status.code(),
        }
    };
    Ok(CheckRun {
        receipt: receipt(command, outcome, receipt_output(&stdout, &stderr)),
        printed: printed(&stdout, &stderr),
    })
}

fn receipt(command: &str, outcome: CheckOutcome, output: String) -> CheckReceipt {
    CheckReceipt {
        command: command.to_owned(),
        outcome,
        output,
        put_back: Vec::new(),
    }
}

fn printed(stdout: &[u8], stderr: &[u8]) -> Printed {
    if stdout.len() >= REPORT_PIPE_BYTES || stderr.len() >= REPORT_PIPE_BYTES {
        return Printed::TooMuchToKeep;
    }
    Printed::Whole {
        stdout: String::from_utf8_lossy(stdout).into_owned(),
        stderr: String::from_utf8_lossy(stderr).into_owned(),
    }
}

fn receipt_output(stdout: &[u8], stderr: &[u8]) -> String {
    let mut combined = String::from_utf8_lossy(last_bytes(stdout)).into_owned();
    let stderr_text = String::from_utf8_lossy(last_bytes(stderr));
    if !stderr_text.is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&stderr_text);
    }
    combined
}

fn last_bytes(bytes: &[u8]) -> &[u8] {
    &bytes[bytes.len().saturating_sub(RECEIPT_PIPE_BYTES)..]
}

#[cfg(windows)]
fn shell_command(command: &str) -> Command {
    let mut c = Command::new("cmd");
    c.raw_arg("/S")
        .raw_arg("/C")
        .raw_arg(format!("\"{command}\""));
    c
}

#[cfg(not(windows))]
fn shell_command(command: &str) -> Command {
    let mut c = Command::new("sh");
    c.args(["-c", command]);
    c
}

async fn read_pipe<R: tokio::io::AsyncRead + Unpin>(pipe: Option<R>, limit: usize) -> Vec<u8> {
    let Some(mut pipe) = pipe else {
        return Vec::new();
    };
    let mut tail: VecDeque<u8> = VecDeque::new();
    let mut chunk = vec![0u8; 8192];
    loop {
        match pipe.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => append_bounded_tail(&mut tail, &chunk[..read], limit),
        }
    }
    tail.into_iter().collect()
}

fn append_bounded_tail(tail: &mut VecDeque<u8>, chunk: &[u8], limit: usize) {
    if chunk.len() >= limit {
        tail.clear();
        tail.extend(&chunk[chunk.len() - limit..]);
        return;
    }
    let overflow = tail.len().saturating_add(chunk.len()).saturating_sub(limit);
    tail.drain(..overflow);
    tail.extend(chunk);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_folder(dir: &std::path::Path) -> CheckFolder {
        #[cfg(windows)]
        kratos_process::contain_current_process().unwrap();
        CheckFolder {
            path: dir.to_path_buf(),
            build_dir: dir.join("build"),
        }
    }

    #[tokio::test]
    async fn auto_check_preserves_quoted_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let folder = check_folder(dir.path());
        let command = if cfg!(windows) {
            r#"echo "hello world""#
        } else {
            r#"printf '%s' "hello world""#
        };
        let receipt = run_check(&folder, command, Duration::from_secs(10))
            .await
            .unwrap()
            .receipt;
        assert_eq!(receipt.outcome, CheckOutcome::Passed);
        let expected = if cfg!(windows) {
            r#""hello world""#
        } else {
            "hello world"
        };
        assert_eq!(receipt.output.trim(), expected);
    }

    #[tokio::test]
    async fn auto_check_times_out_hanging_command() {
        let dir = tempfile::tempdir().unwrap();
        let folder = check_folder(dir.path());
        let command = if cfg!(windows) {
            "ping -n 10 127.0.0.1"
        } else {
            "sleep 10"
        };
        let receipt = run_check(&folder, command, Duration::from_millis(200))
            .await
            .unwrap()
            .receipt;
        assert_eq!(receipt.outcome, CheckOutcome::TimedOut);
    }

    #[tokio::test]
    async fn auto_check_separates_stdout_without_trailing_newline_from_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let folder = check_folder(dir.path());
        let command = if cfg!(windows) {
            "<nul set /p=stdout-line& echo stderr-line 1>&2"
        } else {
            "printf 'stdout-line'; printf 'stderr-line\n' >&2"
        };
        let receipt = run_check(&folder, command, Duration::from_secs(10))
            .await
            .unwrap()
            .receipt;
        assert_eq!(receipt.outcome, CheckOutcome::Passed);
        let lines: Vec<&str> = receipt.output.lines().map(str::trim).collect();
        assert_eq!(
            lines,
            vec!["stdout-line", "stderr-line"],
            "expected newline between stdout and stderr, got {:?}",
            receipt.output
        );
    }

    #[tokio::test]
    async fn read_pipe_bounds_output_to_trailing_window() {
        let total = 100 * 1024;
        let mut payload = vec![b'a'; total - 8];
        payload.extend_from_slice(b"TAIL-END");
        let bytes = read_pipe(Some(std::io::Cursor::new(payload)), 64 * 1024).await;
        assert!(
            bytes.len() <= 64 * 1024,
            "read_pipe must cap memory to trailing window, got {} bytes",
            bytes.len()
        );
        assert!(bytes.ends_with(b"TAIL-END"));
    }
}
