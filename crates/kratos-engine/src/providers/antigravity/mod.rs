mod actor;
mod asks;
mod commands;
mod models;
mod quiet;
mod session;
mod steps;
mod threads;
mod turns;
mod usage;

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use kratos_protocol::{
    Message, MessageId, OfferedModel, Provider, SlashCommand, ThreadId, Timestamp,
};
use kratos_store::StoreError;
use tokio::sync::mpsc;

use crate::hub::Hub;
use crate::mcp::McpServer;
use crate::providers::ProviderError;
use crate::providers::commands::{CommandClient, forward_common_methods};
use crate::providers::runaway::RunawayTracker;
use crate::store_thread::StoreThread;
use crate::usage::{LimitStop, UsageTracker};

const NAME: &str = "Antigravity";
const PROVIDER: Provider = Provider::Antigravity;
const QUEUED_COMMANDS: usize = 64;

#[derive(Clone, Debug)]
pub struct AntigravitySettings {
    pub runaway: RunawayTracker,
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub usage_args: Vec<OsString>,
    pub models_args: Vec<OsString>,
    pub env_set: Vec<(OsString, OsString)>,
    pub request_timeout: Duration,
    pub stop_timeout: Duration,
    pub idle_close: Duration,
    pub mcp: Option<McpServer>,
}

#[derive(Clone)]
pub struct AntigravityProvider {
    commands: CommandClient<actor::Command>,
    settings: AntigravitySettings,
    usage: UsageTracker,
}

pub async fn start(
    settings: AntigravitySettings,
    hub: Hub,
    store: StoreThread,
    usage: UsageTracker,
    limit_stops: mpsc::UnboundedSender<LimitStop>,
) -> Result<AntigravityProvider, StoreError> {
    let (commands, inbox) = mpsc::channel(QUEUED_COMMANDS);
    let actor = actor::Actor::recover(settings.clone(), hub, store, limit_stops).await?;
    tokio::spawn(actor.run(inbox));
    Ok(AntigravityProvider {
        commands: CommandClient::new(commands),
        settings,
        usage,
    })
}

impl AntigravityProvider {
    forward_common_methods!();

    pub(crate) async fn get_ready(&self, thread_id: ThreadId) -> Result<(), ProviderError> {
        self.commands
            .ask(|reply| actor::Command::GetReady { thread_id, reply })
            .await
    }

    pub async fn discard(
        &self,
        thread_id: ThreadId,
        message_id: MessageId,
    ) -> Result<Message, ProviderError> {
        self.commands
            .ask(|reply| actor::Command::Discard {
                thread_id,
                message_id,
                reply,
            })
            .await
    }

    pub(crate) async fn slash_commands(
        &self,
        thread_id: ThreadId,
    ) -> Result<Vec<SlashCommand>, ProviderError> {
        self.commands
            .ask(|reply| actor::Command::SlashCommands { thread_id, reply })
            .await
    }

    pub async fn models(&self) -> Result<Vec<OfferedModel>, ProviderError> {
        usage::read_models(&self.settings)
            .await
            .map_err(ProviderError::Unavailable)
    }

    pub async fn refresh_usage(&self) -> Result<(), ProviderError> {
        let generation = self.usage.generation(PROVIDER);
        let read = match Timestamp::at(self.usage.now()) {
            Ok(now) => usage::read_usage(&self.settings, now).await,
            Err(error) => Err(error.to_string()),
        };
        match read {
            Ok(account) => {
                self.usage.record_read(generation, account);
                Ok(())
            }
            Err(reason) => {
                self.usage.record_unavailable(PROVIDER, reason.clone());
                Err(ProviderError::Unavailable(reason))
            }
        }
    }

    pub async fn shutdown(&self) {
        self.commands
            .shutdown(|reply| actor::Command::Shutdown { reply })
            .await;
    }
}
