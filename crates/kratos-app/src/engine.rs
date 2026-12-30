use std::{
    cmp::Reverse,
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use async_channel::Sender;
use gpui::SharedString;
use kratos_api_client::{Client, ClientError, EventSocket, Followed, Incoming};
use kratos_protocol::{
    AdvisorSettings, AnswerQuestion, ApprovalDecision, ApprovalId, ArchiveThread, ChatAdvisor,
    ChatReviewChoice, ChatReviews, ClientMessage, ContextLimit, ContextReport, ContinuationId,
    CreateThread, CreateWorkspace, DEFAULT_PORT, DecideApproval, Effort as EngineEffort, GetReady,
    HOME_VAR, HandOffThread, HelperModels, Message, MessageInput, Permission, Place, PlaceRequest,
    ProjectTests, Provider as EngineProvider, QuestionId, RequiredText, ReviewDecision, ReviewId,
    ReviewOverview, ReviewSettings, RunTests, RunningTests, SavedToolRule, SendMessage, Seq,
    ServerMessage, SetChatAdvisor, SetChatReviewChoice, SetCodeWriter, SetHelperModel,
    SetProjectReviewFile, SetProjectTests, SetToolRule, StartSideChat, ThreadChanges,
    ThreadDetails, ThreadEvent, ThreadId, ThreadRelation, ThreadSettings, ThreadSkills,
    ThreadStatus, ThreadSummary, Timestamp, UsageReport, Workspace, WorkspaceId, engine_home,
    routes,
};
use serde::{Serialize, de::DeserializeOwned};

use link::{Follow, Link};

use crate::{
    access::Access,
    antigravity_models,
    effort::Effort,
    projects::Project,
    provider::{Model, Provider},
    threads::{
        self, History, LastSent, OwnLimit, ProjectPlace, Thread, ThreadDefaults, ThreadKind,
        WorkspaceTarget,
    },
    ui,
};

#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
mod fake_socket;
mod link;
pub(crate) mod starting;

const QUIET: Duration = Duration::from_secs(1);
const TURN_END_WAIT: Duration = Duration::from_secs(10);
const TURN_END_POLL: Duration = Duration::from_millis(100);

pub(crate) enum UsageStep {
    Report(UsageReport),
    Quiet,
    Closed,
}

const NO_PROJECT_FOLDER: &str = "no-project";

#[derive(Clone)]
pub(crate) struct Engine {
    client: Client,
    home: PathBuf,
    link: Link,
}

#[derive(Clone)]
pub(crate) struct Saved {
    pub(crate) project: String,
    pub(crate) folder: String,
    pub(crate) details: ThreadDetails,
}

#[derive(Clone)]
pub(crate) struct Listed {
    pub(crate) project: String,
    pub(crate) folder: String,
    pub(crate) summary: ThreadSummary,
}

impl Listed {
    pub(crate) fn is_at_work(&self) -> bool {
        match self.summary.status {
            ThreadStatus::Running
            | ThreadStatus::AwaitingApproval
            | ThreadStatus::AwaitingAnswer
            | ThreadStatus::Paused => true,
            ThreadStatus::Idle | ThreadStatus::Archived => false,
        }
    }
}

impl From<Saved> for Listed {
    fn from(saved: Saved) -> Self {
        let details = saved.details;
        Self {
            project: saved.project,
            folder: saved.folder,
            summary: ThreadSummary {
                relation: relation_of(&details),
                model: details.settings.model,
                status: ThreadStatus::Idle,
                thread: details.thread,
            },
        }
    }
}

pub(crate) fn relation_of(details: &ThreadDetails) -> ThreadRelation {
    match (&details.side_chat_of, &details.helper_of) {
        (Some(parent), _) => ThreadRelation::SideChatOf(parent.clone()),
        (None, Some(role)) => ThreadRelation::HelperOf(role.parent.clone()),
        (None, None) => ThreadRelation::Standalone,
    }
}

pub(crate) struct Order {
    pub(crate) provider: EngineProvider,
    pub(crate) settings: ThreadSettings,
    pub(crate) place: PlaceRequest,
}

pub(crate) struct Started {
    pub(crate) title: String,
    pub(crate) thread: ThreadId,
    pub(crate) place: ProjectPlace,
}

impl Engine {
    fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        self.client.get(path)?.parse()
    }

    fn put_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T, ClientError> {
        self.client.put(path, body)?.parse()
    }

    fn post_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T, ClientError> {
        self.client.post(path, body)?.parse()
    }

    fn post_empty(&self, path: &str) -> Result<(), ClientError> {
        self.post_json::<serde_json::Value>(path, &serde_json::json!({}))
            .map(drop)
    }

    fn local() -> Option<Self> {
        let home = engine_home(env::var_os(HOME_VAR), env::home_dir().as_deref())?;
        let port = env::var("KRATOS_PORT")
            .ok()
            .and_then(|value| value.parse::<u16>().ok())
            .filter(|&port| port != 0)
            .unwrap_or(DEFAULT_PORT);
        let client = Client::new(&format!("http://127.0.0.1:{port}"))
            .ok()?
            .with_token_from(&home);
        let engine = Self {
            client,
            home,
            link: Link::default(),
        };
        engine.answers().then_some(engine)
    }

    pub(crate) fn answers(&self) -> bool {
        self.client
            .get(routes::HEALTH)
            .is_ok_and(|reply| reply.status == 200)
    }

    pub(crate) fn saved_threads(&self) -> Result<Vec<Listed>, ClientError> {
        let mut saved = self.every_thread()?;
        saved.retain(|listed| listed.summary.status != ThreadStatus::Archived);
        saved.sort_by_key(|listed| Reverse(listed.summary.thread.updated_at.instant()));
        Ok(saved)
    }

    pub(crate) fn deleted_threads(&self) -> Result<Vec<Saved>, ClientError> {
        let is_deleted_chat = |listed: &Listed| {
            listed.summary.status == ThreadStatus::Archived
                && listed.summary.relation == ThreadRelation::Standalone
        };
        let mut deleted = self
            .every_thread()?
            .into_iter()
            .filter(is_deleted_chat)
            .map(|listed| {
                Ok(Saved {
                    details: self.details(&listed.summary.thread.id)?,
                    project: listed.project,
                    folder: listed.folder,
                })
            })
            .collect::<Result<Vec<_>, ClientError>>()?;
        deleted.sort_by_key(|saved| {
            Reverse(saved.details.archived_at.as_ref().map(Timestamp::instant))
        });
        Ok(deleted)
    }

    fn every_thread(&self) -> Result<Vec<Listed>, ClientError> {
        let workspaces: Vec<Workspace> = self.get_json(routes::WORKSPACES)?;
        let mut threads = Vec::new();
        for workspace in workspaces {
            let project = self.project_name(&workspace);
            let summaries = self.client.thread_summaries(&workspace.id)?;
            threads.extend(summaries.into_iter().map(|summary| Listed {
                project: project.clone(),
                folder: workspace.path.clone(),
                summary,
            }));
        }
        Ok(threads)
    }

    fn project_name(&self, workspace: &Workspace) -> String {
        if Path::new(&workspace.path) == self.no_project_folder() {
            String::new()
        } else {
            workspace.name.clone()
        }
    }

    pub(crate) fn helper_chat(&self, helper: &ThreadId) -> Option<Saved> {
        let details = self.details(helper).ok()?;
        details.helper_of.as_ref()?;
        let workspaces: Vec<Workspace> = self.get_json(routes::WORKSPACES).ok()?;
        let workspace = workspaces
            .into_iter()
            .find(|workspace| workspace.id == details.thread.workspace_id)?;
        Some(Saved {
            project: self.project_name(&workspace),
            folder: workspace.path,
            details,
        })
    }

    pub(crate) fn helper_models(&self) -> Result<HelperModels, ClientError> {
        self.get_json(routes::HELPER_MODELS)
    }

    pub(crate) fn set_helper_model(
        &self,
        request: &SetHelperModel,
    ) -> Result<HelperModels, ClientError> {
        self.put_json(routes::HELPER_MODELS, request)
    }

    pub(crate) fn set_code_writer(
        &self,
        request: &SetCodeWriter,
    ) -> Result<HelperModels, ClientError> {
        self.put_json(routes::HELPER_CODE_WRITER, request)
    }

    pub(crate) fn reviews(&self) -> Result<ReviewOverview, ClientError> {
        self.get_json(routes::REVIEW_SETTINGS)
    }

    pub(crate) fn set_review_settings(
        &self,
        settings: &ReviewSettings,
    ) -> Result<ReviewOverview, ClientError> {
        self.put_json(routes::REVIEW_SETTINGS, settings)
    }

    pub(crate) fn set_project_review_file(
        &self,
        project: &WorkspaceId,
        request: &SetProjectReviewFile,
    ) -> Result<ReviewOverview, ClientError> {
        self.put_json(&routes::workspace_review_file(project), request)
    }

    pub(crate) fn advisor_settings(&self) -> Result<AdvisorSettings, ClientError> {
        self.get_json(routes::ADVISOR_SETTINGS)
    }

    pub(crate) fn set_advisor_settings(
        &self,
        settings: &AdvisorSettings,
    ) -> Result<AdvisorSettings, ClientError> {
        self.put_json(routes::ADVISOR_SETTINGS, settings)
    }

    pub(crate) fn thread_skills(&self, thread: &ThreadId) -> Result<ThreadSkills, ClientError> {
        self.get_json(&routes::thread_skills(thread))
    }

    pub(crate) fn chat_advisor(&self, thread: &ThreadId) -> Result<ChatAdvisor, ClientError> {
        self.get_json(&routes::thread_advisor(thread))
    }

    pub(crate) fn set_chat_advisor(
        &self,
        thread: &ThreadId,
        is_on: bool,
    ) -> Result<ChatAdvisor, ClientError> {
        self.put_json(&routes::thread_advisor(thread), &SetChatAdvisor { is_on })
    }

    pub(crate) fn chat_reviews(&self, thread: &ThreadId) -> Result<ChatReviews, ClientError> {
        self.get_json(&routes::thread_reviews(thread))
    }

    pub(crate) fn set_review_choice(
        &self,
        thread: &ThreadId,
        choice: ChatReviewChoice,
    ) -> Result<ChatReviews, ClientError> {
        self.put_json(
            &routes::thread_reviews(thread),
            &SetChatReviewChoice { choice },
        )
    }

    pub(crate) fn decide_review(
        &self,
        thread: &ThreadId,
        review: &ReviewId,
        decision: &ReviewDecision,
    ) -> Result<ChatReviews, ClientError> {
        self.post_json(&routes::review(thread, review), decision)
    }

    pub(crate) fn start(
        &self,
        folder: &Path,
        title: &str,
        order: Order,
        text: &str,
    ) -> Result<Started, ClientError> {
        if folder == self.no_project_folder() {
            let _ = fs::create_dir_all(folder);
        }
        let workspace = self.workspace(folder)?;
        let thread = self.client.create_thread(&CreateThread {
            workspace_id: workspace.id,
            title: required(title, "New thread"),
            provider: order.provider,
            settings: Some(order.settings),
            place: Some(order.place),
        })?;
        let details: ThreadDetails = self.details(&thread.id)?;
        self.send(&thread.id, text)?;
        Ok(Started {
            title: thread.title.as_str().to_owned(),
            thread: thread.id,
            place: (&details.place).into(),
        })
    }

    pub(crate) fn get_ready(&self, ready: &GetReady) -> Result<(), ClientError> {
        self.post_json::<serde_json::Value>(routes::AGENTS_GET_READY, ready)
            .map(drop)
    }

    pub(crate) fn start_side_chat(
        &self,
        parent: &ThreadId,
        title: &str,
        text: &str,
    ) -> Result<Started, ClientError> {
        let request = StartSideChat {
            title: required(title, "Side chat"),
            input: vec![MessageInput::Text {
                text: required(text, "Continue"),
            }],
        };
        let details: ThreadDetails =
            self.post_json(&routes::thread_side_chats(parent), &request)?;
        Ok(Started {
            title: details.thread.title.as_str().to_owned(),
            place: (&details.place).into(),
            thread: details.thread.id,
        })
    }

    pub(crate) fn promote(&self, side_chat: &ThreadId) -> Result<(), ClientError> {
        self.post_empty(&routes::thread_promote(side_chat))
    }

    pub(crate) fn bring_side_chat_into_main(
        &self,
        side_chat: &ThreadId,
    ) -> Result<Message, ClientError> {
        self.post_json(
            &routes::thread_bring_into_main(side_chat),
            &serde_json::json!({}),
        )
    }

    pub(crate) fn send(&self, thread: &ThreadId, text: &str) -> Result<(), ClientError> {
        self.post_message(thread, text).map(drop)
    }

    fn post_message(&self, thread: &ThreadId, text: &str) -> Result<Message, ClientError> {
        let message = SendMessage {
            message_id: None,
            input: vec![MessageInput::Text {
                text: required(text, "Continue"),
            }],
        };
        self.post_json(&routes::thread_messages(thread), &message)
    }

    pub(crate) fn steer(&self, thread: &ThreadId, text: &str) -> Result<(), ClientError> {
        let message = self.post_message(thread, text)?;
        self.client
            .post(
                &routes::message_steer(thread, &message.id),
                &serde_json::json!({}),
            )
            .map(drop)
    }

    pub(crate) fn answer(
        &self,
        question: &QuestionId,
        answers: BTreeMap<String, Vec<String>>,
    ) -> Result<(), ClientError> {
        self.post_json::<serde_json::Value>(
            &routes::question(question),
            &AnswerQuestion { answers },
        )
        .map(drop)
    }

    pub(crate) fn usage(&self) -> Result<UsageReport, ClientError> {
        self.get_json(routes::USAGE)
    }

    pub(crate) fn tool_rules(&self) -> Result<Vec<SavedToolRule>, ClientError> {
        self.get_json(routes::TOOL_RULES)
    }

    pub(crate) fn set_tool_rule(
        &self,
        request: &SetToolRule,
    ) -> Result<Vec<SavedToolRule>, ClientError> {
        self.put_json(routes::TOOL_RULES, request)
    }

    pub(crate) fn no_project_folder(&self) -> PathBuf {
        self.home.join(NO_PROJECT_FOLDER)
    }

    pub(crate) fn send_with(
        &self,
        thread: &ThreadId,
        order: &Order,
        text: &str,
    ) -> Result<(), ClientError> {
        let details = self.details(thread)?;
        if details.thread.provider != order.provider {
            return self.hand_off(thread, order, Some(text));
        }
        if details.settings != order.settings {
            self.set_settings(thread, &order.settings)?;
        }
        self.send(thread, text)?;
        if details.paused.is_some() {
            self.post_empty(&routes::thread_resume(thread))?;
        }
        Ok(())
    }

    pub(crate) fn hand_off(
        &self,
        thread: &ThreadId,
        order: &Order,
        text: Option<&str>,
    ) -> Result<(), ClientError> {
        let details = self.details_between_turns(thread)?;
        let allowed = ThreadSettings {
            permission: order.settings.permission,
            plan_mode: order.settings.plan_mode,
            ..details.settings.clone()
        };
        if details.settings != allowed {
            self.set_settings(thread, &allowed)?;
        }
        let request = HandOffThread {
            provider: order.provider,
            model: order.settings.model.clone(),
            effort: order.settings.effort,
            input: text
                .map(|text| MessageInput::Text {
                    text: required(text, "Continue"),
                })
                .into_iter()
                .collect(),
        };
        self.post_json::<ThreadDetails>(&routes::thread_handoff(thread), &request)
            .map(drop)
    }

    pub(crate) fn details(&self, thread: &ThreadId) -> Result<ThreadDetails, ClientError> {
        self.get_json(&routes::thread(thread))
    }

    fn details_between_turns(&self, thread: &ThreadId) -> Result<ThreadDetails, ClientError> {
        let deadline = Instant::now() + TURN_END_WAIT;
        loop {
            let details = self.details(thread)?;
            if details.running_turn.is_none() || Instant::now() >= deadline {
                return Ok(details);
            }
            thread::sleep(TURN_END_POLL);
        }
    }

    fn set_settings(
        &self,
        thread: &ThreadId,
        settings: &ThreadSettings,
    ) -> Result<(), ClientError> {
        self.put_json::<serde_json::Value>(&routes::thread_settings(thread), settings)
            .map(drop)
    }

    pub(crate) fn continue_at_reset(&self, id: &ContinuationId) -> Result<(), ClientError> {
        self.post_empty(&routes::continuation_schedule(id))
    }

    pub(crate) fn stop(&self, thread: &ThreadId) -> Result<(), ClientError> {
        self.post_empty(&routes::thread_stop(thread))
    }

    pub(crate) fn projects(&self) -> Result<Vec<Project>, ClientError> {
        let workspaces: Vec<Workspace> = self.get_json(routes::WORKSPACES)?;
        let no_project = self.no_project_folder();
        let tests: Vec<ProjectTests> = self.get_json(routes::PROJECT_TESTS)?;
        let projects = tests.into_iter().filter_map(|tests| {
            let workspace = workspaces
                .iter()
                .find(|workspace| workspace.id == tests.workspace_id)?;
            (Path::new(&workspace.path) != no_project).then(|| Project {
                name: workspace.name.clone().into(),
                tests,
            })
        });
        Ok(projects.collect())
    }

    pub(crate) fn set_project_tests(
        &self,
        project: &WorkspaceId,
        request: &SetProjectTests,
    ) -> Result<ProjectTests, ClientError> {
        self.put_json(&routes::workspace_tests(project), request)
    }

    fn project_tests_of(
        &self,
        thread: &ThreadId,
    ) -> Result<(WorkspaceId, Option<ProjectTests>), ClientError> {
        let workspace = self.details(thread)?.thread.workspace_id;
        let projects: Vec<ProjectTests> = self.get_json(routes::PROJECT_TESTS)?;
        let known = projects
            .into_iter()
            .find(|tests| tests.workspace_id == workspace);
        Ok((workspace, known))
    }

    pub(crate) fn projects_test_command(
        &self,
        thread: &ThreadId,
    ) -> Result<Option<String>, ClientError> {
        let (_, known) = self.project_tests_of(thread)?;
        Ok(known.and_then(|tests| tests.test_command.command().map(str::to_owned)))
    }

    pub(crate) fn count_as_test(
        &self,
        thread: &ThreadId,
        command: &str,
    ) -> Result<ProjectTests, ClientError> {
        let (workspace, known) = self.project_tests_of(thread)?;
        let request = SetProjectTests {
            test_command: RequiredText::new(command),
            run_when: known.map(|tests| tests.run_when).unwrap_or_default(),
        };
        self.set_project_tests(&workspace, &request)
    }

    pub(crate) fn run_tests(
        &self,
        thread: &ThreadId,
        command: &str,
    ) -> Result<RunningTests, ClientError> {
        let request = RunTests {
            command: RequiredText::new(command),
        };
        self.post_json(&routes::thread_tests(thread), &request)
    }

    pub(crate) fn stop_tests(&self, thread: &ThreadId) -> Result<(), ClientError> {
        self.client
            .delete(&routes::thread_tests(thread))?
            .parse::<Option<RunningTests>>()
            .map(drop)
    }

    pub(crate) fn running_tests(
        &self,
        thread: &ThreadId,
    ) -> Result<Option<RunningTests>, ClientError> {
        self.get_json(&routes::thread_tests(thread))
    }

    pub(crate) fn compact(&self, thread: &ThreadId) -> Result<(), ClientError> {
        self.post_json::<ThreadDetails>(&routes::thread_compact(thread), &serde_json::json!({}))
            .map(drop)
    }

    pub(crate) fn limit_context(
        &self,
        thread: &ThreadId,
        limit: Option<ContextLimit>,
    ) -> Result<(), ClientError> {
        let settings = ThreadSettings {
            context_limit_tokens: limit,
            ..self.details(thread)?.settings
        };
        self.set_settings(thread, &settings)
    }

    pub(crate) fn context(&self, thread: &ThreadId) -> Result<ContextReport, ClientError> {
        self.get_json(&routes::thread_context(thread))
    }

    pub(crate) fn changes(&self, thread: &ThreadId) -> Result<ThreadChanges, ClientError> {
        self.client.thread_changes(thread)
    }

    pub(crate) fn archive(&self, thread: &ThreadId) -> Result<(), ClientError> {
        self.post_json::<serde_json::Value>(
            &routes::thread_archive(thread),
            &ArchiveThread::default(),
        )
        .map(drop)
    }

    pub(crate) fn restore(&self, thread: &ThreadId) -> Result<(), ClientError> {
        self.post_empty(&routes::thread_restore(thread))
    }

    pub(crate) fn decide(
        &self,
        approval: &ApprovalId,
        decision: ApprovalDecision,
    ) -> Result<(), ClientError> {
        self.client
            .post(&routes::approval(approval), &DecideApproval { decision })
            .map(drop)
    }

    pub(crate) fn open_usage_watch(&self) -> Option<EventSocket> {
        let mut socket = self.client.connect_events(&[]).ok()?;
        let watch = serde_json::to_string(&ClientMessage::WatchUsage).ok()?;
        socket.send_text(watch).ok()?;
        Some(socket)
    }

    pub(crate) fn next_usage(socket: &mut EventSocket) -> UsageStep {
        match socket.next_incoming(QUIET) {
            Ok(Some(Incoming::Text(text))) => match serde_json::from_str(&text) {
                Ok(ServerMessage::Usage { report }) => UsageStep::Report(report),
                _ => UsageStep::Quiet,
            },
            Ok(None) => UsageStep::Quiet,
            Ok(Some(Incoming::Closed(_))) | Err(_) => UsageStep::Closed,
        }
    }

    pub(crate) fn follow(&self, thread: ThreadId, heard: Seq, listener: Sender<Followed>) {
        let heard = self.catch_up(&thread, heard, &listener);
        let follow = Follow {
            thread,
            heard,
            listener,
        };
        self.link.follow(&self.client, follow);
    }

    fn catch_up(&self, thread: &ThreadId, mut heard: Seq, listener: &Sender<Followed>) -> Seq {
        while !listener.is_closed() {
            let page =
                self.get_json::<Vec<ThreadEvent>>(&routes::thread_events_after(thread, heard));
            let Some(last) = page.as_ref().ok().and_then(|page| page.last()) else {
                break;
            };
            if last.seq <= heard {
                break;
            }
            heard = last.seq;
            for event in page.into_iter().flatten() {
                listener.try_send(Followed::Event(event)).ok();
            }
        }
        heard
    }

    fn workspace(&self, folder: &Path) -> Result<Workspace, ClientError> {
        let path = folder.to_string_lossy().into_owned();
        let known: Vec<Workspace> = self.get_json(routes::WORKSPACES)?;
        if let Some(workspace) = known.into_iter().find(|workspace| workspace.path == path) {
            return Ok(workspace);
        }
        let name = folder
            .file_name()
            .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned());
        self.client.create_workspace(&CreateWorkspace {
            name: required(&name, "Project"),
            path: required(&path, "."),
        })
    }
}

