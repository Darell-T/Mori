use std::path::{Path, PathBuf};

use kratos_protocol::{
    AfterFinding, HelperKind, MessageId, MessageInput, MessageOrigin, Problem, RequiredText,
    Review, ReviewResult, ReviewStep, Seq, ThreadId, WorkProof,
};
use kratos_store::{ProviderThread, Store, StoreError};
use uuid::Uuid;

use super::super::giving_work::ChatGivingWork;
use super::super::helper_threads::{create_read_only_helper, helper_threads};
use super::super::{ApiError, ServerState};
use super::asking::{self, Asked, ReviewRound};
use super::{FIRST_ROUND, save};
use crate::handoff::input_text;
use crate::helper_threads::WorkGiver;
use crate::worktrees::Snapshot;
use kratos_store::Enqueued;

const LONGEST_REVIEW_FILE: usize = 64 * 1024;
const REVIEWER_NAME: &str = "Reviewer";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReviewFile {
    FromSettings,
    LeftOut,
}

enum FoundFile {
    NoneSet,
    Read(String),
    Missing(RequiredText),
}

struct Work {
    request: String,
    change: String,
}

pub(super) async fn start_review(
    state: &ServerState,
    chat: &ThreadId,
    review: Review,
    file: ReviewFile,
) -> Result<(), ApiError> {
    let started = match file {
        ReviewFile::LeftOut => give_to_reviewer(state, chat, &review, None).await,
        ReviewFile::FromSettings => match review_file(state, chat).await {
            Ok(FoundFile::NoneSet) => give_to_reviewer(state, chat, &review, None).await,
            Ok(FoundFile::Read(text)) => give_to_reviewer(state, chat, &review, Some(&text)).await,
            Ok(FoundFile::Missing(file)) => {
                let step = ReviewStep::FileMissing { file };
                return save(state, chat, Review { step, ..review }).await;
            }
            Err(error) => Err(error),
        },
    };
    match started {
        Ok(()) => Ok(()),
        Err(error) => {
            let step = ReviewStep::CouldNotStart {
                why: error.message().to_owned(),
            };
            save(state, chat, Review { step, ..review }).await
        }
    }
}

async fn review_file(state: &ServerState, chat: &ThreadId) -> Result<FoundFile, ApiError> {
    let lookup = chat.clone();
    let (file, project) = state
        .store
        .call(move |store| chosen_file(store, &lookup))
        .await?;
    let Some(file) = file else {
        return Ok(FoundFile::NoneSet);
    };
    match tokio::fs::read(Path::new(&project).join(file.as_str())).await {
        Ok(bytes) if bytes.len() > LONGEST_REVIEW_FILE => Err(ApiError::bad_request(
            "The review file is larger than 64 KB",
        )),
        Ok(bytes) => Ok(FoundFile::Read(
            String::from_utf8_lossy(&bytes).into_owned(),
        )),
        Err(_) => Ok(FoundFile::Missing(file)),
    }
}

fn chosen_file(
    store: &mut Store,
    chat: &ThreadId,
) -> Result<(Option<RequiredText>, String), StoreError> {
    let workspace_id = store.provider_thread(chat)?.thread.workspace_id;
    let projects_own = store
        .project_review_files()?
        .into_iter()
        .find(|project| project.workspace_id == workspace_id);
    let file = match projects_own {
        Some(own) => Some(own.file),
        None => store.review_settings()?.file,
    };
    Ok((file, store.workspace(&workspace_id)?.path))
}

async fn give_to_reviewer(
    state: &ServerState,
    chat: &ThreadId,
    review: &Review,
    review_file: Option<&str>,
) -> Result<(), ApiError> {
    let giving = ChatGivingWork::by(state, chat)?;
    let parent = state.active_provider_thread(chat).await?;
    let worker = state.active_provider_thread(&review.work_of).await?;
    let work = work_to_review(state, &worker).await?;
    let last_reviewer = reviewer_of_last_round(state, chat, review).await?;
    let round = last_reviewer
        .as_ref()
        .map_or(ReviewRound::First, |_| ReviewRound::Again);
    let text = asking::text(&Asked {
        round,
        request: &work.request,
        change: &work.change,
        review_file,
        note: review.note.as_ref(),
    });
    let reviewer = match last_reviewer {
        Some(reviewer) => reviewer,
        None => {
            let name = RequiredText::new(REVIEWER_NAME).expect("the name is not blank");
            let kind = HelperKind::Reviewer;
            create_read_only_helper(state, &parent, &worker, kind, name, &giving).await?
        }
    };
    save_as_reviewing(state, chat, review, &reviewer).await?;
    ask_reviewer(state, chat, &reviewer, text).await?;
    giving.take_back_if_stopped_since(state, &reviewer).await
}

