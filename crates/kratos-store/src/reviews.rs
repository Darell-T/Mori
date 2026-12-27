use kratos_protocol::{
    AgentItem, ChatReviewChoice, MessageInput, MessageOrigin, ProjectReviewFile, RequiredText,
    Review, ReviewResult, ReviewSettings, ReviewStep, Seq, ThreadEventBody, ThreadId, TurnId,
    WorkspaceId,
};
use rusqlite::{Connection, OptionalExtension as _, params};

use crate::columns::{enum_column, required_column, to_column};
use crate::crews::seq_column;
use crate::events::sql_seq;
use crate::{Store, StoreError, ThreadWrite};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskToReview {
    pub asked_after: Seq,
    pub last_turn: TurnId,
    pub turn_reviewed_or_skipped: Option<TurnId>,
    pub tree_before: Option<String>,
}

impl Store {
    pub fn review_settings(&self) -> Result<ReviewSettings, StoreError> {
        let saved = self
            .connection
            .query_row("SELECT settings FROM review_settings", [], |row| {
                required_column(row, 0)
            })
            .optional()?;
        Ok(saved.unwrap_or_default())
    }

    pub fn set_review_settings(&self, settings: &ReviewSettings) -> Result<(), StoreError> {
        self.connection.execute(
            "INSERT INTO review_settings (only_row, settings) VALUES (1, ?1)
             ON CONFLICT (only_row) DO UPDATE SET settings = excluded.settings",
            [to_column(settings)],
        )?;
        Ok(())
    }