impl TryFrom<Provider> for EngineProvider {
    type Error = ();

    fn try_from(provider: Provider) -> Result<Self, Self::Error> {
        match provider {
            Provider::Claude => Ok(Self::Claude),
            Provider::OpenAi => Ok(Self::Codex),
            Provider::Antigravity => Ok(Self::Antigravity),
            Provider::GrokBuild => Err(()),
        }
    }
}

pub(crate) fn subscription_of(provider: EngineProvider) -> Provider {
    match provider {
        EngineProvider::Claude => Provider::Claude,
        EngineProvider::Codex => Provider::OpenAi,
        EngineProvider::Antigravity => Provider::Antigravity,
    }
}

impl From<Access> for Permission {
    fn from(access: Access) -> Self {
        match access {
            Access::Ask => Self::AskMe,
            Access::Approve => Self::ApproveForMe,
            Access::Yolo => Self::FullAccess,
        }
    }
}

impl From<Permission> for Access {
    fn from(permission: Permission) -> Self {
        match permission {
            Permission::AskMe => Self::Ask,
            Permission::ApproveForMe => Self::Approve,
            Permission::FullAccess => Self::Yolo,
        }
    }
}

impl From<Effort> for EngineEffort {
    fn from(effort: Effort) -> Self {
        match effort {
            Effort::Low => Self::Low,
            Effort::Medium => Self::Medium,
            Effort::High => Self::High,
            Effort::ExtraHigh => Self::Xhigh,
            Effort::Max => Self::Max,
            Effort::Ultra | Effort::Ultrathink | Effort::Ultracode => Self::Ultra,
        }
    }
}

