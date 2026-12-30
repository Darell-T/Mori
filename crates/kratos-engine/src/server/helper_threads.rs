use std::path::Path as FilePath;
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use kratos_protocol::{
    ChosenModel, ClaimHelperDeliveries, ClaimHelperDeliveriesReply, CreateThread, HelperKind,
    HelperModel, HelperOf, MessageId, MessageInput, MessageOrigin, Permission, PlaceRequest,
    Provider, ProviderModels, ProviderOffer, RequiredText, Seq, SetCodeWriter, SetHelperModel,
    StartHelper, ThreadId, ThreadSettings,
};
use kratos_store::{NewPlace, NewThread, ProviderThread};
use uuid::Uuid;

use super::acting::{ParentThread, RequestActor, place_request};
use super::giving_work::ChatGivingWork;
use super::json::read_json;
use super::threads::details;
use super::{ApiError, ServerState, json_reply};
use crate::helper_threads::{HelperThreads, WorkGiver};

const MODELS_WAIT: Duration = Duration::from_secs(20);

const READER_RULES: &str = "[You are a Mori reader. Investigate only the assigned question. Change nothing, present no plan and start no helpers. Give the parent concrete findings in your final reply with repo-relative path/to/file:line references where applicable.]";

const BUILDER_RULES: &str = "[You are a Mori builder in an isolated worktree. Your starting commit may include the user's unfinished work. Never amend it or reset past it. Edit only your assigned scope and start no helpers. After your last edit run targeted checks directly, without piping tests through head or tail. Run the full suite only if asked. Unless forbidden, make a new commit of your changes on this branch only. Never push. If you cannot commit, leave changes in place and say so. Report changes, exact checks, results and remaining work to the parent in your final reply.]";

pub(super) async fn set_code_writer(
    State(state): State<ServerState>,
    body: Body,
) -> Result<Response, ApiError> {
    let request: SetCodeWriter = read_json(body).await?;
    let models = state
        .store
        .call(move |store| store.set_code_writer(request.code_writer))
        .await?;
    Ok(json_reply(StatusCode::OK, &models))
}

pub(super) async fn models_for_helpers(
    State(state): State<ServerState>,
) -> Result<Response, ApiError> {
    let models = state.store.call(|store| store.helper_models()).await?;
    Ok(json_reply(StatusCode::OK, &models))
}

pub(super) async fn set_model(
    State(state): State<ServerState>,
    body: Body,
) -> Result<Response, ApiError> {
    let request: SetHelperModel = read_json(body).await?;
    if let HelperModel::Chosen(chosen) = &request.model {
        state.agent_of(chosen.provider)?;
    }
    let models = state
        .store
        .call(move |store| store.set_helper_model(&request))
        .await?;
    Ok(json_reply(StatusCode::OK, &models))
}

pub(super) async fn offered_models(State(state): State<ServerState>) -> Response {
    let [codex, claude, antigravity] = Provider::ALL.map(|provider| offer_of(&state, provider));
    let (codex, claude, antigravity) = tokio::join!(codex, claude, antigravity);
    json_reply(StatusCode::OK, &[codex, claude, antigravity])
}

async fn offer_of(state: &ServerState, provider: Provider) -> ProviderOffer {
    let models = match state.providers.agent(provider) {
        Err(reason) => ProviderModels::Unavailable { reason },
        Ok(agent) => match tokio::time::timeout(MODELS_WAIT, agent.models()).await {
            Ok(Ok(models)) => ProviderModels::Listed { models },
            Ok(Err(error)) => ProviderModels::Unavailable {
                reason: error.to_string(),
            },
            Err(_) => ProviderModels::Unavailable {
                reason: "It took too long to list its models".to_owned(),
            },
        },
    };
    ProviderOffer { provider, models }
}

pub(super) async fn claim_deliveries(
    State(state): State<ServerState>,
    actor: RequestActor,
    body: Body,
) -> Result<Response, ApiError> {
    let RequestActor::Thread(acting) = actor else {
        return Err(ApiError::forbidden());
    };
    let ClaimHelperDeliveries { claims } = read_json(body).await?;
    let parent = acting.thread_id().clone();
    let helpers: Vec<ThreadId> = claims.iter().map(|claim| claim.helper.clone()).collect();
    let roles = state
        .store
        .call(move |store| {
            helpers
                .iter()
                .map(|helper| store.helper_of(helper))
                .collect::<Result<Vec<_>, _>>()
        })
        .await?;
    let owns_all = roles
        .iter()
        .all(|role| role.as_ref().is_some_and(|role| role.parent == parent));
    if !owns_all {
        return Err(ApiError::forbidden());
    }
    let outcomes = state
        .hub
        .write(parent, move |write| {
            write.claim_helper_deliveries_for_wait(&claims)
        })
        .await?
        .value;
    Ok(json_reply(
        StatusCode::OK,
        &ClaimHelperDeliveriesReply { outcomes },
    ))
}

