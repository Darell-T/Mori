use std::io;

use axum::extract::FromRequestParts;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use kratos_protocol::{
    AccessLimit, ApprovalId, AskReason, HelperKind, MessageOrigin, Place, PlaceRequest, Provider,
    QuestionId, RequiredText, ThreadId, ThreadSettings, WorkspaceId,
};
use kratos_store::{ProviderThread, StoreError};

use super::auth::KeyHolder;
use super::{ApiError, ServerState};

pub(super) async fn refuse_agents(request: Request, next: Next) -> Response {
    match request.extensions().get() {
        Some(KeyHolder::Agent(_)) => {
            forbidden("Kratos's tools cannot call this route. Only the user can.").into_response()
        }
        Some(KeyHolder::User) | None => next.run(request).await,
    }
}

pub(super) async fn refuse_crew_roles(
    State(state): State<ServerState>,
    holder: KeyHolder,
    request: Request,
    next: Next,
) -> Response {
    let KeyHolder::Agent(thread_id) = holder else {
        return next.run(request).await;
    };
    match crate::crews::thread_kind(&state.store, &thread_id).await {
        Ok(kind) if kind.is_crew() => {
            forbidden("Crew roles cannot call Kratos's cross-thread tools.").into_response()
        }
        Ok(_) => next.run(request).await,
        Err(error) => ApiError::from(error).into_response(),
    }
}

pub(super) async fn acting_thread(
    state: &ServerState,
    holder: KeyHolder,
) -> Result<ThreadId, ApiError> {
    match holder {
        KeyHolder::Agent(thread_id) => {
            let thread = load_active_acting_thread(state, thread_id).await?;
            Ok(thread.thread.id)
        }
        KeyHolder::User => Err(ApiError::bad_request("Only an agent's key works here")),
    }
}

async fn load_active_acting_thread(
    state: &ServerState,
    thread_id: ThreadId,
) -> Result<ProviderThread, ApiError> {
    let thread = state
        .store
        .call(move |store| store.provider_thread(&thread_id))
        .await
        .map_err(|error| match error {
            StoreError::UnknownThread(_) => {
                ApiError::bad_request("This key's thread: no such thread")
            }
            error => error.into(),
        })?;
    if thread.lifecycle.is_archived() {
        return Err(StoreError::ThreadArchived(thread.thread.id).into());
    }
    Ok(thread)
}

#[derive(Debug)]
pub(super) enum RequestActor {
    User,
    Thread(ActingThread),
}

impl FromRequestParts<ServerState> for RequestActor {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &ServerState,
    ) -> Result<Self, Self::Rejection> {
        let holder = KeyHolder::from_request_parts(parts, state).await?;
        RequestActor::load(state, holder).await
    }
}

#[derive(Debug)]
pub(super) struct ActingThread {
    thread_id: ThreadId,
    workspace_id: WorkspaceId,
    place: Place,
    access: AccessLimit,
}

pub(super) fn place_request(place: &Place, thread_id: &ThreadId) -> Result<PlaceRequest, ApiError> {
    match place {
        Place::ProjectFolder => Ok(PlaceRequest::ProjectFolder),
        Place::Worktree(worktree) => {
            let path = RequiredText::new(&worktree.path).ok_or_else(|| {
                ApiError::internal(&io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("stored worktree path for thread {thread_id} is blank"),
                ))
            })?;
            Ok(PlaceRequest::ExistingWorktree { path })
        }
    }
}

#[derive(Debug)]
pub(super) struct ParentThread {
    pub(super) thread_id: ThreadId,
    pub(super) place: PlaceRequest,
    pub(super) access: AccessLimit,
}