async fn save_as_reviewing(
    state: &ServerState,
    chat: &ThreadId,
    review: &Review,
    reviewer: &ThreadId,
) -> Result<(), ApiError> {
    let step = ReviewStep::Reviewing {
        reviewer: reviewer.clone(),
    };
    let started = Review {
        step,
        ..review.clone()
    };
    let replaced = running_reviewer(state, chat).await?;
    save(state, chat, started).await?;
    settle_task(state, &review.work_of).await?;
    match replaced {
        Some(old) if old != *reviewer => Ok(state.agent(&old).await?.stop(old.clone()).await?),
        _ => Ok(()),
    }
}

async fn running_reviewer(
    state: &ServerState,
    chat: &ThreadId,
) -> Result<Option<ThreadId>, ApiError> {
    let chat = chat.clone();
    let latest = state
        .store
        .call(move |store| store.latest_review(&chat))
        .await?;
    Ok(latest.and_then(|(_, review)| match review.step {
        ReviewStep::Reviewing { reviewer } => Some(reviewer),
        _ => None,
    }))
}

async fn ask_reviewer(
    state: &ServerState,
    chat: &ThreadId,
    reviewer: &ThreadId,
    text: String,
) -> Result<(), ApiError> {
    let limit = state.agent(chat).await?.access(chat.clone()).await?;
    let origin = MessageOrigin::Thread {
        thread_id: chat.clone(),
        limit,
    };
    let before = helper_threads(state).last_seq(reviewer).await?;
    send(state, reviewer, text, origin).await?;
    helper_threads(state)
        .follow_if_helper_works(reviewer, before, WorkGiver::User)
        .await?;
    Ok(())
}

async fn reviewer_of_last_round(
    state: &ServerState,
    chat: &ThreadId,
    review: &Review,
) -> Result<Option<ThreadId>, ApiError> {
    if review.round == FIRST_ROUND {
        return Ok(None);
    }
    let (chat, work_of, last_round) = (chat.clone(), review.work_of.clone(), review.round - 1);
    Ok(state
        .store
        .call(
            move |store| match store.reviewer_of_round(&chat, &work_of, last_round)? {
                Some(reviewer) if store.provider_thread(&reviewer)?.lifecycle.is_archived() => {
                    Ok(None)
                }
                reviewer => Ok::<_, StoreError>(reviewer),
            },
        )
        .await?)
}

async fn work_to_review(state: &ServerState, worker: &ProviderThread) -> Result<Work, ApiError> {
    let folder = PathBuf::from(&worker.folder);
    let thread_id = worker.thread.id.clone();
    let finished = state
        .store
        .call(move |store| finished_task(store, &thread_id))
        .await?
        .ok_or_else(|| ApiError::conflict("Nothing changed in this chat yet"))?;
    let tree = state.worktrees.snapshot(&folder).await.ok();
    let compared = finished.tree_before.as_ref().zip(tree.as_ref());
    let change = match compared {
        Some((before, now)) => {
            let files = state.worktrees.files_between(&folder, before, now).await?;
            let patch = state.worktrees.patch_between(&folder, before, now).await?;
            asking::change(&files, Some(&patch), finished.proof.as_ref())
        }
        None => {
            let files = finished.proof.as_ref().map(|proof| proof.files.as_slice());
            asking::change(files.unwrap_or_default(), None, finished.proof.as_ref())
        }
    };
    Ok(Work {
        request: finished.request,
        change,
    })
}

struct FinishedTask {
    request: String,
    tree_before: Option<Snapshot>,
    proof: Option<WorkProof>,
}

fn finished_task(store: &mut Store, worker: &ThreadId) -> Result<Option<FinishedTask>, StoreError> {
    let Some(task) = store.task_to_review(worker)? else {
        return Ok(None);
    };
    let proof = store.work_proof(worker, &task.last_turn)?;
    Ok(Some(FinishedTask {
        request: request_text(store, worker, task.asked_after)?,
        tree_before: task.tree_before.map(Snapshot::of_tree),
        proof: proof.map(|(_, proof)| proof),
    }))
}

fn request_text(
    store: &Store,
    thread_id: &ThreadId,
    asked_after: Seq,
) -> Result<String, StoreError> {
    let requests = store.requests_since(thread_id, asked_after)?;
    let texts: Vec<String> = requests
        .iter()
        .map(|(origin, input)| match (origin, input.split_first()) {
            (
                MessageOrigin::Handoff { .. } | MessageOrigin::SideChat { .. },
                Some((_packet, asked)),
            ) => input_text(asked),
            _ => input_text(input),
        })
        .filter(|text| !text.is_empty())
        .collect();
    Ok(texts.join("\n\n"))
}

pub(super) async fn settle_task(state: &ServerState, worker: &ThreadId) -> Result<(), ApiError> {
    let worker = worker.clone();
    state
        .store
        .call(move |store| match store.task_to_review(&worker)? {
            Some(mut task) => {
                task.turn_reviewed_or_skipped = Some(task.last_turn.clone());
                store.set_task_to_review(&worker, &task)
            }
            None => Ok(()),
        })
        .await?;
    Ok(())
}

