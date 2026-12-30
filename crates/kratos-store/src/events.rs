use kratos_protocol::{
    Seq, ThreadEvent, ThreadEventBody, ThreadId, Timestamp, TurnId, TurnOutcome, WorkProof,
};
use rusqlite::{Connection, OptionalExtension, Row, ToSql, params};

use crate::columns::timestamp_column;
use crate::{Store, StoreError};

impl Store {
    pub fn last_seq(&self, thread_id: &ThreadId) -> Result<Seq, StoreError> {
        last_seq_of(&self.connection, thread_id)?
            .map(Seq::new)
            .ok_or_else(|| StoreError::UnknownThread(thread_id.clone()))
    }

    pub fn last_context_tokens(&self, thread_id: &ThreadId) -> Result<Option<i64>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT seq, at, event FROM thread_events
             WHERE thread_id = ?1
               AND json_extract(event, '$.kind') IN
                 ('turn.completed', 'context.compacted', 'thread.handedOff')
             ORDER BY seq DESC",
        )?;
        let mut rows = statement.query([thread_id.as_str()])?;
        while let Some(row) = rows.next()? {
            match StoredEvent::from_row(row)?.parse(thread_id)?.event {
                ThreadEventBody::TurnCompleted { context: None, .. } => {}
                ThreadEventBody::TurnCompleted {
                    context: Some(context),
                    ..
                } => return Ok(Some(context.total_tokens)),
                _ => return Ok(None),
            }
        }
        Ok(None)
    }

    pub fn work_proof(
        &self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
    ) -> Result<Option<(Seq, WorkProof)>, StoreError> {
        let latest = self.latest_event(
            thread_id,
            "json_extract(event, '$.kind') = 'work.proof'
             AND json_extract(event, '$.proof.turnId') = ?2",
            params![thread_id.as_str(), turn_id.as_str()],
        )?;
        Ok(latest.and_then(|event| match event.event {
            ThreadEventBody::WorkProven { proof } => Some((event.seq, proof)),
            _ => None,
        }))
    }

    pub fn latest_completed_turn(
        &self,
        thread_id: &ThreadId,
    ) -> Result<Option<TurnId>, StoreError> {
        Ok(self
            .latest_turn_completion(thread_id)?
            .map(|(turn_id, _)| turn_id))
    }

    pub fn latest_turn_completion(
        &self,
        thread_id: &ThreadId,
    ) -> Result<Option<(TurnId, TurnOutcome)>, StoreError> {
        let latest = self.latest_event(
            thread_id,
            "json_extract(event, '$.kind') = 'turn.completed'",
            params![thread_id.as_str()],
        )?;
        Ok(latest.and_then(|event| match event.event {
            ThreadEventBody::TurnCompleted {
                turn_id, outcome, ..
            } => Some((turn_id, outcome)),
            _ => None,
        }))
    }

    pub(crate) fn latest_event(
        &self,
        thread_id: &ThreadId,
        wanted: &str,
        values: &[&dyn ToSql],
    ) -> Result<Option<ThreadEvent>, StoreError> {
        let mut statement = self.connection.prepare_cached(&format!(
            "SELECT seq, at, event FROM thread_events
             WHERE thread_id = ?1 AND {wanted}
             ORDER BY seq DESC LIMIT 1"
        ))?;
        let stored = statement
            .query_row(values, StoredEvent::from_row)
            .optional()?;
        stored.map(|stored| stored.parse(thread_id)).transpose()
    }

    pub fn user_wrote_after(&self, thread_id: &ThreadId, after: Seq) -> Result<bool, StoreError> {
        let wrote = self.connection.query_row(
            "SELECT EXISTS (
               SELECT 1 FROM thread_events AS events
               JOIN thread_messages AS messages
                 ON messages.thread_id = events.thread_id
                AND messages.id = json_extract(events.event, '$.messageId')
               WHERE events.thread_id = ?1 AND events.seq > ?2
                 AND json_extract(events.event, '$.kind') = 'message.queued'
                 AND json_extract(messages.origin, '$.by') = 'user'
                 AND messages.status <> 'cancelled')",
            params![thread_id.as_str(), sql_seq(after)],
            |row| row.get(0),
        )?;
        Ok(wrote)
    }

    pub fn events_after(
        &self,
        thread_id: &ThreadId,
        after: Seq,
        max_bytes: usize,
    ) -> Result<Vec<ThreadEvent>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT seq, at, event FROM thread_events WHERE thread_id = ?1 AND seq > ?2 ORDER BY seq",
        )?;
        let mut rows = statement.query(params![thread_id.as_str(), sql_seq(after)])?;
        let mut events = Vec::new();
        let mut page_bytes = 0usize;
        while let Some(row) = rows.next()? {
            let stored = StoredEvent::from_row(row)?;
            if !events.is_empty() && page_bytes.saturating_add(stored.json.len()) > max_bytes {
                break;
            }
            page_bytes += stored.json.len();
            events.push(stored.parse(thread_id)?);
        }
        Ok(events)
    }
}

pub(crate) fn sql_seq(seq: Seq) -> i64 {
    i64::try_from(seq.get()).unwrap_or(i64::MAX)
}

pub(crate) fn last_seq_of(
    connection: &Connection,
    thread_id: &ThreadId,
) -> rusqlite::Result<Option<u64>> {
    connection
        .query_row(
            "SELECT COALESCE((SELECT MAX(seq) FROM thread_events WHERE thread_id = threads.id), 0)
             FROM threads WHERE id = ?1",
            [thread_id.as_str()],
            |row| row.get(0),
        )
        .optional()
}

struct StoredEvent {
    seq: u64,
    at: Timestamp,
    json: String,
}

impl StoredEvent {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<StoredEvent> {
        Ok(StoredEvent {
            seq: row.get(0)?,
            at: timestamp_column(row, 1, "at")?,
            json: row.get(2)?,
        })
    }

    fn parse(self, thread_id: &ThreadId) -> Result<ThreadEvent, StoreError> {
        let seq = Seq::new(self.seq);
        let event =
            serde_json::from_str(&self.json).map_err(|source| StoreError::UnreadableEvent {
                thread_id: thread_id.clone(),
                seq,
                source,
            })?;
        Ok(ThreadEvent {
            thread_id: thread_id.clone(),
            seq,
            at: self.at,
            event,
        })
    }
}