pub(super) async fn start(
    State(state): State<ServerState>,
    actor: RequestActor,
    body: Body,
) -> Result<Response, ApiError> {
    let request: StartHelper = read_json(body).await?;
    let acting = actor.parent_of_a_helper(request.kind)?;
    let giving = ChatGivingWork::by(&state, &acting.thread_id)?;
    let parent = state.active_provider_thread(&acting.thread_id).await?;
    let chosen = chosen_model(&state, &request, &parent).await?;
    let settings = settings_of_helper(&chosen, request.kind, acting.access.permission);
    refuse_unusable(&state, chosen.provider, settings.clone()).await?;
    let create = CreateThread {
        workspace_id: parent.thread.workspace_id.clone(),
        title: request.name.clone(),
        provider: chosen.provider,
        settings: Some(settings),
        place: None,
    };
    let role = HelperOf {
        parent: acting.thread_id.clone(),
        kind: request.kind,
    };
    let helper = create_helper(&state, &parent, &acting.place, create, role, &giving).await?;
    give_first_task(&state, &helper, acting, &request).await?;
    giving.take_back_if_stopped_since(&state, &helper).await?;
    details(&state, helper, None).await
}

async fn refuse_unusable(
    state: &ServerState,
    provider: Provider,
    settings: ThreadSettings,
) -> Result<(), ApiError> {
    Ok(state.agent_of(provider)?.check_settings(settings).await?)
}

async fn give_first_task(
    state: &ServerState,
    helper: &ThreadId,
    acting: ParentThread,
    request: &StartHelper,
) -> Result<(), ApiError> {
    let origin = MessageOrigin::Thread {
        thread_id: acting.thread_id.clone(),
        limit: acting.access,
    };
    let input = vec![MessageInput::Text {
        text: opening(request),
    }];
    let message_id = MessageId::new(Uuid::new_v4().to_string());
    state
        .agent(helper)
        .await?
        .send(helper.clone(), message_id, input, origin)
        .await?;
    let giver = WorkGiver::Agent {
        thread_id: acting.thread_id,
        asked: request.task.as_str().to_owned(),
    };
    Ok(helper_threads(state)
        .follow_if_helper_works(helper, Seq::BEFORE_FIRST, giver)
        .await?)
}

async fn chosen_model(
    state: &ServerState,
    request: &StartHelper,
    parent: &ProviderThread,
) -> Result<ChosenModel, ApiError> {
    let lookup = parent.thread.id.clone();
    let (own_role, saved) = state
        .store
        .call(move |store| Ok::<_, ApiError>((store.helper_of(&lookup)?, store.helper_models()?)))
        .await?;
    if own_role.is_some() {
        return Err(ApiError::conflict("A helper cannot start other helpers."));
    }
    Ok(chosen_for(request, saved.of(request.kind), parent))
}

fn settings_of_helper(
    chosen: &ChosenModel,
    kind: HelperKind,
    permission: Permission,
) -> ThreadSettings {
    settings_with(
        chosen,
        ThreadSettings {
            permission,
            plan_mode: kind.only_reads(),
            ..ThreadSettings::default()
        },
    )
}

fn opening(request: &StartHelper) -> RequiredText {
    let rules = match request.kind {
        HelperKind::Reader | HelperKind::Reviewer | HelperKind::Advisor => READER_RULES,
        HelperKind::Builder => BUILDER_RULES,
    };
    RequiredText::new(&format!("{rules}\n\n{}", request.task.as_str()))
        .expect("the rules are not blank")
}

pub(super) fn saved_model(saved: &HelperModel, parent: &ProviderThread) -> ChosenModel {
    match saved {
        HelperModel::Chosen(chosen) => chosen.clone(),
        HelperModel::SameAsChat => ChosenModel {
            provider: parent.thread.provider,
            model: parent.settings.model.clone(),
            effort: parent.settings.effort,
        },
    }
}