pub(super) async fn save_and_send_problems(
    state: &ServerState,
    chat: &ThreadId,
    review: Review,
) -> Result<(), ApiError> {
    save(state, chat, review.clone()).await?;
    let sent = ask_agent_to_fix(state, chat, &review).await;
    if sent.is_err()
        && let ReviewStep::Reviewed {
            reviewer,
            result: ReviewResult::Found { problems, .. },
        } = review.step
    {
        let step = ReviewStep::Reviewed {
            reviewer,
            result: ReviewResult::Found {
                problems,
                next: AfterFinding::UserDecides,
            },
        };
        save(state, chat, Review { step, ..review }).await?;
    }
    sent
}

async fn ask_agent_to_fix(
    state: &ServerState,
    chat: &ThreadId,
    review: &Review,
) -> Result<(), ApiError> {
    let ReviewStep::Reviewed {
        result: ReviewResult::Found { problems, next },
        ..
    } = &review.step
    else {
        return Ok(());
    };
    let picked: Vec<&Problem> = match next {
        AfterFinding::SentToAgent { picked } => {
            picked.iter().filter_map(|at| problems.get(*at)).collect()
        }
        AfterFinding::AgentFixes => problems.iter().collect(),
        AfterFinding::UserDecides | AfterFinding::RoundsRanOut | AfterFinding::LeftAsIs => {
            return Ok(());
        }
    };
    let helper = (review.work_of != *chat).then(|| review.work_of.as_str());
    let text = asking::fix_request(&picked, helper);
    let origin = MessageOrigin::Review {
        review_id: review.id.clone(),
    };
    send(state, chat, text, origin).await
}

async fn send(
    state: &ServerState,
    thread_id: &ThreadId,
    text: String,
    origin: MessageOrigin,
) -> Result<(), ApiError> {
    let text = RequiredText::new(&text).expect("a request to an agent is never blank");
    let sent = state
        .agent(thread_id)
        .await?
        .send(
            thread_id.clone(),
            MessageId::new(Uuid::new_v4().to_string()),
            vec![MessageInput::Text { text }],
            origin,
        )
        .await?;
    match sent {
        Enqueued::Added(_) | Enqueued::Existing(_) => Ok(()),
        Enqueued::Full { .. } => Err(ApiError::conflict("Too many messages wait in this chat")),
    }
}

#[cfg(test)]
mod tests {
    use kratos_protocol::{CreateThread, CreateWorkspace, MessageStatus, TurnId};
    use kratos_store::{NewPlace, QueuePlace};
    use serde_json::json;

    use super::*;
    use crate::hub::Hub;

    #[tokio::test]
    async fn a_review_reads_a_side_chats_question_without_its_hidden_context() {
        let home = tempfile::tempdir().unwrap();
        let mut opened = Store::open(home.path()).unwrap();
        let workspace: CreateWorkspace =
            serde_json::from_value(json!({ "name": "repo", "path": home.path() })).unwrap();
        let workspace = opened.create_workspace(&workspace).unwrap();
        let thread: CreateThread = serde_json::from_value(
            json!({ "workspaceId": workspace.id, "title": "chat", "provider": "codex" }),
        )
        .unwrap();
        let place = NewPlace::ProjectFolder {
            folder: workspace.path,
        };
        let id = opened.create_thread(&thread, &place).unwrap().id;
        let (store, jobs) = crate::store_thread::channel();
        std::thread::spawn(move || jobs.run(opened));
        let hub = Hub::new(store.clone());
        let asked = |question: &str| -> Vec<MessageInput> {
            serde_json::from_value(json!([
                { "type": "text", "text": question },
                { "type": "file", "path": "C:/notes/api.md" },
            ]))
            .unwrap()
        };
        for (hidden, question) in [
            ("[Mori side chat forked from thread parent.]", "Why?"),
            ("A packet.", "How?"),
        ] {
            let message = MessageId::new(question.to_owned());
            let mut input = vec![MessageInput::Text {
                text: RequiredText::new(hidden).unwrap(),
            }];
            input.extend(asked(question));
            let origin = MessageOrigin::SideChat {
                parent: ThreadId::new("parent".to_owned()),
            };
            hub.write(id.clone(), move |write| {
                write.enqueue_message(&message, input, origin, QueuePlace::Back, 10)?;
                write.set_message_status(&message, MessageStatus::Submitting)?;
                let turn_id = TurnId::new("turn".to_owned());
                write.set_message_status(&message, MessageStatus::Accepted { turn_id })
            })
            .await
            .unwrap();
        }

        let request = store
            .call(move |store| request_text(store, &id, Seq::BEFORE_FIRST))
            .await
            .unwrap();

        let expected = [input_text(&asked("Why?")), input_text(&asked("How?"))].join("\n\n");
        assert_eq!(request, expected);
    }
}
