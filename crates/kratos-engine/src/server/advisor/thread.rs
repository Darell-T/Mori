use std::time::Duration;

use futures_util::StreamExt as _;
use kratos_protocol::{
    ChosenModel, HelperKind, MessageOrigin, PauseReason, RequiredText, Seq, ThreadEventBody,
    ThreadId, Timestamp, TurnId, TurnOutcome,
};
use kratos_store::StoreError;

use super::super::giving_work::ChatGivingWork;
use super::super::helper_threads::{create_read_only_helper, helper_threads, saved_model};
use super::super::{ApiError, ServerState};
use super::sending::send;

const ADVISOR_NAME: &str = "Advisor";
const LONGEST_LOOK: Duration = Duration::from_mins(5);

pub(super) struct AdvisorThread {
    pub(super) id: ThreadId,
    pub(super) has_read_until: Seq,
    model: ChosenModel,
}

pub(super) enum Reply {
    Said(String),
    Stopped,
    CannotWatch {
        why: String,
        until: Option<Timestamp>,
    },
}

enum LookEnd {
    TurnEnded {
        turn_id: TurnId,
        outcome: TurnOutcome,
    },
    Paused(PauseReason),
    Archived,
}

pub(super) async fn is_still_right(
    state: &ServerState,
    watched: &ThreadId,
    advisor: &AdvisorThread,
) -> Result<bool, ApiError> {
    let thread = state.provider_thread(&advisor.id).await?;
    Ok(!thread.lifecycle.is_archived() && chosen_model(state, watched).await? == advisor.model)
}

pub(super) async fn chosen_model(
    state: &ServerState,
    watched: &ThreadId,
) -> Result<ChosenModel, ApiError> {
    let watched = state.provider_thread(watched).await?;
    let saved = state.store.call(|store| store.helper_models()).await?;
    Ok(saved_model(saved.of(HelperKind::Advisor), &watched))
}

pub(super) async fn start(
    state: &ServerState,
    watched: &ThreadId,
    has_read_until: Seq,
) -> Result<AdvisorThread, ApiError> {
    retire(state, watched).await?;
    let giving = ChatGivingWork::by(state, watched)?;
    let model = chosen_model(state, watched).await?;
    let thread = state.active_provider_thread(watched).await?;
    let name = RequiredText::new(ADVISOR_NAME).expect("the name is not blank");
    let kind = HelperKind::Advisor;
    let id = create_read_only_helper(state, &thread, &thread, kind, name, &giving).await?;
    Ok(AdvisorThread {
        id,
        has_read_until,
        model,
    })
}

pub(super) async fn retire(state: &ServerState, watched: &ThreadId) -> Result<(), ApiError> {
    let lookup = watched.clone();
    let advisor = state
        .store
        .call(move |store| store.newest_advisor_of(&lookup))
        .await?;
    let Some(advisor) = advisor else {
        return Ok(());
    };
    let stopped = helper_threads(state)
        .cancel_automatic_continue(&advisor)
        .await?;
    if let Ok(agent) = state.agent_of(stopped.thread.provider) {
        agent.stop(advisor.clone()).await?;
        agent.close_thread(advisor.clone()).await?;
    }
    state.runaway.forget(&advisor);
    match state
        .hub
        .write(advisor, |write| write.archive().map(drop))
        .await
    {
        Ok(_) | Err(StoreError::ArchiveRefused { .. }) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(super) async fn ask(
    state: &ServerState,
    watched: &ThreadId,
    advisor: &ThreadId,
    question: String,
) -> Result<Reply, ApiError> {
    let limit = state.agent(watched).await?.access(watched.clone()).await?;
    let origin = MessageOrigin::Thread {
        thread_id: watched.clone(),
        limit,
    };
    let before = helper_threads(state).last_seq(advisor).await?;
    send(state, advisor, question, origin).await?;
    match tokio::time::timeout(LONGEST_LOOK, wait_for_end(state, advisor, before)).await {
        Ok(end) => reply_after(state, advisor, end?).await,
        Err(_) => {
            state.agent(advisor).await?.stop(advisor.clone()).await?;
            Ok(Reply::Stopped)
        }
    }
}

async fn wait_for_end(
    state: &ServerState,
    advisor: &ThreadId,
    after: Seq,
) -> Result<LookEnd, ApiError> {
    let mut pages = state
        .hub
        .follow(advisor.clone(), after)
        .await
        .map_err(|error| ApiError::unavailable(error.to_string()))?;
    while let Some(page) = pages.next().await {
        let ended = page?.into_iter().find_map(|event| end_of_look(event.event));
        if let Some(end) = ended {
            return Ok(end);
        }
    }
    Ok(LookEnd::Archived)
}

fn end_of_look(event: ThreadEventBody) -> Option<LookEnd> {
    match event {
        ThreadEventBody::TurnCompleted {
            turn_id, outcome, ..
        } => Some(LookEnd::TurnEnded { turn_id, outcome }),
        ThreadEventBody::ThreadPaused { reason } => Some(LookEnd::Paused(reason)),
        ThreadEventBody::ThreadArchived => Some(LookEnd::Archived),
        _ => None,
    }
}

async fn reply_after(
    state: &ServerState,
    advisor: &ThreadId,
    end: LookEnd,
) -> Result<Reply, ApiError> {
    match end {
        LookEnd::Archived => Ok(Reply::Stopped),
        LookEnd::Paused(reason) => Ok(reply_when_paused(reason)),
        LookEnd::TurnEnded {
            outcome: TurnOutcome::Interrupted,
            ..
        } => Ok(Reply::Stopped),
        LookEnd::TurnEnded {
            turn_id,
            outcome: TurnOutcome::Completed,
        } => {
            let lookup = advisor.clone();
            let said = state
                .store
                .call(move |store| store.last_words_of_turn(&lookup, &turn_id))
                .await?;
            Ok(Reply::Said(said.unwrap_or_default()))
        }
        LookEnd::TurnEnded {
            outcome: TurnOutcome::Failed { error },
            ..
        } => {
            let lifecycle = state.provider_thread(advisor).await?.lifecycle;
            Ok(match lifecycle.pause_reason() {
                Some(reason) => reply_when_paused(reason.clone()),
                None => Reply::CannotWatch {
                    why: error,
                    until: None,
                },
            })
        }
    }
}

fn reply_when_paused(reason: PauseReason) -> Reply {
    let (why, until) = match reason {
        PauseReason::Interrupted => return Reply::Stopped,
        PauseReason::UsageLimit { resets_at, .. } => ("Its plan is used up".to_owned(), resets_at),
        PauseReason::TimedOut { .. } => ("It took too long".to_owned(), None),
        PauseReason::TurnFailed { error, .. }
        | PauseReason::Refused { error, .. }
        | PauseReason::DeliveryUncertain { error, .. }
        | PauseReason::Unavailable { error } => (error, None),
    };
    Reply::CannotWatch { why, until }
}
