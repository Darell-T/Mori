use std::collections::BTreeMap;

use kratos_protocol::{
    AccessLimit, MessageId, MessageInput, MessageOrigin, Question, QuestionId, QuestionOutcome,
    RequiredText, ThreadId,
};
use kratos_store::{Enqueued, QueuePlace, Settle, StoreError, ThreadWrite};
use uuid::Uuid;

use super::commands::CommonActor;
use super::requests::check_question_limit;
use super::{MAX_PENDING_MESSAGES, ProviderError};
use crate::store_thread::StoreThread;

const SKIPPED: &str = "The question was skipped";
const NO_PREFERENCE: &str = "No preference. You decide.";

type Answers = BTreeMap<String, Vec<String>>;

pub(crate) async fn answer<A: CommonActor>(
    actor: &mut A,
    question_id: QuestionId,
    answers: Answers,
    limit: Option<AccessLimit>,
) -> Result<QuestionOutcome, ProviderError> {
    let outcome = actor
        .answer(question_id.clone(), answers.clone(), limit)
        .await?;
    if outcome != QuestionOutcome::Waiting {
        return Ok(outcome);
    }
    let Some((thread_id, question)) = asked_in_reply(actor.store(), question_id).await? else {
        return Ok(outcome);
    };
    check_question_limit(limit, Some(actor.access(&thread_id).await?))?;
    let message_id = MessageId::new(Uuid::new_v4().to_string());
    let settled = actor
        .write(&thread_id, {
            let message_id = message_id.clone();
            move |write| settle(write, &question, &answers, &message_id)
        })
        .await?;
    match settled {
        Settled::Skipped(outcome) => Ok(outcome),
        Settled::Queued(outcome) => {
            let _ = actor.steer(&thread_id, message_id).await;
            actor.dispatch(&thread_id).await;
            Ok(outcome)
        }
        Settled::QueueFull => Err(ProviderError::Conflict(
            "Too many messages are waiting. Remove one, then answer again.".into(),
        )),
    }
}

enum Settled {
    Skipped(QuestionOutcome),
    Queued(QuestionOutcome),
    QueueFull,
}

fn settle(
    write: &mut ThreadWrite<'_>,
    question: &Question,
    answers: &Answers,
    message_id: &MessageId,
) -> Result<Settled, StoreError> {
    let Some(text) = answer_text(question, answers) else {
        return write
            .settle_question(&question.id, Settle::Close(SKIPPED.to_owned()))
            .map(Settled::Skipped);
    };
    let enqueued = write.enqueue_message(
        message_id,
        vec![MessageInput::Text { text }],
        MessageOrigin::User,
        QueuePlace::Back,
        MAX_PENDING_MESSAGES,
    )?;
    if matches!(enqueued, Enqueued::Full { .. }) {
        return Ok(Settled::QueueFull);
    }
    write
        .settle_question(&question.id, Settle::Decide(()))
        .map(Settled::Queued)
}

async fn asked_in_reply(
    store: &StoreThread,
    question_id: QuestionId,
) -> Result<Option<(ThreadId, Question)>, ProviderError> {
    let found = store
        .call(move |store| {
            let Some(stored) = store.question(&question_id)? else {
                return Ok(None);
            };
            let question = store
                .waiting_questions(&stored.thread_id)?
                .into_iter()
                .find(|question| question.id == question_id && !question.asked_in.is_request());
            Ok::<_, StoreError>(question.map(|question| (stored.thread_id, question)))
        })
        .await?;
    Ok(found)
}

fn answer_text(question: &Question, answers: &Answers) -> Option<RequiredText> {
    let given: Vec<String> = question
        .items
        .iter()
        .map(|item| {
            answers
                .get(&item.id)
                .map(|answer| answer.join(", ").trim().to_owned())
                .unwrap_or_default()
        })
        .collect();
    if given.iter().all(String::is_empty) {
        return None;
    }
    let lines: Vec<String> = question
        .items
        .iter()
        .zip(&given)
        .map(|(item, answer)| {
            let answer = if answer.is_empty() {
                NO_PREFERENCE
            } else {
                answer
            };
            format!("{}\nMy answer: {answer}", item.question.trim())
        })
        .collect();
    RequiredText::new(&lines.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use kratos_protocol::{AskedIn, QuestionItem, TurnId};

    use super::*;

    fn question(titles: &[&str]) -> Question {
        Question {
            id: QuestionId::new("question".into()),
            turn_id: TurnId::new("turn".into()),
            items: (1..)
                .zip(titles)
                .map(|(number, title)| QuestionItem {
                    id: number.to_string(),
                    header: String::new(),
                    question: (*title).to_owned(),
                    options: Vec::new(),
                    allows_other: true,
                    secret: false,
                })
                .collect(),
            blocking: false,
            asked_in: AskedIn::Reply {
                item_id: "reply".into(),
            },
        }
    }

    #[test]
    fn the_message_names_each_question_and_its_answer() {
        let answers = BTreeMap::from([("1".to_owned(), vec!["SQLite".to_owned()])]);
        let text = answer_text(&question(&["Which database?", "Which port?"]), &answers)
            .expect("one answer is enough");
        assert_eq!(
            text.as_str(),
            "Which database?\nMy answer: SQLite\n\nWhich port?\nMy answer: No preference. You decide."
        );
    }

    #[test]
    fn skipping_every_question_leaves_nothing_to_send() {
        assert_eq!(
            answer_text(&question(&["Which database?"]), &BTreeMap::new()),
            None
        );
    }
}