impl RequestActor {
    pub(super) fn parent_of_a_helper(self, kind: HelperKind) -> Result<ParentThread, ApiError> {
        let RequestActor::Thread(acting) = self else {
            return Err(ApiError::bad_request("Only an agent can start a helper."));
        };
        if !HelperKind::STARTED_BY_AGENTS.contains(&kind) {
            return Err(ApiError::bad_request(
                "Ask for a review with request_review instead of starting a reviewer.",
            ));
        }
        if kind == HelperKind::Builder && acting.access.plan_mode {
            return Err(forbidden(
                "You are in plan mode, which changes nothing, so you can start readers but not builders.",
            ));
        }
        Ok(ParentThread {
            place: place_request(&acting.place, &acting.thread_id)?,
            access: acting.access,
            thread_id: acting.thread_id,
        })
    }

    pub(super) fn chat_asking_for_review(self) -> Result<ThreadId, ApiError> {
        match self {
            RequestActor::Thread(acting) => Ok(acting.thread_id),
            RequestActor::User => Err(ApiError::bad_request(
                "Only an agent can ask for a review here.",
            )),
        }
    }

    pub(super) async fn load(
        state: &ServerState,
        holder: KeyHolder,
    ) -> Result<RequestActor, ApiError> {
        let KeyHolder::Agent(thread_id) = holder else {
            return Ok(RequestActor::User);
        };
        let thread = load_active_acting_thread(state, thread_id).await?;
        let access = state
            .agent_of(thread.thread.provider)?
            .access(thread.thread.id.clone())
            .await?;
        Ok(RequestActor::Thread(ActingThread {
            thread_id: thread.thread.id,
            workspace_id: thread.thread.workspace_id,
            place: thread.place,
            access,
        }))
    }

    pub(super) fn access_when_reading_itself(&self, thread_id: &ThreadId) -> Option<AccessLimit> {
        match self {
            RequestActor::User => None,
            RequestActor::Thread(acting) if acting.thread_id == *thread_id => Some(acting.access),
            RequestActor::Thread(_) => None,
        }
    }

    pub(super) fn authorize_thread_creation(
        self,
        workspace_id: &WorkspaceId,
        settings: &ThreadSettings,
        requested_place: Option<PlaceRequest>,
    ) -> Result<PlaceRequest, ApiError> {
        match self {
            RequestActor::User => Ok(requested_place.unwrap_or_default()),
            RequestActor::Thread(acting) => {
                acting.require_workspace_access(workspace_id)?;
                acting.require_creation_access(settings)?;
                acting.resolve_creation_place(workspace_id, requested_place)
            }
        }
    }

    pub(super) fn authorize_target_thread(
        &self,
        target_thread: &ProviderThread,
    ) -> Result<MessageOrigin, ApiError> {
        let origin = match self {
            RequestActor::User => MessageOrigin::User,
            RequestActor::Thread(acting) => {
                acting.require_other_thread(&target_thread.thread.id)?;
                acting.require_workspace_access(&target_thread.thread.workspace_id)?;
                acting.message_origin()
            }
        };
        if target_thread.lifecycle.is_archived() {
            return Err(StoreError::ThreadArchived(target_thread.thread.id.clone()).into());
        }
        Ok(origin)
    }

    pub(super) async fn authorize_approval_decision(
        self,
        state: &ServerState,
        approval_id: &ApprovalId,
    ) -> Result<Provider, ApiError> {
        if let RequestActor::Thread(acting) = &self {
            acting.require_full_access_for_approval()?;
        }
        let lookup = approval_id.clone();
        let stored = state
            .store
            .call(move |store| store.approval(&lookup))
            .await?
            .ok_or_else(|| StoreError::UnknownApproval(approval_id.clone()))?;
        if let RequestActor::Thread(acting) = &self {
            acting.require_other_thread(&stored.thread_id)?;
            require_no_tool_rule(state, &stored.thread_id, approval_id).await?;
        }
        let target_thread = state.active_provider_thread(&stored.thread_id).await?;
        Ok(target_thread.thread.provider)
    }

