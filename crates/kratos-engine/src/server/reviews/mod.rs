mod asking;
mod findings;
mod running;
mod watching;

use axum::body::Body;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use kratos_protocol::{
    AfterFinding, AskForReview, ChatReviewChoice, ChatReviews, RequiredText, Review,
    ReviewDecision, ReviewId, ReviewOverview, ReviewResult, ReviewSettings, ReviewStep, ReviewWhen,
    SetChatReviewChoice, SetProjectReviewFile, ThreadEventBody, ThreadId, WorkspaceId,
};
use kratos_store::{Store, StoreError};
use uuid::Uuid;

use super::acting::RequestActor;
use super::json::read_json;
use super::{ApiError, ServerState, ThreadPath, json_reply, path};
use running::{ReviewFile, save_and_send_problems, start_review};

pub(super) use watching::watch;

const FIRST_ROUND: u8 = 1;

pub(super) async fn overview(State(state): State<ServerState>) -> Result<Response, ApiError> {
    let overview = state.store.call(saved_overview).await?;
    Ok(json_reply(StatusCode::OK, &overview))
}

pub(super) async fn set_settings(
    State(state): State<ServerState>,
    body: Body,
) -> Result<Response, ApiError> {
    let settings: ReviewSettings = read_json(body).await?;
    let overview = state
        .store
        .call(move |store| {
            store.set_review_settings(&settings)?;
            saved_overview(store)
        })
        .await?;
    Ok(json_reply(StatusCode::OK, &overview))
}

pub(super) async fn set_project_file(
    State(state): State<ServerState>,
    id: Result<Path<WorkspaceId>, PathRejection>,
    body: Body,
) -> Result<Response, ApiError> {
    let workspace_id = path(id)?;
    let SetProjectReviewFile { file } = read_json(body).await?;
    let overview = state
        .store
        .call(move |store| {
            store.set_project_review_file(&workspace_id, file.as_ref())?;
            saved_overview(store)
        })
        .await?;
    Ok(json_reply(StatusCode::OK, &overview))
}

fn saved_overview(store: &mut Store) -> Result<ReviewOverview, StoreError> {
    let settings = store.review_settings()?;
    let project_files = store.project_review_files()?;
    let has_review_file = settings.file.is_some() || !project_files.is_empty();
    Ok(ReviewOverview {
        instructions: asking::instructions_shown_in_settings(has_review_file),
        settings,
        project_files,
    })
}

pub(super) async fn of_chat(
    State(state): State<ServerState>,
    id: ThreadPath,
) -> Result<Response, ApiError> {
    let chat = path(id)?;
    reviews_reply(&state, chat).await
}

pub(super) async fn set_choice(
    State(state): State<ServerState>,
    id: ThreadPath,
    body: Body,
) -> Result<Response, ApiError> {
    let chat = path(id)?;
    let SetChatReviewChoice { choice } = read_json(body).await?;
    save_choice(&state, &chat, choice).await?;
    reviews_reply(&state, chat).await
}

async fn skips_next_review(state: &ServerState, chat: &ThreadId) -> Result<bool, ApiError> {
    let lookup = chat.clone();
    let (choice, when) = state
        .store
        .call(move |store| {
            let choice = store.chat_review_choice(&lookup)?;
            Ok::<_, StoreError>((choice, store.review_settings()?.when))
        })
        .await?;
    if choice != ChatReviewChoice::SkipNext {
        return Ok(false);
    }
    let is_used_up_now = when == ReviewWhen::Asked;
    if is_used_up_now {
        save_choice(state, chat, ChatReviewChoice::On).await?;
    }
    Ok(true)
}

async fn save_choice(
    state: &ServerState,
    chat: &ThreadId,
    choice: ChatReviewChoice,
) -> Result<(), ApiError> {
    let lookup = chat.clone();
    state
        .store
        .call(move |store| store.set_chat_review_choice(&lookup, choice))
        .await?;
    state
        .hub
        .append(
            chat.clone(),
            ThreadEventBody::ReviewChoiceChanged { choice },
        )
        .await?;
    Ok(())
}

async fn reviews_reply(state: &ServerState, chat: ThreadId) -> Result<Response, ApiError> {
    let reviews = state
        .store
        .call(move |store| {
            store.provider_thread(&chat)?;
            Ok::<_, StoreError>(ChatReviews {
                choice: store.chat_review_choice(&chat)?,
                latest: store.latest_review(&chat)?.map(|(_, review)| review),
            })
        })
        .await?;
    Ok(json_reply(StatusCode::OK, &reviews))
}

pub(super) async fn ask(
    State(state): State<ServerState>,
    actor: RequestActor,
    body: Body,
) -> Result<Response, ApiError> {
    let AskForReview { note, helper } = read_json(body).await?;
    let chat = actor.chat_asking_for_review()?;
    let work_of = helper.unwrap_or_else(|| chat.clone());
    let review = Review {
        id: new_review_id(),
        work_of: work_of.clone(),
        round: FIRST_ROUND,
        note,
        step: ReviewStep::StartsAfterTurn,
    };
    let lookup = chat.clone();
    let refusal = state
        .store
        .call(move |store| why_no_review(store, &lookup, &work_of))
        .await?;
    if let Some(refusal) = refusal {
        return Err(ApiError::conflict(refusal));
    }
    if skips_next_review(&state, &chat).await? {
        return Err(ApiError::conflict("The user skips this one review."));
    }
    save(&state, &chat, review.clone()).await?;
    Ok(json_reply(StatusCode::CREATED, &review))
}

