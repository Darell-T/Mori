use kratos_protocol::{
    AfterFinding, AfterReview, ChatReviewChoice, HelperEnd, HelperId, HelperKind, MessageOrigin,
    Review, ReviewResult, ReviewStep, ReviewWhen, Seq, ThreadEventBody, ThreadId, TurnOutcome,
};
use kratos_store::{Store, StoreError, TaskToReview};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::findings::{Findings, read_findings};
use super::running::{ReviewFile, save_and_send_problems, settle_task, start_review};
use super::{ApiError, FIRST_ROUND, ServerState, new_review_id, save, save_choice};
use crate::work_proof::FinishedWork;

#[must_use = "watching stops when this is dropped"]
pub(in crate::server) fn watch(
    state: ServerState,
    mut finished: mpsc::UnboundedReceiver<FinishedWork>,
) -> JoinSet<()> {
    let mut events = state.hub.listen_to_every_thread();
    let mut watching = JoinSet::new();
    watching.spawn(async move {
        let mut handling = JoinSet::new();
        loop {
            while handling.try_join_next().is_some() {}
            tokio::select! {
                Some(work) = finished.recv() => {
                    let state = state.clone();
                    handling.spawn(async move {
                        let chat = work.thread_id.clone();
                        complain(&chat, work_finished(&state, work).await);
                    });
                }
                Some(event) = events.recv() => match event.event {
                    ThreadEventBody::HelperEnded { helper_id, end } => {
                        let (state, chat) = (state.clone(), event.thread_id);
                        handling.spawn(async move {
                            complain(&chat, helper_ended(&state, &chat, &helper_id, end).await);
                        });
                    }
                    ThreadEventBody::TurnCompleted {
                        outcome: TurnOutcome::Interrupted | TurnOutcome::Failed { .. },
                        ..
                    } => {
                        let (state, chat) = (state.clone(), event.thread_id);
                        handling.spawn(async move {
                            complain(&chat, drop_waiting_review(&state, &chat).await);
                        });
                    }
                    _ => {}
                },
                else => break,
            }
        }
    });
    watching
}

fn complain(chat: &ThreadId, done: Result<(), ApiError>) {
    if let Err(error) = done {
        eprintln!(
            "Kratos could not go on with the review of thread {chat}: {}",
            error.message()
        );
    }
}

async fn work_finished(state: &ServerState, work: FinishedWork) -> Result<(), ApiError> {
    let chat = work.thread_id.clone();
    let recorded = work.clone();
    state
        .store
        .call(move |store| record_work(store, &recorded))
        .await?;
    state.test_runs.wait_until_none_runs(&chat).await;
    let next = state
        .store
        .call(move |store| next_review(store, &work))
        .await?;
    match next {
        NextReview::Starts(review) => {
            start_review(state, &chat, review, ReviewFile::FromSettings).await
        }
        NextReview::IsSkipped => {
            settle_task(state, &chat).await?;
            save_choice(state, &chat, ChatReviewChoice::On).await
        }
        NextReview::IsTurnedOff => settle_task(state, &chat).await,
        NextReview::NotNeeded => Ok(()),
    }
}

enum NextReview {
    Starts(Review),
    IsSkipped,
    IsTurnedOff,
    NotNeeded,
}

fn record_work(store: &mut Store, work: &FinishedWork) -> Result<(), StoreError> {
    if work.files.is_empty() {
        return Ok(());
    }
    let chat = &work.thread_id;
    let previous = store.task_to_review(chat)?;
    let last_change = match &previous {
        Some(task) => store.end_of_turn(chat, &task.last_turn)?,
        None => Seq::BEFORE_FIRST,
    };
    let goes_on =
        fixes_a_review(store, work)? || !store.user_message_began_work_after(chat, last_change)?;
    let task = match previous {
        Some(task) if goes_on => TaskToReview {
            last_turn: work.turn_id.clone(),
            ..task
        },
        _ => TaskToReview {
            asked_after: last_change,
            last_turn: work.turn_id.clone(),
            turn_reviewed_or_skipped: None,
            tree_before: work.snapshots.clone().map(|taken| taken.before.into_tree()),
        },
    };
    store.set_task_to_review(chat, &task)
}