    pub fn project_review_files(&self) -> Result<Vec<ProjectReviewFile>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT workspace_id, file FROM project_review_files ORDER BY workspace_id",
        )?;
        let files = statement.query_map([], |row| {
            Ok((WorkspaceId::new(row.get(0)?), row.get::<_, String>(1)?))
        })?;
        let mut listed = Vec::new();
        for file in files {
            let (workspace_id, file) = file?;
            if let Some(file) = RequiredText::new(&file) {
                listed.push(ProjectReviewFile { workspace_id, file });
            }
        }
        Ok(listed)
    }

    pub fn set_project_review_file(
        &self,
        workspace_id: &WorkspaceId,
        file: Option<&RequiredText>,
    ) -> Result<(), StoreError> {
        self.workspace(workspace_id)?;
        match file {
            Some(file) => self.connection.execute(
                "INSERT INTO project_review_files (workspace_id, file) VALUES (?1, ?2)
                 ON CONFLICT (workspace_id) DO UPDATE SET file = excluded.file",
                params![workspace_id.as_str(), file.as_str()],
            )?,
            None => self.connection.execute(
                "DELETE FROM project_review_files WHERE workspace_id = ?1",
                [workspace_id.as_str()],
            )?,
        };
        Ok(())
    }

    pub fn chat_review_choice(&self, thread_id: &ThreadId) -> Result<ChatReviewChoice, StoreError> {
        let saved = self
            .connection
            .query_row(
                "SELECT choice FROM chat_review_choices WHERE thread_id = ?1",
                [thread_id.as_str()],
                |row| {
                    enum_column(
                        row,
                        0,
                        ChatReviewChoice::ALL,
                        ChatReviewChoice::as_str,
                        "chat review choice",
                    )
                },
            )
            .optional()?;
        Ok(saved.unwrap_or_default())
    }

    pub fn set_chat_review_choice(
        &self,
        thread_id: &ThreadId,
        choice: ChatReviewChoice,
    ) -> Result<(), StoreError> {
        self.provider_thread(thread_id)?;
        self.connection.execute(
            "INSERT INTO chat_review_choices (thread_id, choice) VALUES (?1, ?2)
             ON CONFLICT (thread_id) DO UPDATE SET choice = excluded.choice",
            params![thread_id.as_str(), choice.as_str()],
        )?;
        Ok(())
    }

    pub fn latest_review(&self, thread_id: &ThreadId) -> Result<Option<(Seq, Review)>, StoreError> {
        let latest = self.latest_event(
            thread_id,
            "json_extract(event, '$.kind') = 'review.changed'",
            params![thread_id.as_str()],
        )?;
        Ok(latest.and_then(|event| match event.event {
            ThreadEventBody::ReviewChanged { review } => Some((event.seq, review)),
            _ => None,
        }))
    }

    pub fn task_to_review(&self, thread_id: &ThreadId) -> Result<Option<TaskToReview>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT asked_after, last_turn, turn_reviewed_or_skipped, tree_before FROM tasks_to_review
                 WHERE thread_id = ?1",
                [thread_id.as_str()],
                |row| {
                    Ok(TaskToReview {
                        asked_after: seq_column(row, 0)?,
                        last_turn: TurnId::new(row.get(1)?),
                        turn_reviewed_or_skipped: row.get::<_, Option<String>>(2)?.map(TurnId::new),
                        tree_before: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn set_task_to_review(
        &self,
        thread_id: &ThreadId,
        task: &TaskToReview,
    ) -> Result<(), StoreError> {
        self.connection.execute(
            "INSERT INTO tasks_to_review (thread_id, asked_after, last_turn, turn_reviewed_or_skipped, tree_before)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (thread_id) DO UPDATE
             SET asked_after = excluded.asked_after, last_turn = excluded.last_turn,
                 turn_reviewed_or_skipped = excluded.turn_reviewed_or_skipped,
                 tree_before = excluded.tree_before",
            params![
                thread_id.as_str(),
                sql_seq(task.asked_after),
                task.last_turn.as_str(),
                task.turn_reviewed_or_skipped.as_ref().map(TurnId::as_str),
                task.tree_before
            ],
        )?;
        Ok(())
    }

    pub fn reviewer_of_round(
        &self,
        chat: &ThreadId,
        work_of: &ThreadId,
        round: u8,
    ) -> Result<Option<ThreadId>, StoreError> {
        let reviewed = self.latest_event(
            chat,
            "json_extract(event, '$.kind') = 'review.changed'
             AND json_extract(event, '$.review.step') = 'reviewed'
             AND json_extract(event, '$.review.workOf') = ?2
             AND json_extract(event, '$.review.round') = ?3",
            params![chat.as_str(), work_of.as_str(), round],
        )?;
        Ok(reviewed.and_then(|event| match event.event {
            ThreadEventBody::ReviewChanged {
                review:
                    Review {
                        step: ReviewStep::Reviewed { reviewer, .. },
                        ..
                    },
            } => Some(reviewer),
            _ => None,
        }))
    }

    pub fn end_of_turn(&self, thread_id: &ThreadId, turn_id: &TurnId) -> Result<Seq, StoreError> {
        let ended = self.latest_event(
            thread_id,
            "json_extract(event, '$.kind') = 'turn.completed'
             AND json_extract(event, '$.turnId') = ?2",
            params![thread_id.as_str(), turn_id.as_str()],
        )?;
        Ok(ended.map_or(Seq::BEFORE_FIRST, |event| event.seq))
    }

    pub fn user_message_began_work_after(
        &self,
        thread_id: &ThreadId,
        after: Seq,
    ) -> Result<bool, StoreError> {
        let taken = self.latest_event(
            thread_id,
            "seq > ?2 AND json_extract(event, '$.kind') = 'message.status'
             AND json_extract(event, '$.status') = 'accepted'
             AND EXISTS (SELECT 1 FROM thread_messages
                         WHERE thread_id = ?1
                           AND id = json_extract(event, '$.messageId')
                           AND json_extract(origin, '$.by') = 'user')",
            params![thread_id.as_str(), sql_seq(after)],
        )?;
        Ok(taken.is_some())
    }

    pub fn last_words_of_turn(
        &self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
    ) -> Result<Option<String>, StoreError> {
        let said = self.latest_event(
            thread_id,
            "json_extract(event, '$.kind') = 'item.completed'
             AND json_extract(event, '$.turnId') = ?2
             AND json_extract(event, '$.item.type') IN ('message', 'plan')",
            params![thread_id.as_str(), turn_id.as_str()],
        )?;
        Ok(said.and_then(|event| match event.event {
            ThreadEventBody::ItemCompleted {
                item: AgentItem::Message { text, .. } | AgentItem::Plan { text, .. },
                ..
            } => Some(text),
            _ => None,
        }))
    }

    pub fn requests_since(
        &self,
        thread_id: &ThreadId,
        after: Seq,
    ) -> Result<Vec<(MessageOrigin, Vec<MessageInput>)>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT origin, input FROM thread_messages
             WHERE thread_id = ?1
               AND json_extract(origin, '$.by') IN ('user', 'thread', 'handoff', 'sideChat')
               AND id IN (SELECT json_extract(event, '$.messageId') FROM thread_events
                          WHERE thread_id = ?1 AND seq > ?2
                            AND json_extract(event, '$.kind') = 'message.status'
                            AND json_extract(event, '$.status') = 'accepted')
             ORDER BY position",
        )?;
        let requests = statement.query_map(params![thread_id.as_str(), sql_seq(after)], |row| {
            Ok((required_column(row, 0)?, required_column(row, 1)?))
        })?;
        Ok(requests.collect::<Result<_, _>>()?)
    }
}

impl ThreadWrite<'_> {
    pub fn stop_review_by(&mut self, helper: &ThreadId) -> Result<(), StoreError> {
        let Some(review) = latest_review(&self.transaction, self.thread_id())? else {
            return Ok(());
        };
        match &review.step {
            ReviewStep::Reviewing { reviewer } if reviewer == helper => {
                let step = ReviewStep::Reviewed {
                    reviewer: reviewer.clone(),
                    result: ReviewResult::Stopped,
                };
                self.save_review(Review { step, ..review })
            }
            _ => Ok(()),
        }
    }

    pub fn save_review(&mut self, review: Review) -> Result<(), StoreError> {
        self.append(ThreadEventBody::ReviewChanged { review })
            .map(drop)
    }
}

fn latest_review(
    connection: &Connection,
    thread_id: &ThreadId,
) -> Result<Option<Review>, StoreError> {
    Ok(connection
        .query_row(
            "SELECT json_extract(event, '$.review') FROM thread_events
             WHERE thread_id = ?1 AND json_extract(event, '$.kind') = 'review.changed'
             ORDER BY seq DESC LIMIT 1",
            [thread_id.as_str()],
            |row| required_column(row, 0),
        )
        .optional()?)
}
