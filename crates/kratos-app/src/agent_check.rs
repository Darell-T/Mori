use std::{
    env,
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    thread,
    time::{Duration, Instant},
};

use kratos_acp_client::locate_agy;
use kratos_claude_client::locate_claude;
use kratos_codex_client::locate_codex;
use kratos_protocol::Provider as EngineProvider;

use crate::{cli, provider::Provider, terminal::ShellFamily};

const ANSWER_WITHIN: Duration = Duration::from_secs(10);
const LOOK_AGAIN: Duration = Duration::from_millis(25);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Readiness {
    Unchecked,
    Connected,
    SignedOut,
    NotInstalled,
    Unclear,
}

impl Readiness {
    pub(crate) fn next_step(self) -> Option<Step> {
        match self {
            Self::SignedOut => Some(Step::SignIn),
            Self::NotInstalled => Some(Step::Install),
            Self::Unchecked | Self::Connected | Self::Unclear => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    SignIn,
    Install,
}

impl Step {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::SignIn => "Sign in",
            Self::Install => "Install",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Connection {
    pub(crate) provider: Provider,
    pub(crate) find: fn(&OsStr) -> Option<PathBuf>,
    pub(crate) status: &'static [&'static str],
    pub(crate) signed_out: &'static str,
    pub(crate) sign_in: &'static str,
    pub(crate) install_in_powershell: &'static str,
    pub(crate) install_in_unix: &'static str,
}

const CLAUDE: Connection = Connection {
    provider: Provider::Claude,
    find: |path| locate_claude(env::var_os("CLAUDE_EXE").as_deref(), Some(path)).ok(),
    status: &["auth", "status"],
    signed_out: "\"loggedIn\":false",
    sign_in: "claude auth login",
    install_in_powershell: "irm https://claude.ai/install.ps1 | iex",
    install_in_unix: "curl -fsSL https://claude.ai/install.sh | bash",
};

const CHATGPT: Connection = Connection {
    provider: Provider::OpenAi,
    find: |path| locate_codex(env::var_os("CODEX_EXE").as_deref(), Some(path)).ok(),
    status: &["login", "status"],
    signed_out: "Notloggedin",
    sign_in: "codex login",
    install_in_powershell: "powershell -ExecutionPolicy ByPass -c \"irm https://chatgpt.com/codex/install.ps1 | iex\"",
    install_in_unix: "curl -fsSL https://chatgpt.com/codex/install.sh | sh",
};

const ANTIGRAVITY: Connection = Connection {
    provider: Provider::Antigravity,
    find: |path| locate_agy(env::var_os("AGY_EXE").as_deref(), Some(path)).ok(),
    status: &["login", "--status"],
    signed_out: "notsignedin",
    sign_in: "agy login",
    install_in_powershell: "irm https://antigravity.google/cli/install.ps1 -OutFile install.ps1; powershell -ExecutionPolicy Bypass -File .\\install.ps1; del install.ps1",
    install_in_unix: "curl -fsSL https://antigravity.google/cli/install.sh | bash",
};

pub(crate) fn offered() -> Vec<Connection> {
    [CLAUDE, CHATGPT, ANTIGRAVITY]
        .into_iter()
        .filter(|connection| EngineProvider::try_from(connection.provider).is_ok())
        .collect()
}

impl Connection {
    pub(crate) fn command(&self, step: Step, shell: ShellFamily) -> Option<&'static str> {
        match (step, shell) {
            (_, ShellFamily::Wsl) => None,
            (Step::SignIn, _) => Some(self.sign_in),
            (Step::Install, ShellFamily::PowerShell) => Some(self.install_in_powershell),
            (Step::Install, ShellFamily::Unix) => Some(self.install_in_unix),
            (Step::Install, ShellFamily::GitBash | ShellFamily::CommandPrompt) => None,
        }
    }

    pub(crate) fn look(&self, path: &OsStr) -> Readiness {
        match (self.find)(path) {
            Some(program) => self.ask(&program, ANSWER_WITHIN),
            None => Readiness::NotInstalled,
        }
    }

    fn ask(&self, program: &Path, within: Duration) -> Readiness {
        match answer(program, self.status, within) {
            Ok(Answer::Succeeded(_)) => Readiness::Connected,
            Ok(Answer::Refused(words)) if words.contains(self.signed_out) => Readiness::SignedOut,
            Ok(Answer::Refused(_) | Answer::Late) | Err(_) => Readiness::Unclear,
        }
    }
}

pub(crate) fn said_by(program: &Path, args: &[&str]) -> io::Result<String> {
    match answer(program, args, ANSWER_WITHIN)? {
        Answer::Succeeded(words) => Ok(words),
        Answer::Refused(words) => Err(io::Error::other(words)),
        Answer::Late => Err(io::ErrorKind::TimedOut.into()),
    }
}

enum Answer {
    Succeeded(String),
    Refused(String),
    Late,
}

fn answer(program: &Path, args: &[&str], within: Duration) -> io::Result<Answer> {
    let mut child = cli::command(program)
        .args(args)
        .current_dir(env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if !ends_within(&mut child, within)? {
        child.kill()?;
        child.wait()?;
        return Ok(Answer::Late);
    }
    let said = child.wait_with_output()?;
    if said.status.success() {
        return Ok(Answer::Succeeded(
            String::from_utf8_lossy(&said.stdout).into_owned(),
        ));
    }
    let mut words = String::from_utf8_lossy(&[said.stdout, said.stderr].concat()).into_owned();
    words.retain(|letter| !letter.is_whitespace());
    Ok(Answer::Refused(words))
}

fn ends_within(child: &mut Child, limit: Duration) -> io::Result<bool> {
    let deadline = Instant::now() + limit;
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            return Ok(false);
        }
        thread::sleep(LOOK_AGAIN);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(folder: &Path, on_windows: &str, on_unix: &str) -> PathBuf {
        if cfg!(windows) {
            let program = folder.join("fake.cmd");
            std::fs::write(&program, format!("@echo off\r\n{on_windows}\r\n")).unwrap();
            return program;
        }
        let program = folder.join("fake");
        std::fs::write(&program, format!("#!/bin/sh\n{on_unix}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        program
    }

    fn asked(connection: Connection, on_windows: &str, on_unix: &str) -> Readiness {
        let folder = tempfile::tempdir().unwrap();
        let program = fake(folder.path(), on_windows, on_unix);
        connection.ask(&program, ANSWER_WITHIN)
    }

    #[test]
    fn each_program_s_own_words_for_signed_out_are_understood() {
        let claude = "echo {  \"loggedIn\": false }";
        assert_eq!(
            asked(
                CLAUDE,
                &format!("{claude}\r\nexit /b 1"),
                "echo '{ \"loggedIn\": false }'; exit 1"
            ),
            Readiness::SignedOut
        );
        assert_eq!(
            asked(
                CHATGPT,
                "echo Not logged in 1>&2\r\nexit /b 1",
                "echo Not logged in >&2; exit 1"
            ),
            Readiness::SignedOut
        );
    }

    #[test]
    fn agy_s_words_for_signed_out_are_understood() {
        let words = "Error: not signed in; run 'agy login' to sign in";
        assert_eq!(
            asked(
                ANTIGRAVITY,
                &format!("echo {words} 1>&2\r\nexit /b 1"),
                &format!("echo \"{words}\" >&2; exit 1")
            ),
            Readiness::SignedOut
        );
    }

    #[test]
    fn a_check_that_succeeds_means_connected() {
        assert_eq!(asked(CLAUDE, "exit /b 0", "exit 0"), Readiness::Connected);
    }

    #[test]
    fn a_check_that_fails_or_never_answers_is_not_called_signed_out() {
        assert_eq!(
            asked(
                CLAUDE,
                "echo no network 1>&2\r\nexit /b 1",
                "echo no network >&2; exit 1"
            ),
            Readiness::Unclear
        );
        let folder = tempfile::tempdir().unwrap();
        let slow = fake(folder.path(), "ping -n 3 127.0.0.1 >nul", "exec sleep 2");
        assert_eq!(
            CLAUDE.ask(&slow, Duration::from_millis(100)),
            Readiness::Unclear
        );
    }

    #[test]
    fn a_program_that_is_not_there_needs_installing() {
        let missing = Connection {
            find: |_| None,
            ..CLAUDE
        };
        assert_eq!(missing.look(OsStr::new("")), Readiness::NotInstalled);
    }

    #[test]
    fn an_install_line_is_only_given_to_a_shell_that_can_run_it() {
        for connection in offered() {
            for shell in [ShellFamily::GitBash, ShellFamily::CommandPrompt] {
                assert_eq!(connection.command(Step::Install, shell), None);
                assert!(connection.command(Step::SignIn, shell).is_some());
            }
            assert_eq!(connection.command(Step::SignIn, ShellFamily::Wsl), None);
            let powershell = connection.command(Step::Install, ShellFamily::PowerShell);
            assert!(powershell.is_some_and(|line| line.contains("irm https://")));
        }
    }
}