async fn drop_waiting_review(state: &ServerState, chat: &ThreadId) -> Result<(), ApiError> {
    let lookup = chat.clone();
    let latest = state
        .store
        .call(move |store| store.latest_review(&lookup))
        .await?;
    match latest {
        Some((_, review)) if review.step == ReviewStep::StartsAfterTurn => {
            let step = ReviewStep::CouldNotStart {
                why: "The work it waited for was stopped".to_owned(),
            };
            save(state, chat, Review { step, ..review }).await
        }
        _ => Ok(()),
    }
}

fn fixes_a_review(store: &Store, work: &FinishedWork) -> Result<bool, StoreError> {
    let origins = store.origins_of_turn(&work.thread_id, &work.turn_id)?;
    let has_review = origins
        .iter()
        .any(|origin| matches!(origin, MessageOrigin::Review { .. }));
    Ok(has_review && !origins.contains(&MessageOrigin::User))
}

fn next_review(store: &mut Store, work: &FinishedWork) -> Result<NextReview, StoreError> {
    let latest = store.latest_review(&work.thread_id)?;
    match latest {
        Some((_, asked)) if asked.step == ReviewStep::StartsAfterTurn => {
            Ok(NextReview::Starts(asked))
        }
        latest if is_ready(store, work)? => automatic_review(store, work, latest),
        _ => Ok(NextReview::NotNeeded),
    }
}

fn automatic_review(
    store: &mut Store,
    work: &FinishedWork,
    latest: Option<(Seq, Review)>,
) -> Result<NextReview, StoreError> {
    match latest {
        Some((at, last))
            if is_being_fixed(&last) && !store.user_wrote_after(&work.thread_id, at)? =>
        {
            next_round(store, &work.thread_id, last)
        }
        _ if has_unreviewed_change(store, work)? => first_round(store, &work.thread_id),
        _ => Ok(NextReview::NotNeeded),
    }
}

fn is_being_fixed(review: &Review) -> bool {
    matches!(
        review.step,
        ReviewStep::Reviewed {
            result: ReviewResult::Found {
                next: AfterFinding::AgentFixes,
                ..
            },
            ..
        }
    )
}

fn next_round(store: &Store, chat: &ThreadId, last: Review) -> Result<NextReview, StoreError> {
    let was_worked_on = store
        .task_to_review(&last.work_of)?
        .is_some_and(|task| task.turn_reviewed_or_skipped.as_ref() != Some(&task.last_turn));
    if !was_worked_on || has_reviews_off(store, chat)? {
        return Ok(NextReview::NotNeeded);
    }
    Ok(NextReview::Starts(Review {
        id: new_review_id(),
        round: last.round + 1,
        step: ReviewStep::StartsAfterTurn,
        ..last
    }))
}

fn has_reviews_off(store: &Store, chat: &ThreadId) -> Result<bool, StoreError> {
    Ok(store.review_settings()?.when == ReviewWhen::Never
        || store.chat_review_choice(chat)? == ChatReviewChoice::Off)
}

fn first_round(store: &Store, chat: &ThreadId) -> Result<NextReview, StoreError> {
    if store.review_settings()?.when != ReviewWhen::FilesChanged {
        return Ok(NextReview::IsTurnedOff);
    }
    Ok(match store.chat_review_choice(chat)? {
        ChatReviewChoice::On => NextReview::Starts(Review {
            id: new_review_id(),
            work_of: chat.clone(),
            round: FIRST_ROUND,
            note: None,
            step: ReviewStep::StartsAfterTurn,
        }),
        ChatReviewChoice::SkipNext => NextReview::IsSkipped,
        ChatReviewChoice::Off => NextReview::IsTurnedOff,
    })
}

fn is_ready(store: &Store, work: &FinishedWork) -> Result<bool, StoreError> {
    let chat = &work.thread_id;
    let is_newest_work = store.latest_completed_turn(chat)?.as_ref() == Some(&work.turn_id);
    Ok(is_newest_work && is_users_own_chat(store, chat)? && has_nothing_to_do(store, chat)?)
}