impl From<EngineEffort> for Effort {
    fn from(effort: EngineEffort) -> Self {
        match effort {
            EngineEffort::Low => Self::Low,
            EngineEffort::Medium => Self::Medium,
            EngineEffort::High => Self::High,
            EngineEffort::Xhigh => Self::ExtraHigh,
            EngineEffort::Max => Self::Max,
            EngineEffort::Ultra => Self::Ultra,
        }
    }
}

impl From<&WorkspaceTarget> for PlaceRequest {
    fn from(workspace: &WorkspaceTarget) -> Self {
        match workspace {
            WorkspaceTarget::Project {
                place: ProjectPlace::NewWorktree,
                ..
            } => Self::NewWorktree,
            WorkspaceTarget::Project {
                place: ProjectPlace::ExistingWorktree { path, .. },
                ..
            } => RequiredText::new(&path.to_string_lossy())
                .map_or(Self::ProjectFolder, |path| Self::ExistingWorktree { path }),
            WorkspaceTarget::NoProject
            | WorkspaceTarget::Project {
                place: ProjectPlace::LocalCheckout,
                ..
            } => Self::ProjectFolder,
        }
    }
}

pub(crate) fn order(thread: &Thread) -> Option<Order> {
    let model = thread.defaults.model;
    let provider = EngineProvider::try_from(model.subscription).ok()?;
    let settings = ThreadSettings {
        model: model.engine_name.and_then(RequiredText::new),
        permission: thread.defaults.access.into(),
        plan_mode: thread.defaults.plan,
        effort: (!model.efforts.is_empty()).then(|| thread.defaults.effort().into()),
        ..ThreadSettings::default()
    };
    Some(Order {
        provider,
        settings: ThreadSettings {
            context_limit_tokens: thread.backend.own_limit.when_sending(&settings),
            ..settings
        },
        place: (&thread.workspace).into(),
    })
}

