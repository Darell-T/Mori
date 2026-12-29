use kratos_protocol::{MessageOrigin, ThreadId, TurnId};
use rusqlite::params;

use crate::columns::required_column;
use crate::{Store, StoreError};

impl Store {
    pub fn finished_plan(
        &self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
    ) -> Result<bool, StoreError> {
        Ok(self.connection.query_row(
            "SELECT EXISTS (
               SELECT 1 FROM thread_events
               WHERE thread_id = ?1 AND json_extract(event, '$.turnId') = ?2
                 AND json_extract(event, '$.kind') = 'item.completed'
                 AND json_extract(event, '$.item.type') = 'plan'
             ) AND EXISTS (
               SELECT 1 FROM thread_events
               WHERE thread_id = ?1 AND json_extract(event, '$.turnId') = ?2
                 AND json_extract(event, '$.kind') = 'turn.completed'
                 AND json_extract(event, '$.outcome') = 'completed'
             )",
            params![thread_id.as_str(), turn_id.as_str()],
            |row| row.get(0),
        )?)
    }

    pub fn origins_of_turn(
        &self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
    ) -> Result<Vec<MessageOrigin>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT origin FROM thread_messages WHERE thread_id = ?1 AND turn_id = ?2
             ORDER BY position",
        )?;
        let origins = statement
            .query_map(params![thread_id.as_str(), turn_id.as_str()], |row| {
                required_column(row, 0)
            })?;
        Ok(origins.collect::<Result<_, _>>()?)
    }
}
