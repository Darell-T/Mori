use kratos_protocol::{
    AdvisorSettings, AdvisorStatus, HelperKind, Seq, ThreadEventBody, ThreadId, TurnId,
};
use rusqlite::{OptionalExtension as _, params};

use crate::columns::required_column;
use crate::events::sql_seq;
use crate::{Store, StoreError};

impl Store {
    pub fn advisor_settings(&self) -> Result<AdvisorSettings, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT settings FROM advisor_settings WHERE only_row = 1",
                [],
                |row| required_column(row, 0),
            )
            .optional()?
            .unwrap_or_default())
    }

    pub fn set_advisor_settings(&self, settings: &AdvisorSettings) -> Result<(), StoreError> {
        let settings = serde_json::to_string(settings).expect("advisor settings serialize");
        self.connection.execute(
            "INSERT INTO advisor_settings (only_row, settings) VALUES (1, ?1)
             ON CONFLICT (only_row) DO UPDATE SET settings = excluded.settings",
            [settings],
        )?;
        Ok(())
    }

    pub fn set_chat_advisor(&self, chat: &ThreadId, is_on: bool) -> Result<(), StoreError> {
        self.connection.execute(
            "INSERT INTO chat_advisor_choices (thread_id, is_on) VALUES (?1, ?2)
             ON CONFLICT (thread_id) DO UPDATE SET is_on = excluded.is_on",
            params![chat.as_str(), is_on],
        )?;
        Ok(())
    }

    pub fn has_advisor_on(&self, thread_id: &ThreadId) -> Result<bool, StoreError> {
        match self.helper_of(thread_id)? {
            Some(role) if role.kind == HelperKind::Builder => {
                self.has_builders_advisor_on(&role.parent)
            }
            Some(_) => Ok(false),
            None => self.has_chat_advisor_on(thread_id),
        }
    }

    fn has_builders_advisor_on(&self, chat: &ThreadId) -> Result<bool, StoreError> {
        let settings = self.advisor_settings()?;
        let is_on_in_chat = self.chat_advisor(chat)?.unwrap_or(settings.is_on);
        Ok(settings.watches.includes_builders() && is_on_in_chat)
    }

    fn has_chat_advisor_on(&self, chat: &ThreadId) -> Result<bool, StoreError> {
        if self.crew_member_by_thread(chat)?.is_some() || self.side_chat_of(chat)?.is_some() {
            return Ok(false);
        }
        let settings = self.advisor_settings()?;
        Ok(self
            .chat_advisor(chat)?
            .unwrap_or(settings.is_on && settings.watches.includes_chat()))
    }

    fn chat_advisor(&self, chat: &ThreadId) -> Result<Option<bool>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT is_on FROM chat_advisor_choices WHERE thread_id = ?1",
                [chat.as_str()],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn newest_advisor_of(&self, watched: &ThreadId) -> Result<Option<ThreadId>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT threads.id FROM helper_threads
                 JOIN threads ON threads.id = helper_threads.thread_id
                 WHERE helper_threads.parent_id = ?1 AND helper_threads.kind = 'advisor'
                   AND threads.archived_at IS NULL
                 ORDER BY threads.created_at DESC LIMIT 1",
                [watched.as_str()],
                |row| Ok(ThreadId::new(row.get(0)?)),
            )
            .optional()?)
    }

    pub fn advisor_status(&self, watched: &ThreadId) -> Result<AdvisorStatus, StoreError> {
        let latest = self.latest_event(
            watched,
            "json_extract(event, '$.kind') = 'advisor.changed'",
            params![watched.as_str()],
        )?;
        Ok(match latest.map(|event| event.event) {
            Some(ThreadEventBody::AdvisorChanged { status }) => status,
            _ => AdvisorStatus::Away,
        })
    }

    pub fn watched_chats_and_builders(&self) -> Result<Vec<ThreadId>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT DISTINCT helper_threads.parent_id FROM helper_threads
             JOIN threads ON threads.id = helper_threads.thread_id
             WHERE helper_threads.kind = 'advisor' AND threads.archived_at IS NULL",
        )?;
        let watched = statement.query_map([], |row| Ok(ThreadId::new(row.get(0)?)))?;
        Ok(watched.collect::<Result<_, _>>()?)
    }

    pub fn steps_since(&self, thread_id: &ThreadId, after: Seq) -> Result<u64, StoreError> {
        Ok(self.connection.query_row(
            "SELECT COUNT(*) FROM thread_events
             WHERE thread_id = ?1 AND seq > ?2
               AND json_extract(event, '$.kind') = 'item.completed'",
            params![thread_id.as_str(), sql_seq(after)],
            |row| row.get(0),
        )?)
    }

    pub fn end_of_turn_before(
        &self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
    ) -> Result<Seq, StoreError> {
        let earlier = self.latest_event(
            thread_id,
            "json_extract(event, '$.kind') = 'turn.completed'
             AND json_extract(event, '$.turnId') <> ?2",
            params![thread_id.as_str(), turn_id.as_str()],
        )?;
        Ok(earlier.map_or(Seq::BEFORE_FIRST, |event| event.seq))
    }
}