fn is_users_own_chat(store: &Store, chat: &ThreadId) -> Result<bool, StoreError> {
    Ok(store.helper_of(chat)?.is_none() && store.crew_member_by_thread(chat)?.is_none())
}

fn has_nothing_to_do(store: &Store, chat: &ThreadId) -> Result<bool, StoreError> {
    let lifecycle = store.provider_thread(chat)?.lifecycle;
    Ok(lifecycle.running_turn().is_none()
        && store.pending_messages(chat)?.is_empty()
        && !waits_for_helpers(store, chat)?)
}

fn waits_for_helpers(store: &Store, chat: &ThreadId) -> Result<bool, StoreError> {
    for helper in store.unfinished_helper_threads_of(chat)? {
        let role = store.helper_of(&helper)?;
        if role.is_some_and(|role| HelperKind::STARTED_BY_AGENTS.contains(&role.kind)) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn has_unreviewed_change(store: &Store, work: &FinishedWork) -> Result<bool, StoreError> {
    let Some(task) = store.task_to_review(&work.thread_id)? else {
        return Ok(false);
    };
    if task.turn_reviewed_or_skipped.is_some() {
        return Ok(false);
    }
    let tree_at_end = work.snapshots.clone().map(|taken| taken.at_end.into_tree());
    Ok(match tree_at_end {
        Some(tree) => task.tree_before.as_ref() != Some(&tree),
        None => !work.files.is_empty(),
    })
}

async fn helper_ended(
    state: &ServerState,
    chat: &ThreadId,
    helper_id: &HelperId,
    end: HelperEnd,
) -> Result<(), ApiError> {
    let (lookup, helper) = (chat.clone(), helper_id.as_str().to_owned());
    let reviewed = state
        .store
        .call(move |store| {
            let Some((at, review)) = store.latest_review(&lookup)? else {
                return Ok::<_, StoreError>(None);
            };
            let ReviewStep::Reviewing { reviewer } = &review.step else {
                return Ok(None);
            };
            if reviewer.as_str() != helper {
                return Ok(None);
            }
            let last_words = last_words_of(store, reviewer)?;
            let next = after_finding(store, &lookup, at, review.round)?;
            let step = ReviewStep::Reviewed {
                reviewer: reviewer.clone(),
                result: result_of(end, last_words.as_deref(), next),
            };
            Ok(Some(Review { step, ..review }))
        })
        .await?;
    match reviewed {
        Some(review) => save_and_send_problems(state, chat, review).await,
        None => Ok(()),
    }
}

fn last_words_of(store: &Store, reviewer: &ThreadId) -> Result<Option<String>, StoreError> {
    match store.latest_completed_turn(reviewer)? {
        Some(turn_id) => store.last_words_of_turn(reviewer, &turn_id),
        None => Ok(None),
    }
}

fn after_finding(
    store: &Store,
    chat: &ThreadId,
    review_started: Seq,
    round: u8,
) -> Result<AfterFinding, StoreError> {
    let settings = store.review_settings()?;
    if settings.after == AfterReview::ShowFirst
        || has_reviews_off(store, chat)?
        || store.user_wrote_after(chat, review_started)?
    {
        return Ok(AfterFinding::UserDecides);
    }
    Ok(if round < settings.most_rounds.get() {
        AfterFinding::AgentFixes
    } else {
        AfterFinding::RoundsRanOut
    })
}

fn result_of(end: HelperEnd, last_words: Option<&str>, next: AfterFinding) -> ReviewResult {
    match end {
        HelperEnd::Stopped => ReviewResult::Stopped,
        HelperEnd::Failed { why } => ReviewResult::Failed { why },
        HelperEnd::Done => match read_findings(last_words.unwrap_or_default()) {
            Findings::Nothing => ReviewResult::NothingFound,
            Findings::Problems(problems) => ReviewResult::Found { problems, next },
            Findings::Unreadable => ReviewResult::Failed {
                why: "It ended without saying if something needs fixing".to_owned(),
            },
        },
    }
}