    pub(super) async fn authorize_question_answer(
        self,
        state: &ServerState,
        question_id: &QuestionId,
    ) -> Result<QuestionToAnswer, ApiError> {
        let lookup = question_id.clone();
        let stored = state
            .store
            .call(move |store| store.question(&lookup))
            .await?
            .ok_or_else(|| StoreError::UnknownQuestion(question_id.clone()))?;
        let access_limit = match &self {
            RequestActor::User => None,
            RequestActor::Thread(acting) => Some(acting.access),
        };
        let target_thread = state.provider_thread(&stored.thread_id).await?;
        self.authorize_target_thread(&target_thread)?;
        Ok(QuestionToAnswer {
            thread_id: stored.thread_id,
            provider: target_thread.thread.provider,
            access_limit,
        })
    }
}

pub(super) struct QuestionToAnswer {
    pub(super) thread_id: ThreadId,
    pub(super) provider: Provider,
    pub(super) access_limit: Option<AccessLimit>,
}

impl ActingThread {
    pub(super) fn thread_id(&self) -> &ThreadId {
        &self.thread_id
    }

    fn require_other_thread(&self, target_thread_id: &ThreadId) -> Result<(), ApiError> {
        if self.thread_id == *target_thread_id {
            return Err(forbidden(
                "That is your own thread. Kratos's tools act on other threads.",
            ));
        }
        Ok(())
    }

    fn require_workspace_access(&self, workspace_id: &WorkspaceId) -> Result<(), ApiError> {
        if self.access != AccessLimit::FULL && self.workspace_id != *workspace_id {
            return Err(forbidden(
                "Below Yolo, Kratos's tools act only on threads in your own workspace. Ask the user to act in another one.",
            ));
        }
        Ok(())
    }

    fn require_creation_access(&self, settings: &ThreadSettings) -> Result<(), ApiError> {
        if !self.access.covers(settings.access()) {
            return Err(forbidden(
                "A thread cannot create a thread with more permission than its own.",
            ));
        }
        Ok(())
    }

    fn resolve_creation_place(
        &self,
        workspace_id: &WorkspaceId,
        requested_place: Option<PlaceRequest>,
    ) -> Result<PlaceRequest, ApiError> {
        if self.workspace_id != *workspace_id {
            return Ok(requested_place.unwrap_or_default());
        }
        let own_place = place_request(&self.place, &self.thread_id)?;
        match requested_place {
            None => Ok(own_place),
            Some(requested) if requested == own_place || self.access == AccessLimit::FULL => {
                Ok(requested)
            }
            Some(_) => Err(forbidden(
                "Below Yolo, a thread Kratos's tools start works where your own thread works. Ask the user to start it elsewhere.",
            )),
        }
    }

    fn require_full_access_for_approval(&self) -> Result<(), ApiError> {
        if self.access != AccessLimit::FULL {
            return Err(forbidden(
                "Only a Yolo thread may decide another thread's approval. Ask the user instead.",
            ));
        }
        Ok(())
    }

    fn message_origin(&self) -> MessageOrigin {
        MessageOrigin::Thread {
            thread_id: self.thread_id.clone(),
            limit: self.access,
        }
    }
}

pub(super) fn forbidden(message: &str) -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, message)
}