pub(crate) fn listed_thread(id: threads::ThreadId, listed: Listed) -> Thread {
    let summary = listed.summary;
    let provider = summary.thread.provider;
    let model = chosen_model(provider, summary.model.as_ref(), None);
    let mut thread = Thread::new(id, summary.thread.title.into(), model);
    thread.backend.last_sent = LastSent::With(thread.defaults);
    thread.backend.history = History::Unread;
    thread.workspace = saved_workspace(listed.project, listed.folder, ProjectPlace::LocalCheckout);
    thread.when = "earlier";
    thread.set_remote(summary.thread.id);
    thread.kind = ThreadKind::of(&summary.relation, provider);
    thread
}

pub(crate) fn saved_thread(id: threads::ThreadId, saved: Saved) -> Thread {
    let details = saved.details.clone();
    let mut thread = listed_thread(id, saved.into());
    learn_details(&mut thread, &details);
    thread
}

pub(crate) fn learn_details(thread: &mut Thread, details: &ThreadDetails) {
    let settings = &details.settings;
    let model = chosen_model(
        details.thread.provider,
        settings.model.as_ref(),
        settings.effort,
    );
    let effort = settings.effort.map(Effort::from).unwrap_or_default();
    let access = settings.permission.into();
    let saved = ThreadDefaults::new(model, effort, access, settings.plan_mode);
    if thread.backend.last_sent == LastSent::With(thread.defaults) {
        thread.defaults = saved;
    }
    thread.backend.last_sent = LastSent::With(saved);
    thread.backend.own_limit = OwnLimit::of(settings);
    thread.backend.history = History::up_to(details.last_seq);
    thread.workspace.settle_in((&details.place).into());
}

