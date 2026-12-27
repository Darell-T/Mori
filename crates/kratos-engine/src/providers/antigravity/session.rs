use std::path::PathBuf;

use kratos_acp_client::{
    Agent, Incoming, Launch, McpServer as AcpMcpServer, RequestError, SessionId, SessionSettings,
    SessionUpdate, connect,
};
use kratos_protocol::{CompactedSize, SlashCommand, ThreadId};
use tokio::sync::{mpsc, oneshot};

use super::actor::{Actor, AgentEvent, Connected, Done};
use super::threads::{OpenSession, Session, SessionConfig, ThreadState, Work};
use super::turns::TurnEnd;
use super::{AntigravitySettings, NAME, PROVIDER};
use crate::crews::{ThreadKind, thread_kind};
use crate::providers::commands::{Reply, forward_frames};
use crate::providers::{ProviderError, load_stored_thread};

struct Opening {
    settings: AntigravitySettings,
    thread_id: ThreadId,
    epoch: u64,
    folder: PathBuf,
    recorded: Option<SessionId>,
    config: SessionConfig,
    events: mpsc::Sender<AgentEvent>,
}

impl Actor {
    pub(super) async fn load(&mut self, thread_id: &ThreadId) -> Result<(), ProviderError> {
        if self.threads.contains_key(thread_id) {
            return Ok(());
        }
        let stored = load_stored_thread(&self.store, thread_id, PROVIDER, NAME).await?;
        if matches!(
            thread_kind(&self.store, thread_id).await?,
            ThreadKind::Crew(_)
        ) {
            return Err(ProviderError::Unsupported(
                "Antigravity cannot take a role in a crew yet".into(),
            ));
        }
        let lookup = thread_id.clone();
        let context_tokens = self
            .store
            .call(move |store| store.last_context_tokens(&lookup))
            .await?;
        self.threads.insert(
            thread_id.clone(),
            ThreadState::new(
                stored.folder,
                stored.settings,
                stored.native_id.map(SessionId),
                CompactedSize::of(context_tokens, None),
            ),
        );
        Ok(())
    }

    pub(super) fn open_session(&mut self, thread_id: &ThreadId, config: SessionConfig) {
        let epoch = self.next_epoch();
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        let (finish, finished) = oneshot::channel();
        let opening_session = Session::Opening { epoch, finished };
        let replaced = match std::mem::replace(&mut thread.session, opening_session) {
            Session::Open(open) => Some(open.agent),
            Session::Opening { .. } | Session::Closed => None,
        };
        let opening = Opening {
            settings: self.settings.clone(),
            thread_id: thread_id.clone(),
            epoch,
            folder: PathBuf::from(&thread.folder),
            recorded: thread.recorded_session.clone(),
            config,
            events: self.events.clone(),
        };
        let thread_id = thread_id.clone();
        self.spawn(async move {
            Done::Opened {
                thread_id,
                epoch,
                result: opening.connect(replaced).await,
                finished: finish,
            }
        });
    }

    pub(super) fn change_config(&mut self, thread_id: &ThreadId, config: SessionConfig) {
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return;
        };
        let (finish, finished) = oneshot::channel();
        let Session::Open(open) = std::mem::replace(&mut thread.session, Session::Closed) else {
            return;
        };
        let epoch = open.epoch;
        thread.session = Session::Opening { epoch, finished };
        let thread_id = thread_id.clone();
        self.spawn(async move {
            let result = configure(&open.agent, &open.session_id, &config).await;
            let result = match result {
                Ok(()) => Ok(Connected {
                    agent: open.agent,
                    session_id: open.session_id,
                    config,
                }),
                Err(error) => {
                    open.agent.close().await;
                    Err(error)
                }
            };
            Done::Opened {
                thread_id,
                epoch,
                result,
                finished: finish,
            }
        });
    }

    pub(super) async fn on_opened(
        &mut self,
        thread_id: ThreadId,
        epoch: u64,
        result: Result<Connected, String>,
        finished: oneshot::Sender<()>,
    ) {
        let current = self
            .threads
            .get_mut(&thread_id)
            .filter(|thread| thread.session.epoch() == Some(epoch));
        let Some(thread) = current else {
            self.closing.spawn(async move {
                if let Ok(connected) = result {
                    connected.agent.close().await;
                }
                drop(finished);
            });
            return;
        };
        match result {
            Ok(connected) => {
                thread.session = Session::Open(OpenSession {
                    epoch,
                    agent: connected.agent,
                    session_id: connected.session_id,
                    config: connected.config,
                    work: Work::idle(),
                });
                self.dispatch(&thread_id).await;
            }
            Err(error) => {
                thread.session = Session::Closed;
                self.pause_waiting_messages(&thread_id, error).await;
            }
        }
    }

    pub(super) async fn pause_waiting_messages(&mut self, thread_id: &ThreadId, error: String) {
        crate::providers::queue::pause_unavailable_if_waiting(self, thread_id, error).await;
    }

    pub(super) async fn on_event(&mut self, event: AgentEvent) {
        let current = self
            .threads
            .get_mut(&event.thread_id)
            .filter(|thread| thread.session.epoch() == Some(event.epoch));
        let Some(thread) = current else {
            return;
        };
        let incoming = match remember_commands(thread, event.incoming) {
            Some(incoming) if matches!(thread.session, Session::Open(_)) => incoming,
            _ => return,
        };
        let thread_id = event.thread_id;
        match incoming {
            Incoming::Update { update, .. } => self.on_update(&thread_id, update).await,
            Incoming::Permission(ask) => self.on_permission(&thread_id, ask).await,
            Incoming::PromptEnded {
                prompt_id, outcome, ..
            } => {
                self.on_prompt_ended(&thread_id, prompt_id, outcome).await;
            }
            Incoming::Unreadable { method, error } => {
                eprintln!("antigravity: cannot read {method}: {error}");
            }
            Incoming::Exited(exit) => self.on_exit(&thread_id, exit.to_string()).await,
        }
    }

    async fn on_exit(&mut self, thread_id: &ThreadId, reason: String) {
        self.end_turn(thread_id, TurnEnd::Failed(reason)).await;
        if let Some(thread) = self.threads.get_mut(thread_id) {
            thread.session = Session::Closed;
        }
        self.dispatch(thread_id).await;
    }

    pub(super) fn close_thread(&mut self, thread_id: &ThreadId, reply: Reply<()>) {
        let session = self
            .threads
            .remove(thread_id)
            .map_or(Session::Closed, |thread| thread.session);
        self.closing.spawn(async move {
            match session {
                Session::Open(open) => open.agent.close().await,
                Session::Opening { finished, .. } => {
                    let _ = finished.await;
                }
                Session::Closed => {}
            }
            let _ = reply.send(Ok(()));
        });
    }
}

