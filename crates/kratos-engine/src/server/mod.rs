mod acting;
mod advisor;
mod agents;
mod auth;
mod chat_stops;
mod crews;
mod giving_work;
mod handoff;
mod helper_threads;
mod json;
mod local_only;
mod private_file;
mod reviews;
mod side_chats;
mod socket;
mod test_runs;
mod threads;
mod tool_rules;
mod work;
mod workspaces;

use std::future::{Future, IntoFuture};
use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::{StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use kratos_protocol::routes::{
    ADVISOR_SETTINGS, AGENTS_GET_READY, APPROVAL, CLAUDE_CLI, CLAUDE_CLI_UPDATE,
    CONTINUATION_SCHEDULE, CREW_CONTRACT_ANSWER, CREW_DISPUTE_RULING, CREW_MCP_CALL,
    CREW_MCP_TOOLS, CREW_RESUME, EVENTS, HEALTH, HELPER_MODELS, HELPERS, MESSAGE, MESSAGE_DISCARD,
    MESSAGE_RETRY, MESSAGE_STEER, MODELS, PROJECT_TESTS, QUESTION, REVIEW, REVIEW_SETTINGS,
    REVIEWS, THREAD, THREAD_ADVISOR, THREAD_ARCHIVE, THREAD_COMMIT, THREAD_COMPACT, THREAD_CONTEXT,
    THREAD_DIFF, THREAD_EVENTS, THREAD_HANDOFF, THREAD_MESSAGES, THREAD_PROMOTE,
    THREAD_PULL_REQUEST, THREAD_RESTORE, THREAD_RESUME, THREAD_REVIEWS, THREAD_SETTINGS,
    THREAD_SIDE_CHATS, THREAD_SKILLS, THREAD_STOP, THREAD_TESTS, THREADS, TOOL_RULES, USAGE,
    WORKSPACE_REVIEW_FILE, WORKSPACE_TESTS, WORKSPACE_WORKTREES, WORKSPACES,
};
use kratos_protocol::{ErrorBody, Health, MessageId, Provider, ThreadId};
use kratos_store::{ProviderThread, Refusal, StoreError};
use serde::Serialize;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};

use crate::crews::{CrewRunnerError, CrewRuns, CrewToolRouter};
use crate::hub::Hub;
use crate::providers::codex::CodexProvider;
use crate::providers::{Agent, ProviderError, Providers};
use crate::scheduler::{SchedulerError, SchedulerHandle};
use crate::store_thread::StoreThread;
use crate::test_runs::{StartTestsError, TestRuns};
use crate::usage::UsageTracker;
use crate::work_proof::WorkProofs;
use crate::worktrees::{PlaceError, Worktrees};

pub use auth::ClientToken;
pub use chat_stops::ChatStops;

pub(crate) const MAX_BODY_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_SOCKET_MESSAGE_BYTES: usize = 64 * 1024;
const HTTP_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct ServerState {
    pub store: StoreThread,
    pub hub: Hub,
    pub providers: Providers,
    pub scheduler: Option<SchedulerHandle>,
    pub usage: UsageTracker,
    pub token: ClientToken,
    pub worktrees: Arc<Worktrees>,
    pub crew_tools: Arc<CrewToolRouter>,
    pub crew_runs: Arc<CrewRuns>,
    pub chat_stops: ChatStops,
    pub test_runs: TestRuns,
}

impl ServerState {
    fn codex(&self) -> Result<&CodexProvider, ApiError> {
        self.providers
            .codex
            .as_ref()
            .map_err(|missing| ApiError::unavailable(missing.clone()))
    }

    pub(super) async fn provider_thread(
        &self,
        thread_id: &ThreadId,
    ) -> Result<ProviderThread, ApiError> {
        let lookup = thread_id.clone();
        Ok(self
            .store
            .call(move |store| store.provider_thread(&lookup))
            .await?)
    }

    pub(super) async fn active_provider_thread(
        &self,
        thread_id: &ThreadId,
    ) -> Result<ProviderThread, ApiError> {
        let thread = self.provider_thread(thread_id).await?;
        if thread.lifecycle.is_archived() {
            return Err(StoreError::ThreadArchived(thread_id.clone()).into());
        }
        Ok(thread)
    }

    pub(super) fn agent_of(&self, provider: Provider) -> Result<Agent<'_>, ApiError> {
        self.providers
            .agent(provider)
            .map_err(ApiError::unavailable)
    }

    pub(super) async fn agent(&self, thread_id: &ThreadId) -> Result<Agent<'_>, ApiError> {
        let provider = self
            .active_provider_thread(thread_id)
            .await?
            .thread
            .provider;
        self.agent_of(provider)
    }
}

type ThreadPath = Result<Path<ThreadId>, PathRejection>;
type MessagePath = Result<Path<(ThreadId, MessageId)>, PathRejection>;