pub(crate) fn chosen_model(
    provider: EngineProvider,
    name: Option<&RequiredText>,
    effort: Option<EngineEffort>,
) -> Model {
    let harness = subscription_of(provider);
    let Some(name) = name else {
        return match provider {
            EngineProvider::Antigravity => antigravity_models::AGY_PICKS,
            EngineProvider::Claude | EngineProvider::Codex => harness.default_model(),
        };
    };
    model_called(provider, name.as_str())
        .unwrap_or_else(|| harness.unlisted(name.as_str(), effort.map(Effort::from)))
}

pub(crate) fn model_called(provider: EngineProvider, name: &str) -> Option<Model> {
    subscription_of(provider).find_model(|known| known.engine_name == Some(name))
}

pub(crate) fn can_run(provider: Provider) -> bool {
    EngineProvider::try_from(provider).is_ok()
}

fn saved_workspace(project: String, folder: String, place: ProjectPlace) -> WorkspaceTarget {
    if project.is_empty() || folder.is_empty() {
        return WorkspaceTarget::NoProject;
    }
    WorkspaceTarget::Project {
        name: project.into(),
        folder: PathBuf::from(folder),
        place,
    }
}

impl From<&Place> for ProjectPlace {
    fn from(place: &Place) -> Self {
        match place {
            Place::ProjectFolder => Self::LocalCheckout,
            Place::Worktree(worktree) => {
                let path = PathBuf::from(&worktree.path);
                let label = worktree
                    .branch
                    .as_deref()
                    .map(SharedString::from)
                    .unwrap_or_else(|| ui::file_name(&path));
                Self::ExistingWorktree { path, label }
            }
        }
    }
}