fn is_own_work(store: &Store, chat: &ThreadId, work_of: &ThreadId) -> Result<bool, StoreError> {
    let helper = store.helper_of(work_of)?;
    Ok(work_of == chat || helper.is_some_and(|helper| helper.parent == *chat))
}

fn why_no_review(
    store: &mut Store,
    chat: &ThreadId,
    work_of: &ThreadId,
) -> Result<Option<&'static str>, StoreError> {
    if store.helper_of(chat)?.is_some() {
        return Ok(Some("A helper cannot ask for a review."));
    }
    if !is_own_work(store, chat, work_of)? {
        return Ok(Some(
            "You can only ask for a review of your own work or a helper of yours.",
        ));
    }
    if store.review_settings()?.when == ReviewWhen::Never {
        return Ok(Some(
            "The user has the reviewer off. They can turn it on in Settings, under Helpers.",
        ));
    }
    if store.chat_review_choice(chat)? == ChatReviewChoice::Off {
        return Ok(Some("The user turned reviews off in this chat."));
    }
    let is_reviewing = matches!(
        store.latest_review(chat)?,
        Some((
            _,
            Review {
                step: ReviewStep::Reviewing { .. } | ReviewStep::StartsAfterTurn,
                ..
            }
        ))
    );
    Ok(is_reviewing.then_some("A review is already under way in this chat."))
}

pub(super) async fn decide(
    State(state): State<ServerState>,
    ids: Result<Path<(ThreadId, ReviewId)>, PathRejection>,
    body: Body,
) -> Result<Response, ApiError> {
    let (chat, review_id) = path(ids)?;
    let decision: ReviewDecision = read_json(body).await?;
    let review = latest_review(&state, &chat)
        .await?
        .filter(|review| review.id == review_id)
        .ok_or_else(|| ApiError::conflict("A newer review has replaced this one."))?;
    match decision {
        ReviewDecision::ReviewWithoutFile => {
            start_waiting_review(&state, &chat, review, ReviewFile::LeftOut).await
        }
        ReviewDecision::UseFile { file } => review_with_file(&state, &chat, review, file).await,
        ReviewDecision::FixProblems { picked } => {
            decide_problems(&state, &chat, review, AfterFinding::SentToAgent { picked }).await
        }
        ReviewDecision::LeaveAsIs => {
            decide_problems(&state, &chat, review, AfterFinding::LeftAsIs).await
        }
    }?;
    reviews_reply(&state, chat).await
}

async fn latest_review(state: &ServerState, chat: &ThreadId) -> Result<Option<Review>, ApiError> {
    let lookup = chat.clone();
    let latest = state
        .store
        .call(move |store| store.latest_review(&lookup))
        .await?;
    Ok(latest.map(|(_, review)| review))
}

async fn review_with_file(
    state: &ServerState,
    chat: &ThreadId,
    review: Review,
    file: RequiredText,
) -> Result<(), ApiError> {
    let workspace_id = state.provider_thread(chat).await?.thread.workspace_id;
    state
        .store
        .call(move |store| store.set_project_review_file(&workspace_id, Some(&file)))
        .await?;
    start_waiting_review(state, chat, review, ReviewFile::FromSettings).await
}

async fn start_waiting_review(
    state: &ServerState,
    chat: &ThreadId,
    review: Review,
    file: ReviewFile,
) -> Result<(), ApiError> {
    if !matches!(review.step, ReviewStep::FileMissing { .. }) {
        return Err(ApiError::conflict(
            "This review is not waiting for a review file.",
        ));
    }
    start_review(state, chat, review, file).await
}

async fn decide_problems(
    state: &ServerState,
    chat: &ThreadId,
    review: Review,
    decided: AfterFinding,
) -> Result<(), ApiError> {
    let ReviewStep::Reviewed {
        reviewer,
        result:
            ReviewResult::Found {
                problems,
                next: AfterFinding::UserDecides | AfterFinding::RoundsRanOut,
            },
    } = review.step
    else {
        return Err(ApiError::conflict(
            "This review has no problems left to decide.",
        ));
    };
    if let AfterFinding::SentToAgent { picked } = &decided
        && (picked.is_empty() || picked.iter().any(|at| *at >= problems.len()))
    {
        return Err(ApiError::bad_request(
            "picked: must name problems of this review",
        ));
    }
    let decided = Review {
        step: ReviewStep::Reviewed {
            reviewer,
            result: ReviewResult::Found {
                problems,
                next: decided,
            },
        },
        ..review
    };
    save_and_send_problems(state, chat, decided).await
}

fn new_review_id() -> ReviewId {
    ReviewId::new(Uuid::new_v4().to_string())
}

async fn save(state: &ServerState, chat: &ThreadId, review: Review) -> Result<(), ApiError> {
    state
        .hub
        .write(chat.clone(), move |write| write.save_review(review))
        .await?;
    Ok(())
}