fn path<T>(path: Result<Path<T>, PathRejection>) -> Result<T, ApiError> {
    path.map(|Path(value)| value)
        .map_err(|_| ApiError::bad_request("Malformed URL path"))
}

pub async fn serve(
    listener: TcpListener,
    state: ServerState,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let test_runs = state.test_runs.clone();
    let (finished, finished_work) = mpsc::unbounded_channel();
    let _reviewing = reviews::watch(state.clone(), finished_work);
    let _advising = advisor::watch(state.clone());
    let _watching = WorkProofs {
        hub: state.hub.clone(),
        store: state.store.clone(),
        worktrees: state.worktrees.clone(),
        test_runs: state.test_runs.clone(),
        finished,
    }
    .watch();
    let (draining, drain_started) = oneshot::channel();
    let serving = axum::serve(listener, router(state))
        .with_graceful_shutdown(async move {
            shutdown.await;
            let _ = draining.send(());
        })
        .into_future();
    tokio::pin!(serving);
    let served = tokio::select! {
        result = &mut serving => result,
        _ = drain_started => match tokio::time::timeout(HTTP_DRAIN_TIMEOUT, serving).await {
            Ok(result) => result,
            Err(_) => Ok(()),
        },
    };
    test_runs.stop_all().await;
    served
}

fn router(state: ServerState) -> Router {
    let token = state.token.clone();
    let crew_guard = middleware::from_fn_with_state(state.clone(), acting::refuse_crew_roles);
    let routes = agent_routes()
        .route_layer(crew_guard)
        .merge(crew_mcp_routes())
        .merge(user_routes().route_layer(middleware::from_fn(acting::refuse_agents)))
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .with_state(state);
    Router::new()
        .fallback_service(routes)
        .layer(middleware::from_fn_with_state(
            token,
            auth::require_client_token,
        ))
        .layer(middleware::from_fn(normalize_http_api_path))
        .layer(middleware::from_fn(local_only::refuse_other_hosts))
}

async fn normalize_http_api_path(mut request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if path.starts_with("/api/") && (path.ends_with('/') || path.contains("//")) {
        let normalized = format!(
            "/{}",
            path.split('/')
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("/")
        );
        if normalized != EVENTS {
            let path_and_query = match request.uri().query() {
                Some(query) => format!("{normalized}?{query}"),
                None => normalized,
            };
            let mut parts = request.uri().clone().into_parts();
            parts.path_and_query = Some(
                path_and_query
                    .parse()
                    .expect("removing path separators preserves a valid URI"),
            );
            *request.uri_mut() =
                Uri::from_parts(parts).expect("the URI's scheme and authority are unchanged");
        }
    }
    next.run(request).await
}

fn agent_routes() -> Router<ServerState> {
    Router::new()
        .route(WORKSPACES, get(workspaces::list_workspaces))
        .route(
            THREADS,
            get(threads::list_threads).post(threads::create_thread),
        )
        .route(THREAD, get(threads::thread_details))
        .route(THREAD_EVENTS, get(threads::thread_events))
        .route(THREAD_MESSAGES, post(agents::post_message))
        .route(THREAD_STOP, post(agents::stop))
        .route(APPROVAL, post(agents::decide))
        .route(QUESTION, post(agents::answer))
        .route(HELPERS, post(helper_threads::start))
        .route(REVIEWS, post(reviews::ask))
        .route(MODELS, get(helper_threads::offered_models))
        .route(EVENTS, get(socket::events))
}

fn crew_mcp_routes() -> Router<ServerState> {
    Router::new()
        .route(CREW_MCP_TOOLS, get(crews::mcp_tools))
        .route(CREW_MCP_CALL, post(crews::mcp_call))
}

