use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use kratos_protocol::{
    AccessLimit, ApprovalDecision, ApprovalId, ApprovalOutcome, ContextReport, ContinuationId,
    HelperEnd, Message, MessageId, MessageInput, MessageOrigin, OfferedModel, Provider, QuestionId,
    QuestionOutcome, ThreadId, ThreadSettings, ThreadSkills,
};
use kratos_store::{EndHelperThread, Enqueued, ProviderThread, StoreError};
use tokio::sync::{Mutex, mpsc};

use super::antigravity::{self, AntigravityProvider, AntigravitySettings};
use super::claude::{self, ClaudeProvider, ClaudeSettings};
use super::codex::{self, CodexProvider, CodexSettings};
use super::{Continued, ProviderError};
use crate::hub::Hub;
use crate::store_thread::StoreThread;
use crate::usage::{LimitStop, UsageTracker};

const NO_CODEX_SLASH_COMMANDS: &str =
    "Codex's app-server protocol does not list its slash commands, so Kratos cannot offer them";

const CLAUDE_COMMANDS_FROM_USER_SETTINGS: &str = "Kratos loads only your Claude settings, so a project's own slash commands and skills are not listed";

const ANTIGRAVITY_COMMANDS_AFTER_FIRST_MESSAGE: &str =
    "Antigravity lists its slash commands once the chat's first message has started it";

#[derive(Clone)]
pub struct Slot<P> {
    started: Arc<OnceLock<P>>,
    missing: String,
}

impl<P> Slot<P> {
    pub fn as_ref(&self) -> Result<&P, &String> {
        self.started.get().ok_or(&self.missing)
    }

    fn fill(&self, provider: P) {
        let _ = self.started.set(provider);
    }
}

impl<P> From<Result<P, String>> for Slot<P> {
    fn from(start: Result<P, String>) -> Self {
        let started = OnceLock::new();
        let missing = match start {
            Ok(provider) => {
                let _ = started.set(provider);
                String::new()
            }
            Err(missing) => missing,
        };
        Self {
            started: Arc::new(started),
            missing,
        }
    }
}

pub type FindSettings<S> = Box<dyn Fn() -> Result<S, String> + Send + Sync>;

pub struct AgentSearch {
    pub codex: FindSettings<CodexSettings>,
    pub claude: FindSettings<ClaudeSettings>,
    pub antigravity: FindSettings<AntigravitySettings>,
    pub hub: Hub,
    pub store: StoreThread,
    pub usage: UsageTracker,
    pub limit_stops: mpsc::UnboundedSender<LimitStop>,
}

#[derive(Clone)]
pub struct Providers {
    pub codex: Slot<CodexProvider>,
    pub claude: Slot<ClaudeProvider>,
    pub antigravity: Slot<AntigravityProvider>,
    search: Arc<Mutex<Option<AgentSearch>>>,
}

impl Providers {
    pub fn new(
        codex: Result<CodexProvider, String>,
        claude: Result<ClaudeProvider, String>,
        antigravity: Result<AntigravityProvider, String>,
    ) -> Self {
        Self {
            codex: codex.into(),
            claude: claude.into(),
            antigravity: antigravity.into(),
            search: Arc::default(),
        }
    }

    pub async fn search_later_with(&self, search: AgentSearch) {
        *self.search.lock().await = Some(search);
    }

    pub(crate) async fn start_if_installed_since(
        &self,
        provider: Provider,
    ) -> Result<(), StoreError> {
        let search = self.search.lock().await;
        let Some(search) = search.as_ref().filter(|_| self.agent(provider).is_err()) else {
            return Ok(());
        };
        let (hub, store) = (search.hub.clone(), search.store.clone());
        let (usage, stops) = (search.usage.clone(), search.limit_stops.clone());
        match provider {
            Provider::Codex => {
                if let Ok(settings) = (search.codex)() {
                    self.codex
                        .fill(codex::start(settings, hub, store, usage, stops).await?);
                }
            }
            Provider::Claude => {
                if let Ok(settings) = (search.claude)() {
                    self.claude
                        .fill(claude::start(settings, hub, store, usage, stops).await?);
                }
            }
            Provider::Antigravity => {
                if let Ok(settings) = (search.antigravity)() {
                    self.antigravity
                        .fill(antigravity::start(settings, hub, store, usage, stops).await?);
                }
            }
        }
        Ok(())
    }

