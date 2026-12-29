use std::collections::{HashMap, HashSet};

use kratos_protocol::{ThreadId, Timestamp};
use rusqlite::{OptionalExtension as _, TransactionBehavior, params};

use crate::columns::timestamp_column;
use crate::{Store, StoreError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatBaseline {
    Unavailable,
    Trees {
        first: String,
        latest: String,
        latest_at: Timestamp,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatFile {
    pub file: String,
    pub before_tree: String,
    pub is_shared: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TouchedFiles {
    pub before_tree: String,
    pub before_at: Timestamp,
    pub touched_at: Timestamp,
    pub files: Vec<(String, bool)>,
}

impl Store {
    pub fn begin_chat_turn(
        &self,
        thread_id: &ThreadId,
        tree: Option<&str>,
        at: &Timestamp,
    ) -> Result<(), StoreError> {
        self.connection.execute(
            "INSERT INTO chat_baselines (thread_id, first_tree, latest_tree, latest_at)
             VALUES (?1, ?2, ?2, ?3)
             ON CONFLICT (thread_id) DO UPDATE
             SET first_tree = COALESCE(first_tree, excluded.first_tree),
               latest_tree = excluded.latest_tree, latest_at = excluded.latest_at
             WHERE excluded.latest_tree IS NOT NULL",
            params![thread_id.as_str(), tree, at.as_str()],
        )?;
        Ok(())
    }

    pub fn chat_baseline(&self, thread_id: &ThreadId) -> Result<Option<ChatBaseline>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT first_tree, latest_tree, latest_at FROM chat_baselines WHERE thread_id = ?1",
                [thread_id.as_str()],
                |row| {
                    let trees = row.get::<_, Option<String>>(0)?.zip(row.get(1)?);
                    let latest_at = timestamp_column(row, 2, "latest_at")?;
                    Ok(match trees {
                        Some((first, latest)) => ChatBaseline::Trees {
                            first,
                            latest,
                            latest_at,
                        },
                        None => ChatBaseline::Unavailable,
                    })
                },
            )
            .optional()?)
    }

    pub fn touch_chat_files(
        &mut self,
        chats: &[ThreadId],
        touched: &TouchedFiles,
    ) -> Result<(), StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut statement = transaction.prepare_cached(
                "INSERT INTO chat_files
                   (thread_id, file, before_tree, before_at, touched_at, is_shared)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (thread_id, file) DO UPDATE
                 SET before_tree = CASE WHEN excluded.before_at < before_at
                       THEN excluded.before_tree ELSE before_tree END,
                   before_at = MIN(before_at, excluded.before_at),
                   touched_at = MAX(touched_at, excluded.touched_at),
                   is_shared = MAX(is_shared, excluded.is_shared)",
            )?;
            for chat in chats {
                for (file, is_shared) in &touched.files {
                    statement.execute(params![
                        chat.as_str(),
                        file,
                        touched.before_tree,
                        touched.before_at.as_str(),
                        touched.touched_at.as_str(),
                        is_shared,
                    ])?;
                }
            }
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn chat_files(&self, thread_id: &ThreadId) -> Result<Vec<ChatFile>, StoreError> {
        let touched_later = self.files_other_chats_touched_later(thread_id)?;
        let mut statement = self.connection.prepare_cached(
            "SELECT file, before_tree, is_shared FROM chat_files WHERE thread_id = ?1 ORDER BY file",
        )?;
        let files = statement.query_map([thread_id.as_str()], |row| {
            let file: String = row.get(0)?;
            Ok(ChatFile {
                before_tree: row.get(1)?,
                is_shared: row.get::<_, bool>(2)? || touched_later.contains(&file),
                file,
            })
        })?;
        Ok(files.collect::<Result<_, _>>()?)
    }

    fn files_other_chats_touched_later(
        &self,
        thread_id: &ThreadId,
    ) -> Result<HashSet<String>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT others.thread_id, others.file
             FROM chat_files AS mine JOIN chat_files AS others ON others.file = mine.file
             WHERE mine.thread_id = ?1 AND others.thread_id <> mine.thread_id
               AND others.touched_at > mine.before_at",
        )?;
        let touches = statement
            .query_map([thread_id.as_str()], |row| {
                Ok((ThreadId::new(row.get(0)?), row.get(1)?))
            })?
            .collect::<Result<Vec<(ThreadId, String)>, _>>()?;
        let mut is_other_chat = HashMap::new();
        let mut files = HashSet::new();
        for (other, file) in touches {
            let is_other = match is_other_chat.get(&other) {
                Some(known) => *known,
                None => {
                    let is_other = !self.work_together(thread_id, &other)?;
                    is_other_chat.insert(other, is_other);
                    is_other
                }
            };
            if is_other {
                files.insert(file);
            }
        }
        Ok(files)
    }

    pub fn work_together(&self, one: &ThreadId, other: &ThreadId) -> Result<bool, StoreError> {
        Ok(self.with_parents(one)?.last() == self.with_parents(other)?.last())
    }

    pub fn with_parents(&self, thread_id: &ThreadId) -> Result<Vec<ThreadId>, StoreError> {
        let mut line = vec![thread_id.clone()];
        let mut helper = self.helper_of(thread_id)?;
        while let Some(role) = helper {
            if line.contains(&role.parent) {
                break;
            }
            helper = self.helper_of(&role.parent)?;
            line.push(role.parent);
        }
        Ok(line)
    }
}