fn user_routes() -> Router<ServerState> {
    use agents::{MessageAction, ScheduleAction};
    Router::new()
        .route(HEALTH, get(health))
        .route(WORKSPACES, post(workspaces::create_workspace))
        .route(WORKSPACE_WORKTREES, get(workspaces::list_worktrees))
        .route(
            MESSAGE,
            delete(|State(state): State<ServerState>, ids| {
                agents::message_action(state, ids, MessageAction::Remove)
            }),
        )
        .route(
            MESSAGE_STEER,
            post(|State(state): State<ServerState>, ids| {
                agents::message_action(state, ids, MessageAction::Steer)
            }),
        )
        .route(
            MESSAGE_RETRY,
            post(|State(state): State<ServerState>, ids| {
                agents::message_action(state, ids, MessageAction::Retry)
            }),
        )
        .route(
            MESSAGE_DISCARD,
            post(|State(state): State<ServerState>, ids| {
                agents::message_action(state, ids, MessageAction::Discard)
            }),
        )
        .route(AGENTS_GET_READY, post(agents::get_ready))
        .route(THREAD_RESUME, post(agents::resume))
        .route(CREW_RESUME, post(crews::resume))
        .route(CREW_CONTRACT_ANSWER, post(crews::answer_contract))
        .route(CREW_DISPUTE_RULING, post(crews::rule_on_dispute))
        .route(THREAD_ARCHIVE, post(threads::archive_thread))
        .route(THREAD_RESTORE, post(threads::restore_thread))
        .route(THREAD_HANDOFF, post(handoff::hand_off))
        .route(THREAD_SIDE_CHATS, post(side_chats::start))
        .route(THREAD_PROMOTE, post(side_chats::promote))
        .route(THREAD_DIFF, get(work::diff))
        .route(THREAD_COMMIT, post(work::commit))
        .route(THREAD_PULL_REQUEST, post(work::pull_request))
        .route(THREAD_SETTINGS, put(agents::put_settings))
        .route(
            THREAD_TESTS,
            get(test_runs::running)
                .post(test_runs::start)
                .delete(test_runs::stop),
        )
        .route(PROJECT_TESTS, get(test_runs::of_every_project))
        .route(WORKSPACE_TESTS, put(test_runs::set_for_project))
        .route(
            ADVISOR_SETTINGS,
            get(advisor::settings).put(advisor::set_settings),
        )
        .route(
            THREAD_ADVISOR,
            get(advisor::of_chat).put(advisor::set_for_chat),
        )
        .route(
            REVIEW_SETTINGS,
            get(reviews::overview).put(reviews::set_settings),
        )
        .route(WORKSPACE_REVIEW_FILE, put(reviews::set_project_file))
        .route(
            THREAD_REVIEWS,
            get(reviews::of_chat).put(reviews::set_choice),
        )
        .route(REVIEW, post(reviews::decide))
        .route(THREAD_CONTEXT, get(agents::context))
        .route(THREAD_COMPACT, post(agents::compact))
        .route(THREAD_SKILLS, get(agents::skills))
        .route(
            CONTINUATION_SCHEDULE,
            post(|State(state): State<ServerState>, id| {
                agents::schedule_action(state, id, ScheduleAction::Schedule)
            })
            .delete(|State(state): State<ServerState>, id| {
                agents::schedule_action(state, id, ScheduleAction::Unschedule)
            }),
        )
        .route(USAGE, get(agents::usage))
        .route(TOOL_RULES, get(tool_rules::list).put(tool_rules::set))
        .route(
            HELPER_MODELS,
            get(helper_threads::models_for_helpers).put(helper_threads::set_model),
        )
        .route(CLAUDE_CLI, get(agents::claude_cli))
        .route(CLAUDE_CLI_UPDATE, post(agents::update_claude_cli))
}

async fn health() -> Response {
    json_reply(StatusCode::OK, &Health { ok: true })
}

async fn not_found() -> ApiError {
    ApiError::not_found()
}

#[derive(Debug)]
pub(crate) struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, message: impl ToString) -> ApiError {
        ApiError {
            status,
            message: message.to_string(),
        }
    }

    pub(crate) fn bad_request(message: impl Into<String>) -> ApiError {
        ApiError {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }

    pub(crate) fn not_found() -> ApiError {
        ApiError {
            status: StatusCode::NOT_FOUND,
            message: "Not found".into(),
        }
    }

    pub(crate) fn unauthorized() -> ApiError {
        ApiError {
            status: StatusCode::UNAUTHORIZED,
            message: "Unauthorized".into(),
        }
    }

    pub(crate) fn unavailable(message: String) -> ApiError {
        ApiError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message,
        }
    }

    pub(crate) fn forbidden() -> ApiError {
        ApiError {
            status: StatusCode::FORBIDDEN,
            message: "Forbidden".into(),
        }
    }

    pub(super) fn conflict(message: impl Into<String>) -> ApiError {
        ApiError {
            status: StatusCode::CONFLICT,
            message: message.into(),
        }
    }

    pub(crate) fn body_too_large() -> ApiError {
        ApiError {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            message: "Request body is too large".into(),
        }
    }

    pub(crate) fn internal(error: &dyn std::error::Error) -> ApiError {
        eprintln!("internal error: {error}");
        ApiError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: "Internal server error".into(),
        }
    }

    pub(crate) fn message(&self) -> &str {
        &self.message
    }
}

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> ApiError {
        match error.refusal() {
            Some(Refusal::Unknown) => ApiError::new(StatusCode::NOT_FOUND, error),
            Some(Refusal::Conflict) => ApiError::new(StatusCode::CONFLICT, error),
            None => ApiError::internal(&error),
        }
    }
}

