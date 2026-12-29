use kratos_protocol::ThreadId;
use rusqlite::{OptionalExtension as _, Transaction, params};

use crate::{Store, StoreError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Promoted {
    Now,
    WasNoSideChat,
}

impl Store {
    pub fn side_chat_of(&self, thread_id: &ThreadId) -> Result<Option<ThreadId>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT parent_id FROM side_chats WHERE thread_id = ?1",
                [thread_id.as_str()],
                |row| Ok(ThreadId::new(row.get(0)?)),
            )
            .optional()?)
    }

    pub fn promote_side_chat(&self, thread_id: &ThreadId) -> Result<Promoted, StoreError> {
        let removed = self.connection.execute(
            "DELETE FROM side_chats WHERE thread_id = ?1",
            [thread_id.as_str()],
        )?;
        Ok(match removed {
            0 => Promoted::WasNoSideChat,
            _ => Promoted::Now,
        })
    }
}

pub(crate) fn link(
    transaction: &Transaction<'_>,
    side_chat: &ThreadId,
    parent: &ThreadId,
) -> Result<(), StoreError> {
    transaction.execute(
        "INSERT INTO side_chats (thread_id, parent_id) VALUES (?1, ?2)",
        params![side_chat.as_str(), parent.as_str()],
    )?;
    Ok(())
}