fn remember_commands(thread: &mut ThreadState, incoming: Incoming) -> Option<Incoming> {
    match incoming {
        Incoming::Update {
            update: SessionUpdate::AvailableCommandsUpdate { available_commands },
            ..
        } => {
            thread.slash_commands = available_commands
                .into_iter()
                .map(|command| SlashCommand {
                    name: command.name,
                    description: command.description,
                    argument_hint: String::new(),
                    aliases: Vec::new(),
                    builtin: true,
                })
                .collect();
            None
        }
        other => Some(other),
    }
}

impl Opening {
    async fn connect(self, replaced: Option<Agent>) -> Result<Connected, String> {
        if let Some(replaced) = replaced {
            replaced.close().await;
        }
        let launch = Launch {
            args: self.settings.args.clone(),
            env_set: self.settings.env_set.clone(),
            request_timeout: self.settings.request_timeout,
            ..Launch::new(NAME, self.settings.program.clone(), self.folder.clone())
        };
        let (agent, incoming, _) = connect(launch).await.map_err(|error| error.to_string())?;
        let (thread_id, epoch) = (self.thread_id.clone(), self.epoch);
        tokio::spawn(forward_frames(
            incoming,
            self.events.clone(),
            move |incoming| AgentEvent {
                thread_id: thread_id.clone(),
                epoch,
                incoming,
            },
        ));
        match self.start_session(&agent).await {
            Ok(session_id) => Ok(Connected {
                agent,
                session_id,
                config: self.config,
            }),
            Err(error) => {
                agent.close().await;
                Err(error)
            }
        }
    }

    async fn start_session(&self, agent: &Agent) -> Result<SessionId, String> {
        let settings = SessionSettings {
            cwd: self.folder.clone(),
            mcp_servers: self.mcp_servers(),
        };
        let session_id = match &self.recorded {
            Some(recorded) => {
                agent
                    .resume_session(recorded, &settings)
                    .await
                    .map_err(|error| could_not("reopen its saved conversation", &error))?;
                recorded.clone()
            }
            None => {
                agent
                    .new_session(&settings)
                    .await
                    .map_err(|error| could_not("start a conversation", &error))?
                    .session_id
            }
        };
        configure(agent, &session_id, &self.config).await?;
        Ok(session_id)
    }

    fn mcp_servers(&self) -> Vec<AcpMcpServer> {
        self.settings
            .mcp
            .iter()
            .map(|mcp| mcp.acp_server(&self.thread_id))
            .collect()
    }
}

async fn configure(
    agent: &Agent,
    session_id: &SessionId,
    config: &SessionConfig,
) -> Result<(), String> {
    let options = [
        ("model", config.model.as_deref()),
        ("thought_level", config.effort),
        ("mode", Some(config.mode.as_str())),
    ];
    for (option, value) in options {
        let Some(value) = value else { continue };
        agent
            .set_config_option(session_id, option, value)
            .await
            .map_err(|error| could_not(&format!("use {value} as its {option}"), &error))?;
    }
    Ok(())
}

fn could_not(what: &str, error: &RequestError) -> String {
    format!("{NAME} could not {what}: {error}")
}