impl From<PlaceError> for ApiError {
    fn from(error: PlaceError) -> ApiError {
        match error {
            PlaceError::Store(error) => error.into(),
            failed @ (PlaceError::Git(_)
            | PlaceError::Io { .. }
            | PlaceError::IndexNotUpdatedAfterCommit { .. }
            | PlaceError::NoGh(_)
            | PlaceError::Gh(_)
            | PlaceError::UnreadableGit { .. }) => {
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, failed)
            }
            conflict @ (PlaceError::NotItsWorktree(_)
            | PlaceError::BeingEdited
            | PlaceError::PartialCommitDuring(_)
            | PlaceError::UnresolvedConflicts
            | PlaceError::IndexInUse(_)) => ApiError::new(StatusCode::CONFLICT, conflict),
            refused => ApiError::bad_request(refused.to_string()),
        }
    }
}

impl From<ProviderError> for ApiError {
    fn from(error: ProviderError) -> ApiError {
        match error {
            ProviderError::UnknownThread(_)
            | ProviderError::UnknownMessage(_)
            | ProviderError::UnknownApproval(_)
            | ProviderError::UnknownQuestion(_) => ApiError::new(StatusCode::NOT_FOUND, error),
            ProviderError::Conflict(_) => ApiError::new(StatusCode::CONFLICT, error),
            ProviderError::Forbidden(_) => ApiError::new(StatusCode::FORBIDDEN, error),
            ProviderError::Unsupported(_) => ApiError::bad_request(error.to_string()),
            ProviderError::Unavailable(_) | ProviderError::Stopped => {
                ApiError::unavailable(error.to_string())
            }
            ProviderError::Store(error) => error.into(),
        }
    }
}

impl From<CrewRunnerError> for ApiError {
    fn from(error: CrewRunnerError) -> ApiError {
        match error {
            CrewRunnerError::Store(error) => error.into(),
            CrewRunnerError::Provider(error) => error.into(),
            CrewRunnerError::Unavailable(message) => ApiError::unavailable(message),
            CrewRunnerError::Refused(_) => {
                ApiError::conflict("This crew is not waiting to be resumed after a restart.")
            }
            conflict @ (CrewRunnerError::AgentBusy(_)
            | CrewRunnerError::QuestionClosed
            | CrewRunnerError::ResumeFirst) => ApiError::conflict(conflict.to_string()),
            failed @ (CrewRunnerError::Folder(_)
            | CrewRunnerError::Follow(_)
            | CrewRunnerError::Git(_)
            | CrewRunnerError::Protocol(_)
            | CrewRunnerError::TurnFailed(_)) => ApiError::internal(&failed),
        }
    }
}

impl From<StartTestsError> for ApiError {
    fn from(error: StartTestsError) -> ApiError {
        match error {
            StartTestsError::Store(error) => error.into(),
            conflict @ (StartTestsError::AlreadyRunning
            | StartTestsError::NoCommand
            | StartTestsError::NoWorkYet) => ApiError::conflict(conflict.to_string()),
        }
    }
}

impl From<SchedulerError> for ApiError {
    fn from(error: SchedulerError) -> ApiError {
        match error {
            SchedulerError::UnknownContinuation(_) => ApiError::new(StatusCode::NOT_FOUND, error),
            SchedulerError::Conflict(_) => ApiError::new(StatusCode::CONFLICT, error),
            SchedulerError::Stopped => ApiError::unavailable(error.to_string()),
            SchedulerError::Store(error) => error.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        json_reply(
            self.status,
            &ErrorBody {
                error: self.message,
            },
        )
    }
}

pub(crate) fn json_reply<T: Serialize>(status: StatusCode, body: &T) -> Response {
    let json = serde_json::to_vec(body).expect("wire types serialize");
    (
        status,
        [(CONTENT_TYPE, "application/json; charset=utf-8")],
        json,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use kratos_protocol::{ApprovalId, ContinuationId, MessageStatus, QuestionId};

    use super::*;

    fn status_of(error: StoreError) -> StatusCode {
        ApiError::from(error).status
    }

    #[test]
    fn a_store_refusal_answers_the_status_of_what_the_caller_got_wrong() {
        let message_id = MessageId::new("message".to_owned());
        let unknown = [
            StoreError::UnknownMessage {
                thread_id: ThreadId::new("thread".to_owned()),
                message_id: message_id.clone(),
            },
            StoreError::UnknownApproval(ApprovalId::new("approval".to_owned())),
            StoreError::UnknownQuestion(QuestionId::new("question".to_owned())),
            StoreError::UnknownContinuation(ContinuationId::new("continuation".to_owned())),
        ];
        for error in unknown {
            let text = error.to_string();
            assert_eq!(status_of(error), StatusCode::NOT_FOUND, "{text}");
        }
        let forbidden_move = StoreError::MessageTransition {
            message_id,
            from: MessageStatus::Submitting,
            to: MessageStatus::Queued,
        };
        assert_eq!(status_of(forbidden_move), StatusCode::CONFLICT);
    }
}