fn required(text: &str, fallback: &str) -> RequiredText {
    RequiredText::new(text.trim())
        .or_else(|| RequiredText::new(fallback))
        .expect("the fallback is not blank")
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_api_client::Followed;

    #[test]
    fn every_model_that_can_run_reopens_by_the_name_its_agent_knows() {
        for provider in Provider::ALL.into_iter().filter(|each| can_run(*each)) {
            let engine_provider = EngineProvider::try_from(provider).expect("it runs");
            for model in provider.models() {
                if let Some(name) = model.engine_name {
                    assert_eq!(model_called(engine_provider, name), Some(*model));
                }
            }
        }
        assert_eq!(model_called(EngineProvider::Claude, "mythos"), None);
    }

    #[test]
    fn a_chat_on_a_model_no_longer_offered_keeps_it() {
        let name = RequiredText::new("gpt-5.6-terra").expect("a name");
        let model = chosen_model(EngineProvider::Codex, Some(&name), None);
        assert_eq!(model.name, "GPT-5.6-Terra");
        assert!(!Provider::OpenAi.models().contains(&model));
        let order = order(&Thread::new(0, "Check".into(), model)).expect("it still runs");
        assert_eq!(order.settings.model, Some(name));
    }

    #[test]
    fn a_chat_on_a_model_the_user_added_keeps_it_and_its_effort() {
        let name = RequiredText::new("deepseek-r1").expect("a name");
        let model = chosen_model(EngineProvider::Codex, Some(&name), Some(EngineEffort::High));
        assert_eq!(model.label(), "DeepSeek R1");
        assert_eq!(model.subscription, Provider::OpenAi);
        let mut thread = Thread::new(0, "Check".into(), model);
        thread.defaults.set_effort(Effort::High);
        let order = order(&thread).expect("Codex runs in the engine");
        assert_eq!(order.provider, EngineProvider::Codex);
        assert_eq!(order.settings.model, Some(name));
        assert_eq!(order.settings.effort, Some(EngineEffort::High));
    }

    #[test]
    fn a_model_with_no_effort_levels_sends_no_effort() {
        let model = Model {
            efforts: &[],
            ..Provider::Antigravity.default_model()
        };
        let thread = Thread::new(0, "Check".into(), model);
        let order = order(&thread).expect("Antigravity runs in the engine");
        assert_eq!(order.provider, EngineProvider::Antigravity);
        assert_eq!(order.settings.effort, None);
    }

    #[test]
    fn ultra_efforts_and_existing_worktree_map_cleanly_to_protocol() {
        let opus = Provider::Claude.models()[0];
        let mut thread = Thread::new(0, "Check".into(), opus);
        thread.defaults.set_effort(Effort::Ultrathink);
        thread.workspace = WorkspaceTarget::Project {
            name: "repo".into(),
            folder: PathBuf::from("/repo"),
            place: ProjectPlace::ExistingWorktree {
                path: PathBuf::from("/repo/.worktrees/fix"),
                label: "fix".into(),
            },
        };
        let mapped = order(&thread).expect("claude maps to engine");
        assert_eq!(mapped.settings.effort, Some(EngineEffort::Ultra));
        assert_eq!(
            mapped.place,
            PlaceRequest::ExistingWorktree {
                path: RequiredText::new("/repo/.worktrees/fix").unwrap(),
            }
        );

        thread.defaults.set_effort(Effort::Ultracode);
        assert_eq!(
            order(&thread).unwrap().settings.effort,
            Some(EngineEffort::Ultra)
        );
    }

    #[test]
    fn a_compact_mark_is_sent_with_its_own_model_and_no_other() {
        let [first, other, ..] = Provider::Claude.models() else {
            panic!("two models");
        };
        let mut thread = Thread::new(0, "Check".into(), *first);
        let limit = ContextLimit::new(400_000);
        let with_mark = ThreadSettings {
            context_limit_tokens: limit,
            ..order(&thread).expect("runs").settings
        };
        thread.backend.own_limit = OwnLimit::of(&with_mark);
        assert_eq!(order(&thread).expect("runs").settings, with_mark);
        thread.defaults.set_model(*other);
        let moved = order(&thread).expect("runs").settings;
        assert_eq!(moved.context_limit_tokens, None);
    }

    #[test]
    fn no_project_saved_thread_reopens_without_a_project() {
        use kratos_protocol::{Thread as EngineThread, Timestamp, WorkspaceId};
        let now = Timestamp::now().unwrap();
        let saved = Saved {
            project: String::new(),
            folder: "/tmp/kratos/no-project".into(),
            details: ThreadDetails {
                thread: EngineThread {
                    id: ThreadId::new("t1".into()),
                    workspace_id: WorkspaceId::new("w1".into()),
                    title: "No project".into(),
                    provider: EngineProvider::Claude,
                    created_at: now.clone(),
                    updated_at: now,
                },
                place: Place::ProjectFolder,
                side_chat_of: None,
                helper_of: None,
                helper_run: Default::default(),
                archived_at: None,
                settings: ThreadSettings::default(),
                paused: None,
                running_turn: None,
                queue: Vec::new(),
                drafts: Vec::new(),
                approvals: Vec::new(),
                questions: Vec::new(),
                last_seq: Seq::BEFORE_FIRST,
            },
        };
        assert_eq!(saved_thread(1, saved).workspace, WorkspaceTarget::NoProject);
    }

    #[test]
    fn reopening_an_antigravity_thread_before_models_load_keeps_its_model_and_effort() {
        use kratos_protocol::{Thread as EngineThread, Timestamp, WorkspaceId};
        let now = Timestamp::now().unwrap();
        let saved = Saved {
            project: "repo".into(),
            folder: "/tmp/repo".into(),
            details: ThreadDetails {
                thread: EngineThread {
                    id: ThreadId::new("t-agy".into()),
                    workspace_id: WorkspaceId::new("w1".into()),
                    title: "Antigravity chat".into(),
                    provider: EngineProvider::Antigravity,
                    created_at: now.clone(),
                    updated_at: now,
                },
                place: Place::ProjectFolder,
                side_chat_of: None,
                helper_of: None,
                helper_run: Default::default(),
                archived_at: None,
                settings: ThreadSettings {
                    model: RequiredText::new("gemini-4-neon"),
                    effort: Some(EngineEffort::High),
                    ..ThreadSettings::default()
                },
                paused: None,
                running_turn: None,
                queue: Vec::new(),
                drafts: Vec::new(),
                approvals: Vec::new(),
                questions: Vec::new(),
                last_seq: Seq::BEFORE_FIRST,
            },
        };
        let reopened = saved_thread(2, saved);
        let mapped = order(&reopened).expect("Antigravity runs in the engine");
        assert_eq!(
            mapped.settings.model.as_ref().map(RequiredText::as_str),
            Some("gemini-4-neon"),
            "reopened thread lost its model and fell back to {:?}",
            reopened.defaults.model.name,
        );
        assert_eq!(mapped.settings.effort, Some(EngineEffort::High));
    }

    fn settle(
        thread: &mut Thread,
        followed: &async_channel::Receiver<Followed>,
        until: fn(&Thread) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(180);
        while !until(thread) {
            assert!(Instant::now() < deadline, "the thread did not settle");
            match followed.try_recv() {
                Ok(event) => {
                    thread.follow(event);
                }
                Err(_) => thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    fn said(thread: &mut Thread) -> String {
        thread
            .last_turn()
            .map(|turn| turn.text())
            .unwrap_or_default()
    }

    fn listen_to(engine: &Engine, id: &ThreadId) -> async_channel::Receiver<Followed> {
        let (listener, followed) = async_channel::unbounded();
        engine.follow(id.clone(), Seq::BEFORE_FIRST, listener);
        followed
    }

    #[test]
    #[ignore = "runs the real engine and a real CLI; set KRATOS_HOME, KRATOS_LIVE_FOLDER and KRATOS_LIVE_MODEL"]
    fn a_real_thread_asks_streams_stops_and_reopens() {
        use crate::{agent::Turn, threads::Entry};
        let folder = PathBuf::from(env::var_os("KRATOS_LIVE_FOLDER").expect("a test folder"));
        let engine = starting::Starts::default()
            .reach_engine()
            .expect("the engine runs");
        let wanted = env::var("KRATOS_LIVE_MODEL").expect("a model name such as Haiku 5.5");
        let chosen = [Provider::Claude, Provider::OpenAi]
            .iter()
            .flat_map(|provider| provider.models().iter().copied())
            .find(|model| model.name == wanted)
            .expect("a Claude or OpenAI model");
        let mut thread = Thread::new(0, "Live check".into(), chosen);
        thread.defaults.access = Access::Ask;
        let ask = "Create the file kratos-live.txt in the current folder containing exactly: hello. Then reply with only the word done.";
        thread.entries.push(Entry::You {
            text: ask.into(),
            files: Vec::new(),
        });
        thread.entries.push(Entry::Agent(Turn::live()));
        thread.sent_to_engine();
        let order = order(&thread).expect("the model runs in the engine");
        let id = engine
            .start(&folder, "Live check", order, ask)
            .expect("the thread starts")
            .thread;
        let followed = listen_to(&engine, &id);
        settle(&mut thread, &followed, |thread| {
            thread.needs_you() || !thread.is_busy()
        });
        let approval = thread
            .last_turn()
            .and_then(|turn| turn.live_request())
            .expect("the command waits for approval");
        engine
            .decide(&approval, ApprovalDecision::Accept)
            .expect("the approval is sent");
        settle(&mut thread, &followed, |thread| !thread.is_busy());
        assert!(
            said(&mut thread).to_lowercase().contains("done"),
            "{}",
            said(&mut thread)
        );

        let slow = "Use your shell tool to run `ping -n 60 127.0.0.1`, then say finished.";
        thread.entries.push(Entry::You {
            text: slow.into(),
            files: Vec::new(),
        });
        thread.entries.push(Entry::Agent(Turn::live()));
        thread.sent_to_engine();
        engine.send(&id, slow).expect("the second message is sent");
        settle(&mut thread, &followed, |thread| {
            thread.backend.unechoed.turns == 0
        });
        engine.stop(&id).expect("the stop is sent");
        settle(&mut thread, &followed, |thread| !thread.is_busy());
        assert_eq!(thread.entries.len(), 4, "no echo was shown twice");

        let saved = engine
            .saved_threads()
            .expect("the threads load")
            .into_iter()
            .find(|saved| saved.summary.thread.id == id)
            .expect("the new thread is saved");
        let mut reopened = listed_thread(1, saved);
        learn_details(&mut reopened, &engine.details(&id).expect("the details"));
        assert_eq!(reopened.defaults.model.name, chosen.name);
        let replay = listen_to(&engine, &id);
        settle(&mut reopened, &replay, |thread| {
            thread.entries.len() == 4 && !thread.is_busy()
        });
        assert!(said_first(&reopened).to_lowercase().contains("done"));

        engine.archive(&id).expect("the thread is archived");
        let left = engine.saved_threads().expect("the threads load");
        assert!(left.iter().all(|saved| saved.summary.thread.id != id));
    }

    #[test]
    #[ignore = "drives a real CLI through a running engine"]
    fn a_thread_with_no_project_runs_in_its_own_folder_and_reopens_outside_any_project() {
        use crate::{agent::Turn, threads::Entry};
        let engine = starting::Starts::default()
            .reach_engine()
            .expect("the engine runs");
        let wanted = env::var("KRATOS_LIVE_MODEL").expect("a model name such as Haiku 5.5");
        let chosen = [Provider::Claude, Provider::OpenAi]
            .iter()
            .flat_map(|provider| provider.models().iter().copied())
            .find(|model| model.name == wanted)
            .expect("a Claude or OpenAI model");
        let mut thread = Thread::new(0, "No project check".into(), chosen);
        let ask = "Reply with only the word ready.";
        thread.entries.push(Entry::You {
            text: ask.into(),
            files: Vec::new(),
        });
        thread.entries.push(Entry::Agent(Turn::live()));
        thread.sent_to_engine();
        let folder = engine.no_project_folder();
        let id = engine
            .start(
                &folder,
                "No project check",
                order(&thread).expect("runs"),
                ask,
            )
            .expect("the thread starts")
            .thread;
        let followed = listen_to(&engine, &id);
        settle(&mut thread, &followed, |thread| !thread.is_busy());
        assert!(
            said(&mut thread).to_lowercase().contains("ready"),
            "{}",
            said(&mut thread)
        );
        let saved = engine
            .saved_threads()
            .expect("the threads load")
            .into_iter()
            .find(|saved| saved.summary.thread.id == id)
            .expect("the new thread is saved");
        assert_eq!(Path::new(&saved.folder), folder);
        assert_eq!(
            listed_thread(1, saved).workspace,
            WorkspaceTarget::NoProject
        );
        engine.archive(&id).expect("the thread is archived");
    }

    fn said_first(thread: &Thread) -> String {
        thread
            .entries
            .iter()
            .find_map(|entry| match entry {
                crate::threads::Entry::Agent(turn) => Some(turn.text()),
                _ => None,
            })
            .unwrap_or_default()
    }

    #[test]
    fn a_deleted_helper_is_not_in_the_archive_list() {
        let engine = fake::FakeEngine::start();
        let mut helper = fake::thread_summary("h", ThreadStatus::Archived);
        helper["relation"] = serde_json::json!({ "helperOf": "t" });
        let chat = fake::thread_summary("c", ThreadStatus::Archived);
        let live = fake::thread_summary("l", ThreadStatus::Idle);
        let mut details = fake::thread_details("c");
        details["archivedAt"] = "2026-12-24T00:00:00.000Z".into();
        engine.answer(
            routes::WORKSPACES,
            200,
            &serde_json::json!([fake::workspace()]),
        );
        let listed = serde_json::json!([helper, chat, live]);
        engine.answer(fake::SUMMARIES, 200, &listed);
        engine.answer("/api/threads/c", 200, &details);
        let deleted = engine.engine().deleted_threads().expect("the list");
        let ids: Vec<_> = deleted
            .iter()
            .map(|saved| saved.details.thread.id.as_str())
            .collect();
        assert_eq!(ids, ["c"]);
        assert_eq!(engine.heard("GET", "/api/threads/l"), 0);
    }
}