    pub async fn start_all(
        codex_settings: Result<CodexSettings, String>,
        claude_settings: Result<ClaudeSettings, String>,
        antigravity_settings: Result<AntigravitySettings, String>,
        hub: &Hub,
        store: &StoreThread,
        usage: &UsageTracker,
        limit_stops: mpsc::UnboundedSender<LimitStop>,
    ) -> Result<Providers, StoreError> {
        stop_helpers_left_working(hub, store).await?;
        let codex = match codex_settings {
            Ok(settings) => Ok(codex::start(
                settings,
                hub.clone(),
                store.clone(),
                usage.clone(),
                limit_stops.clone(),
            )
            .await?),
            Err(missing) => {
                eprintln!("Codex threads are unavailable: {missing}");
                Err(missing)
            }
        };
        let claude = match claude_settings {
            Ok(settings) => Ok(claude::start(
                settings,
                hub.clone(),
                store.clone(),
                usage.clone(),
                limit_stops.clone(),
            )
            .await?),
            Err(missing) => {
                eprintln!("Claude threads are unavailable: {missing}");
                Err(missing)
            }
        };
        let antigravity = match antigravity_settings {
            Ok(settings) => Ok(antigravity::start(
                settings,
                hub.clone(),
                store.clone(),
                usage.clone(),
                limit_stops,
            )
            .await?),
            Err(missing) => {
                eprintln!("Antigravity threads are unavailable: {missing}");
                Err(missing)
            }
        };
        Ok(Providers::new(codex, claude, antigravity))
    }

    pub async fn shutdown(&self) {
        if let Ok(antigravity) = self.antigravity.as_ref() {
            antigravity.shutdown().await;
        }
        if let Ok(claude) = self.claude.as_ref() {
            claude.shutdown().await;
        }
        if let Ok(codex) = self.codex.as_ref() {
            codex.shutdown().await;
        }
    }

    pub(crate) fn agent(&self, provider: Provider) -> Result<Agent<'_>, String> {
        match provider {
            Provider::Codex => self.codex.as_ref().map(Agent::Codex),
            Provider::Claude => self.claude.as_ref().map(Agent::Claude),
            Provider::Antigravity => self.antigravity.as_ref().map(Agent::Antigravity),
        }
        .map_err(Clone::clone)
    }
}

