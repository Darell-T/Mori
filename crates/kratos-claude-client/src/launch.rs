use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use kratos_process::OwnedChild;
use tokio::process::Command;

use crate::{ConnectError, SessionStart};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PermissionMode {
    #[default]
    Default,
    Auto,
    Plan,
    BypassPermissions,
}

impl PermissionMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Auto => "auto",
            Self::Plan => "plan",
            Self::BypassPermissions => "bypassPermissions",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingSource {
    User,
    Project,
    Local,
}

impl SettingSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
            Self::Local => "local",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum McpConfig {
    #[default]
    None,
    Add(String),
    Only(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BuiltInTools {
    #[default]
    All,
    Only(Vec<String>),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HookEvents {
    #[default]
    LeftOut,
    Included,
}

#[derive(Clone, Debug)]
pub struct Launch {
    pub program: PathBuf,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: PermissionMode,
    pub setting_sources: Vec<SettingSource>,
    pub session: SessionStart,
    pub mcp_config: McpConfig,
    pub built_in_tools: BuiltInTools,
    pub hook_events: HookEvents,
    pub disallowed_tools: Vec<String>,
    pub added_instructions: Option<String>,
    pub env_set: Vec<(OsString, OsString)>,
    pub control_timeout: Duration,
    pub close_timeout: Duration,
    pub max_line_bytes: usize,
}

impl Launch {
    #[must_use]
    pub fn new(program: PathBuf, cwd: PathBuf, session: SessionStart) -> Self {
        Self {
            program,
            cwd,
            session,
            model: None,
            effort: None,
            permission_mode: PermissionMode::Default,
            setting_sources: Vec::new(),
            mcp_config: McpConfig::None,
            built_in_tools: BuiltInTools::All,
            hook_events: HookEvents::LeftOut,
            disallowed_tools: Vec::new(),
            added_instructions: None,
            env_set: Vec::new(),
            control_timeout: Duration::from_secs(30),
            close_timeout: Duration::from_secs(5),
            max_line_bytes: crate::MAX_LINE_BYTES,
        }
    }
}

pub(crate) fn command_args(launch: &Launch) -> Vec<OsString> {
    let sources = launch
        .setting_sources
        .iter()
        .map(|source| source.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let mut args: Vec<OsString> = [
        "--output-format",
        "stream-json",
        "--verbose",
        "--input-format",
        "stream-json",
        "--permission-prompt-tool=stdio",
        "--include-partial-messages",
        "--replay-user-messages",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    if launch.hook_events == HookEvents::Included {
        args.push("--include-hook-events".into());
    }
    args.extend(launch.session.flags().into_iter().map(OsString::from));
    args.push(format!("--permission-mode={}", launch.permission_mode.as_str()).into());
    args.push(format!("--setting-sources={sources}").into());
    if let Some(model) = &launch.model {
        args.push(format!("--model={model}").into());
    }
    if let Some(effort) = &launch.effort {
        args.push(format!("--effort={effort}").into());
    }
    if launch.permission_mode == PermissionMode::BypassPermissions {
        args.push("--allow-dangerously-skip-permissions".into());
    }
    match &launch.built_in_tools {
        BuiltInTools::All => {}
        BuiltInTools::Only(tools) => {
            args.push("--tools".into());
            args.push(tools.join(",").into());
        }
    }
    if !launch.disallowed_tools.is_empty() {
        args.push("--disallowedTools".into());
        args.push(launch.disallowed_tools.join(",").into());
    }
    if let Some(instructions) = &launch.added_instructions {
        args.push(format!("--append-system-prompt={instructions}").into());
    }
    match &launch.mcp_config {
        McpConfig::None => {}
        McpConfig::Add(config) => {
            args.push("--mcp-config".into());
            args.push(config.into());
        }
        McpConfig::Only(config) => {
            args.push("--mcp-config".into());
            args.push(config.into());
            args.push("--strict-mcp-config".into());
        }
    }
    args
}

pub(crate) fn spawn(launch: &Launch) -> Result<OwnedChild, ConnectError> {
    let mut command = Command::new(&launch.program);
    command
        .args(command_args(launch))
        .current_dir(&launch.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command.env("DISABLE_AUTOUPDATER", "1");
    set_environment(&mut command, &launch.env_set);
    OwnedChild::spawn(command).map_err(|source| ConnectError::Spawn {
        program: launch.program.clone(),
        source,
    })
}

pub(crate) fn set_environment(command: &mut Command, env_set: &[(OsString, OsString)]) {
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        if upper.starts_with("CLAUDE")
            || upper.starts_with("ANTHROPIC")
            || upper.starts_with("KRATOS")
        {
            command.env_remove(name);
        }
    }
    for (name, value) in env_set {
        command.env(name, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SessionId;

    fn new_launch() -> Launch {
        let id: SessionId = "00000000-0000-4000-8000-000000000001".parse().unwrap();
        Launch::new(
            PathBuf::from("claude"),
            PathBuf::from("."),
            SessionStart::New(id),
        )
    }

    fn args_for(mcp_config: McpConfig) -> Vec<String> {
        let mut launch = new_launch();
        launch.mcp_config = mcp_config;
        text_args(&launch)
    }

    fn text_args(launch: &Launch) -> Vec<String> {
        command_args(launch)
            .into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    fn flag_arg<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| pair[1].as_str())
    }

    #[test]
    fn a_fork_resumes_its_source_under_a_new_session_id() {
        let from: SessionId = "00000000-0000-4000-8000-000000000001".parse().unwrap();
        let new_id: SessionId = "00000000-0000-4000-8000-000000000002".parse().unwrap();
        let mut launch = new_launch();
        launch.session = SessionStart::Fork { from, new_id };
        let args = text_args(&launch);
        let session: Vec<&str> = args
            .iter()
            .map(String::as_str)
            .filter(|arg| arg.contains("session") || arg.starts_with("--resume"))
            .collect();
        assert_eq!(
            session,
            [
                "--resume=00000000-0000-4000-8000-000000000001",
                "--fork-session",
                "--session-id=00000000-0000-4000-8000-000000000002",
            ]
        );
    }

    #[test]
    fn added_instructions_come_after_claudes_own() {
        let mut launch = new_launch();
        let added = |launch: &Launch| {
            let args = text_args(launch);
            args.into_iter()
                .find(|arg| arg.starts_with("--append-system-prompt"))
        };
        assert_eq!(added(&launch), None);
        launch.added_instructions = Some("Say hello.".to_owned());
        assert_eq!(
            added(&launch).as_deref(),
            Some("--append-system-prompt=Say hello.")
        );
    }

    #[test]
    fn built_in_tools_are_listed_only_when_limited() {
        let mut launch = new_launch();
        assert_eq!(flag_arg(&text_args(&launch), "--tools"), None);

        launch.built_in_tools = BuiltInTools::Only(vec!["Bash".to_owned(), "Read".to_owned()]);
        assert_eq!(flag_arg(&text_args(&launch), "--tools"), Some("Bash,Read"));
    }

    #[test]
    fn mcp_config_none_add_and_only_emit_exact_claude_cli_flags() {
        let config = r#"{"mcpServers":{"kratos":{"command":"kratos-engine"}}}"#;

        let none = args_for(McpConfig::None);
        assert_eq!(flag_arg(&none, "--mcp-config"), None);
        assert!(!none.iter().any(|arg| arg == "--strict-mcp-config"));

        let added = args_for(McpConfig::Add(config.to_owned()));
        assert_eq!(flag_arg(&added, "--mcp-config"), Some(config));
        assert!(!added.iter().any(|arg| arg == "--strict-mcp-config"));

        let only = args_for(McpConfig::Only(config.to_owned()));
        assert_eq!(flag_arg(&only, "--mcp-config"), Some(config));
        assert!(only.iter().any(|arg| arg == "--strict-mcp-config"));
    }
}
