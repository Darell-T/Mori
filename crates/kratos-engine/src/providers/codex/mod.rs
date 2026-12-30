mod account;
mod actor;
mod approvals;
mod commands;
mod compact;
mod connection;
mod helpers;
mod hooks;
mod incoming;
mod instructions;
pub mod policy;
mod profiles;
mod queue;
mod recovery;
mod room;
#[cfg(windows)]
mod sandbox;
mod servers;
mod settings;
mod spare;
mod started_commands;
mod threads;
mod turns;
mod wire;

use std::path::PathBuf;
use std::time::Duration;

use kratos_command_safety::DangerousCommandPlatform;
use kratos_protocol::{CommandResult, Message, MessageId, OfferedModel, Skill, ThreadId};
use kratos_store::{ProviderThread, StoreError};
use tokio::sync::mpsc;

use crate::hub::Hub;
use crate::mcp::McpServer;
use crate::providers::ProviderError;
use crate::providers::commands::{CommandClient, forward_common_methods};
use crate::providers::runaway::RunawayTracker;
use crate::store_thread::StoreThread;
use crate::usage::{LimitStop, UsageTracker};

pub use crate::providers::ProtectedFolders;

#[derive(Clone, Debug)]
pub struct CodexSettings {
    pub runaway: RunawayTracker,
    pub program: PathBuf,
    pub extra_args: Vec<std::ffi::OsString>,
    pub env_set: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    pub codex_home: PathBuf,
    pub server_folder: PathBuf,
    pub protected: ProtectedFolders,
    pub stop_timeout: Duration,
    pub request_timeout: Duration,
    pub platform: DangerousCommandPlatform,
    pub mcp: Option<McpServer>,
}

impl CodexSettings {
    pub(crate) fn codex_home_dir(&self) -> Option<PathBuf> {
        if let Some((_, value)) = self
            .env_set
            .iter()
            .rev()
            .find(|(key, _)| key.eq_ignore_ascii_case("CODEX_HOME"))
            && !value.is_empty()
        {
            return Some(PathBuf::from(value));
        }
        (!self.codex_home.as_os_str().is_empty()).then(|| self.codex_home.clone())
    }
}

#[derive(Clone)]
pub struct CodexProvider {
    commands: CommandClient<actor::Command>,
}

const QUEUED_COMMANDS: usize = 64;
const LONGEST_FORK: Duration = Duration::from_secs(10);

pub async fn start(
    settings: CodexSettings,
    hub: Hub,
    store: StoreThread,
    usage: UsageTracker,
    limit_stops: mpsc::UnboundedSender<LimitStop>,
) -> Result<CodexProvider, StoreError> {
    let (commands, inbox) = mpsc::channel(QUEUED_COMMANDS);
    let (actor, uncertain) =
        actor::Actor::recover(settings, hub, store, usage, limit_stops).await?;
    tokio::spawn(actor.run(inbox, uncertain));
    Ok(CodexProvider {
        commands: CommandClient::new(commands),
    })
}

impl CodexProvider {
    forward_common_methods!();

    pub async fn discard(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.commands
            .ask(|reply| {
                actor::Command::Deferrable(actor::DeferrableCommand::Discard {
                    thread_id,
                    message_id,
                    reply,
                })
            })
            .await
    }

    pub async fn skills(&self, thread_id: ThreadId) -> Result<Vec<Skill>, ProviderError> {
        self.commands
            .ask(|reply| {
                actor::Command::Deferrable(actor::DeferrableCommand::Skills { thread_id, reply })
            })
            .await
    }

    pub(crate) async fn fork_for_side_chat(
        &self,
        parent: &ProviderThread,
        side_chat: &ThreadId,
    ) -> bool {
        let Some(source) = parent.native_id.clone() else {
            return false;
        };
        let forking = self.commands.ask(|reply| {
            actor::Command::Deferrable(actor::DeferrableCommand::ForkForSideChat {
                side_chat: side_chat.clone(),
                source,
                reply,
            })
        });
        let problem = match tokio::time::timeout(LONGEST_FORK, forking).await {
            Ok(Ok(())) => return true,
            Ok(Err(error)) => error.to_string(),
            Err(_) => format!("Codex took longer than {LONGEST_FORK:?}"),
        };
        eprintln!("the side chat {side_chat} starts from a summary instead of a fork: {problem}");
        false
    }

    pub async fn run_command(
        &self,
        thread_id: ThreadId,
        command: Vec<String>,
        timeout: Duration,
    ) -> Result<CommandResult, ProviderError> {
        self.commands
            .ask(|reply| {
                actor::Command::Deferrable(actor::DeferrableCommand::Run {
                    thread_id,
                    command,
                    timeout,
                    reply,
                })
            })
            .await
    }

    pub async fn get_ready(&self, chat: Option<ThreadId>) -> Result<(), ProviderError> {
        self.commands
            .ask(|reply| actor::Command::GetReady { chat, reply })
            .await
    }

    pub async fn models(&self) -> Result<Vec<OfferedModel>, ProviderError> {
        self.commands
            .ask(|reply| actor::Command::Deferrable(actor::DeferrableCommand::Models { reply }))
            .await
    }

    pub async fn refresh_usage(&self) -> Result<(), ProviderError> {
        self.commands
            .ask(|reply| {
                actor::Command::Deferrable(actor::DeferrableCommand::RefreshUsage { reply })
            })
            .await
    }

    pub async fn shutdown(&self) {
        self.commands
            .shutdown(|reply| actor::Command::Shutdown { reply })
            .await;
    }
}