async fn require_no_tool_rule(
    state: &ServerState,
    thread_id: &ThreadId,
    approval_id: &ApprovalId,
) -> Result<(), ApiError> {
    let lookup = thread_id.clone();
    let waiting = state
        .store
        .call(move |store| store.waiting_approvals(&lookup))
        .await?;
    let is_for_the_user = waiting.iter().any(|approval| {
        approval.id == *approval_id && matches!(approval.why, AskReason::ToolRule { .. })
    });
    if is_for_the_user {
        return Err(forbidden(
            "The user set a rule to be asked about this tool, so only the user can answer.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use kratos_protocol::{
        Ownership, Permission, Place, PlaceRequest, Thread, ThreadId, ThreadSettings, Timestamp,
        WorkspaceId, Worktree, WorktreeId,
    };
    use kratos_store::{ActiveThreadState, ThreadLifecycle};

    use super::*;

    fn acting_thread(
        workspace: &str,
        place: Place,
        permission: Permission,
        plan_mode: bool,
    ) -> ActingThread {
        ActingThread {
            thread_id: ThreadId::new("thread-a".to_owned()),
            workspace_id: WorkspaceId::new(workspace.to_owned()),
            place,
            access: AccessLimit {
                permission,
                plan_mode,
            },
        }
    }

    fn provider_thread(id: &str, workspace: &str, lifecycle: ThreadLifecycle) -> ProviderThread {
        let now = Timestamp::now().unwrap();
        ProviderThread {
            thread: Thread {
                id: ThreadId::new(id.to_owned()),
                workspace_id: WorkspaceId::new(workspace.to_owned()),
                title: "test".to_owned(),
                provider: Provider::Codex,
                created_at: now.clone(),
                updated_at: now,
            },
            folder: "/tmp/repo".to_owned(),
            place: Place::ProjectFolder,
            lifecycle,
            settings: ThreadSettings::default(),
            native_id: None,
            ended_sessions: 0,
        }
    }

    #[test]
    fn thread_creation_refuses_another_workspace_below_full_access() {
        let acting = acting_thread(
            "workspace-a",
            Place::ProjectFolder,
            Permission::AskMe,
            false,
        );
        let other = WorkspaceId::new("workspace-b".to_owned());

        let authorized = RequestActor::Thread(acting).authorize_thread_creation(
            &other,
            &ThreadSettings::default(),
            Some(PlaceRequest::NewWorktree),
        );
        assert_eq!(
            authorized
                .expect_err("authorize_thread_creation must refuse cross-workspace below Yolo")
                .status,
            StatusCode::FORBIDDEN
        );
    }

    #[test]
    fn blank_stored_worktree_path_returns_internal_error_instead_of_panicking() {
        let acting = acting_thread(
            "workspace-a",
            Place::Worktree(Worktree {
                id: WorktreeId::new("wt-1".to_owned()),
                path: "   ".to_owned(),
                branch: Some("kratos/wt-1".to_owned()),
                base: Some("deadbeef".to_owned()),
                ownership: Ownership::CreatedByKratos,
            }),
            Permission::AskMe,
            false,
        );

        let result = RequestActor::Thread(acting).authorize_thread_creation(
            &WorkspaceId::new("workspace-a".to_owned()),
            &ThreadSettings::default(),
            None,
        );
        assert_eq!(
            result
                .expect_err("blank stored worktree path must return 500, not panic")
                .status,
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[test]
    fn authorize_target_thread_checks_self_workspace_and_archived() {
        let active = || ThreadLifecycle::Active(ActiveThreadState::default());

        let self_refused = RequestActor::Thread(acting_thread(
            "workspace-a",
            Place::ProjectFolder,
            Permission::FullAccess,
            false,
        ))
        .authorize_target_thread(&provider_thread("thread-a", "workspace-a", active()));
        assert_eq!(
            self_refused.expect_err("self target").status,
            StatusCode::FORBIDDEN
        );

        let cross_workspace = RequestActor::Thread(acting_thread(
            "workspace-a",
            Place::ProjectFolder,
            Permission::ApproveForMe,
            false,
        ))
        .authorize_target_thread(&provider_thread("thread-b", "workspace-b", active()));
        assert_eq!(
            cross_workspace.expect_err("cross workspace").status,
            StatusCode::FORBIDDEN
        );

        let archived_target = RequestActor::User.authorize_target_thread(&provider_thread(
            "thread-b",
            "workspace-a",
            ThreadLifecycle::Archived {
                archived_at: Timestamp::now().unwrap(),
            },
        ));
        assert_eq!(
            archived_target.expect_err("archived target").status,
            StatusCode::CONFLICT
        );

        let origin = RequestActor::Thread(acting_thread(
            "workspace-a",
            Place::ProjectFolder,
            Permission::ApproveForMe,
            false,
        ))
        .authorize_target_thread(&provider_thread("thread-b", "workspace-a", active()))
        .expect("same-workspace peer is authorized");
        assert_eq!(
            origin,
            MessageOrigin::Thread {
                thread_id: ThreadId::new("thread-a".to_owned()),
                limit: AccessLimit {
                    permission: Permission::ApproveForMe,
                    plan_mode: false,
                },
            }
        );
    }
}