fn chosen_for(request: &StartHelper, saved: &HelperModel, parent: &ProviderThread) -> ChosenModel {
    let mut chosen = saved_model(saved, parent);
    if let Some(provider) = request.provider
        && provider != chosen.provider
    {
        chosen = ChosenModel {
            provider,
            model: None,
            effort: None,
        };
    }
    if let Some(model) = &request.model
        && chosen.model.as_ref() != Some(model)
    {
        chosen.model = Some(model.clone());
        chosen.effort = None;
    }
    if request.effort.is_some() {
        chosen.effort = request.effort;
    }
    chosen
}

fn settings_with(chosen: &ChosenModel, settings: ThreadSettings) -> ThreadSettings {
    ThreadSettings {
        model: chosen.model.clone(),
        effort: chosen.effort,
        ..settings
    }
}

pub(super) async fn create_read_only_helper(
    state: &ServerState,
    parent: &ProviderThread,
    worker: &ProviderThread,
    kind: HelperKind,
    name: RequiredText,
    giving: &ChatGivingWork,
) -> Result<ThreadId, ApiError> {
    let saved = state.store.call(|store| store.helper_models()).await?;
    let chosen = saved_model(saved.of(kind), parent);
    let settings = settings_of_helper(&chosen, kind, parent.settings.permission);
    refuse_unusable(state, chosen.provider, settings.clone()).await?;
    let create = CreateThread {
        workspace_id: parent.thread.workspace_id.clone(),
        title: name,
        provider: chosen.provider,
        settings: Some(settings),
        place: None,
    };
    let role = HelperOf {
        parent: parent.thread.id.clone(),
        kind,
    };
    let place = place_request(&worker.place, &worker.thread.id)?;
    create_helper(state, parent, &place, create, role, giving).await
}

async fn create_helper(
    state: &ServerState,
    parent: &ProviderThread,
    parent_place: &PlaceRequest,
    request: CreateThread,
    role: HelperOf,
    giving: &ChatGivingWork,
) -> Result<ThreadId, ApiError> {
    let workspace_id = request.workspace_id.clone();
    let workspace = state
        .store
        .call(move |store| store.workspace(&workspace_id))
        .await?;
    let project = FilePath::new(&workspace.path);
    let title = request.title.as_str();
    let place = match role.kind {
        HelperKind::Reader | HelperKind::Reviewer | HelperKind::Advisor => {
            state
                .worktrees
                .prepare(&state.store, project, parent_place, title)
                .await?
        }
        HelperKind::Builder => {
            state
                .worktrees
                .prepare_copy_of(&state.store, project, FilePath::new(&parent.folder), title)
                .await?
        }
    };
    let made = match &place {
        NewPlace::Created(id) => Some(id.clone()),
        NewPlace::ProjectFolder { .. } | NewPlace::Borrowed(_) => None,
    };
    let inserted = match giving.refuse_if_stopped_since(state) {
        Ok(()) => state
            .store
            .call(move |store| store.insert_thread(&NewThread::HelperOf(&role), &request, &place))
            .await
            .map_err(ApiError::from),
        Err(stopped) => Err(stopped),
    };
    match (inserted, made) {
        (Ok(thread), _) => Ok(thread.id),
        (Err(error), Some(unused)) => {
            state.worktrees.clean_up_unused(&state.store, unused).await;
            Err(error)
        }
        (Err(error), None) => Err(error),
    }
}

pub(super) async fn refuse_changes_from_reader(
    state: &ServerState,
    thread_id: &ThreadId,
    settings: &ThreadSettings,
) -> Result<(), ApiError> {
    if settings.plan_mode {
        return Ok(());
    }
    let lookup = thread_id.clone();
    match state
        .store
        .call(move |store| store.helper_of(&lookup))
        .await?
    {
        Some(helper) if helper.kind.only_reads() => Err(ApiError::conflict(
            "A reader, reviewer or advisor only reads.",
        )),
        Some(_) | None => Ok(()),
    }
}

pub(super) fn helper_threads(state: &ServerState) -> HelperThreads {
    HelperThreads {
        hub: state.hub.clone(),
        store: state.store.clone(),
        providers: state.providers.clone(),
        usage: state.usage.clone(),
        worktrees: state.worktrees.clone(),
    }
}

#[test]
fn helper_openings_preserve_the_entire_task_after_the_note() {
    let task = "[check this]\n\nfirst\n[second]\n\nlast";
    for kind in HelperKind::STARTED_BY_AGENTS {
        let request: StartHelper = serde_json::from_value(serde_json::json!({
            "kind": kind, "name": "test", "task": task,
        }))
        .expect("valid helper");
        assert_eq!(
            kratos_protocol::after_note(opening(&request).as_str()),
            task
        );
    }
}