pub(crate) enum Agent<'a> {
    Codex(&'a CodexProvider),
    Claude(&'a ClaudeProvider),
    Antigravity(&'a AntigravityProvider),
}

macro_rules! delegate_methods {
    ($($vis:vis async fn $method:ident($($arg:ident : $ty:ty),* $(,)?) -> Result<$ret:ty, ProviderError>;)*) => {
        $(
            $vis async fn $method(&self, $($arg: $ty),*) -> Result<$ret, ProviderError> {
                match self {
                    Agent::Codex(provider) => provider.$method($($arg),*).await,
                    Agent::Claude(provider) => provider.$method($($arg),*).await,
                    Agent::Antigravity(provider) => provider.$method($($arg),*).await,
                }
            }
        )*
    };
}

impl Agent<'_> {
    pub(crate) async fn models(&self) -> Result<Vec<OfferedModel>, ProviderError> {
        match self {
            Agent::Codex(codex) => codex.models().await,
            Agent::Claude(claude) => claude.models().await,
            Agent::Antigravity(antigravity) => antigravity.models().await,
        }
    }

    pub(crate) async fn refresh_usage(&self, thread_id: &ThreadId) -> Result<(), ProviderError> {
        match self {
            Agent::Codex(codex) => codex.refresh_usage().await,
            Agent::Claude(claude) => claude.refresh_usage(thread_id.clone()).await,
            Agent::Antigravity(antigravity) => antigravity.refresh_usage().await,
        }
    }

    pub(crate) async fn skills(&self, thread_id: ThreadId) -> Result<ThreadSkills, ProviderError> {
        Ok(match self {
            Agent::Codex(codex) => ThreadSkills {
                skills: codex.skills(thread_id).await?,
                slash_commands: Vec::new(),
                slash_commands_gap: Some(NO_CODEX_SLASH_COMMANDS.to_owned()),
            },
            Agent::Claude(claude) => ThreadSkills {
                skills: Vec::new(),
                slash_commands: claude.slash_commands(thread_id).await?,
                slash_commands_gap: Some(CLAUDE_COMMANDS_FROM_USER_SETTINGS.to_owned()),
            },
            Agent::Antigravity(antigravity) => ThreadSkills {
                skills: Vec::new(),
                slash_commands: antigravity.slash_commands(thread_id).await?,
                slash_commands_gap: Some(ANTIGRAVITY_COMMANDS_AFTER_FIRST_MESSAGE.to_owned()),
            },
        })
    }

    pub(crate) async fn context(
        &self,
        thread_id: ThreadId,
    ) -> Result<ContextReport, ProviderError> {
        match self {
            Agent::Codex(_) | Agent::Antigravity(_) => Ok(ContextReport::NotReported),
            Agent::Claude(claude) => claude.context(thread_id).await,
        }
    }

    pub(crate) async fn refuse_while_running(
        &self,
        thread_id: ThreadId,
    ) -> Result<(), ProviderError> {
        let running = match self {
            Agent::Codex(provider) => provider.runs_background_work(thread_id.clone()).await?,
            Agent::Claude(provider) => provider.runs_background_work(thread_id.clone()).await?,
            Agent::Antigravity(provider) => {
                provider.runs_background_work(thread_id.clone()).await?
            }
        };
        if running {
            return Err(ProviderError::Conflict(format!(
                "Thread {thread_id} cannot be archived while it runs a background command, such \
                 as a dev server. Ask its agent to stop the command, then archive the thread"
            )));
        }
        Ok(())
    }

    pub(crate) async fn get_ready(&self, chat: Option<ThreadId>) -> Result<(), ProviderError> {
        match (self, chat) {
            (Agent::Codex(codex), chat) => codex.get_ready(chat).await,
            (Agent::Claude(claude), Some(thread_id)) => {
                claude.slash_commands(thread_id).await.map(drop)
            }
            (Agent::Antigravity(agent), Some(thread_id)) => agent.get_ready(thread_id).await,
            (Agent::Claude(_) | Agent::Antigravity(_), None) => Ok(()),
        }
    }

    pub(crate) async fn fork_for_side_chat(
        &self,
        parent: &ProviderThread,
        side_chat: &ThreadId,
    ) -> bool {
        match self {
            Agent::Codex(codex) => codex.fork_for_side_chat(parent, side_chat).await,
            Agent::Claude(claude) => claude.can_fork(parent),
            Agent::Antigravity(_) => false,
        }
    }

    delegate_methods! {
        pub(crate) async fn close_thread(thread_id: ThreadId) -> Result<(), ProviderError>;
        pub(crate) async fn continue_thread(thread_id: ThreadId, continuation_id: ContinuationId) -> Result<Continued, ProviderError>;
        pub(crate) async fn decide(id: ApprovalId, decision: ApprovalDecision) -> Result<ApprovalOutcome, ProviderError>;
        pub(crate) async fn answer(id: QuestionId, answers: BTreeMap<String, Vec<String>>, limit: Option<AccessLimit>) -> Result<QuestionOutcome, ProviderError>;
        pub(crate) async fn send(thread_id: ThreadId, message_id: MessageId, input: Vec<MessageInput>, origin: MessageOrigin) -> Result<Enqueued, ProviderError>;
        pub(crate) async fn steer(thread_id: ThreadId, message_id: MessageId) -> Result<Message, ProviderError>;
        pub(crate) async fn remove(thread_id: ThreadId, message_id: MessageId) -> Result<Message, ProviderError>;
        pub(crate) async fn retry(thread_id: ThreadId, message_id: MessageId) -> Result<Message, ProviderError>;
        pub(crate) async fn discard(thread_id: ThreadId, message_id: MessageId) -> Result<Message, ProviderError>;
        pub(crate) async fn check_settings(settings: ThreadSettings) -> Result<(), ProviderError>;
        pub(crate) async fn stop(thread_id: ThreadId) -> Result<(), ProviderError>;
        pub(crate) async fn compact(thread_id: ThreadId) -> Result<(), ProviderError>;
        pub(crate) async fn resume(thread_id: ThreadId) -> Result<(), ProviderError>;
        pub(crate) async fn set_settings(thread_id: ThreadId, settings: ThreadSettings) -> Result<(), ProviderError>;
        pub(crate) async fn access(thread_id: ThreadId) -> Result<AccessLimit, ProviderError>;
    }
}

async fn stop_helpers_left_working(hub: &Hub, store: &StoreThread) -> Result<(), StoreError> {
    let left_working = store
        .call(|store| store.threads_with_working_helpers())
        .await?;
    for thread_id in left_working {
        hub.write(thread_id, |write| write.stop_working_helpers())
            .await?;
    }
    let helper_threads = store
        .call(|store| store.every_working_helper_thread())
        .await?;
    for (parent, helper) in helper_threads {
        hub.write(parent, move |write| {
            let when = EndHelperThread::RightAway;
            write.end_helper_thread(&helper, when, HelperEnd::Stopped, None)?;
            write.stop_review_by(&helper)
        })
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use kratos_protocol::{
        CreateThread, CreateWorkspace, Helper, HelperEnd, HelperId, RequiredText, Seq,
        ThreadEventBody,
    };
    use kratos_store::{NewPlace, Store};
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn helpers_left_working_when_kratos_stopped_are_stopped_at_the_next_start() {
        let home = tempfile::tempdir().unwrap();
        let mut store = Store::open(home.path()).unwrap();
        let workspace: CreateWorkspace =
            serde_json::from_value(json!({ "name": "repo", "path": home.path() })).unwrap();
        let folder = store.create_workspace(&workspace).unwrap();
        let request: CreateThread = serde_json::from_value(
            json!({ "workspaceId": folder.id, "title": "chat", "provider": "claude" }),
        )
        .unwrap();
        let place = NewPlace::ProjectFolder {
            folder: folder.path,
        };
        let thread_id = store.create_thread(&request, &place).unwrap().id;
        let helper_id = HelperId::new("helper-1".to_owned());
        let (store_thread, jobs) = crate::store_thread::channel();
        std::thread::spawn(move || jobs.run(store));
        let hub = Hub::new(store_thread.clone());
        let helper = Helper {
            id: helper_id.clone(),
            name: RequiredText::new("Find the width").unwrap(),
            launched_by: None,
        };
        hub.write(thread_id.clone(), |write| write.start_helper(helper))
            .await
            .unwrap();

        stop_helpers_left_working(&hub, &store_thread)
            .await
            .unwrap();
        stop_helpers_left_working(&hub, &store_thread)
            .await
            .unwrap();

        let events = store_thread
            .call(move |store| store.events_after(&thread_id, Seq::BEFORE_FIRST, usize::MAX))
            .await
            .unwrap();
        let ends: Vec<_> = events
            .into_iter()
            .map(|event| event.event)
            .filter(|event| matches!(event, ThreadEventBody::HelperEnded { .. }))
            .collect();
        let stopped = ThreadEventBody::HelperEnded {
            helper_id,
            end: HelperEnd::Stopped,
        };
        assert_eq!(ends, [stopped]);
    }
}
