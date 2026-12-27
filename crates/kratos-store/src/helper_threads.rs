use kratos_protocol::{
    Helper, HelperEnd, HelperId, HelperKind, HelperModels, HelperOf, SetHelperModel,
    ThreadEventBody, ThreadId,
};
use rusqlite::{OptionalExtension as _, Transaction, params};

use crate::columns::{enum_column, required_column, to_column};
use crate::{Store, StoreError, ThreadWrite};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperThreadStarted {
    Now,
    Before,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndHelperThread {
    WhenIdle,
    RightAway,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperThreadEnded {
    Now,
    Before,
    StillBusy,
}

impl Store {
    pub fn helper_models(&self) -> Result<HelperModels, StoreError> {
        let mut statement = self
            .connection
            .prepare_cached("SELECT kind, choice FROM helper_models")?;
        let saved = statement.query_map([], |row| {
            let kind = enum_column(row, 0, HelperKind::ALL, HelperKind::as_str, "helper kind")?;
            Ok((kind, required_column(row, 1)?))
        })?;
        let mut models = HelperModels::default();
        for choice in saved {
            let (kind, model) = choice?;
            *models.of_mut(kind) = model;
        }
        Ok(models)
    }

    pub fn set_helper_model(&self, request: &SetHelperModel) -> Result<HelperModels, StoreError> {
        self.connection.execute(
            "INSERT INTO helper_models (kind, choice) VALUES (?1, ?2)
             ON CONFLICT (kind) DO UPDATE SET choice = excluded.choice",
            params![request.kind.as_str(), to_column(&request.model)],
        )?;
        self.helper_models()
    }

    pub fn helper_of(&self, thread_id: &ThreadId) -> Result<Option<HelperOf>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT parent_id, kind FROM helper_threads WHERE thread_id = ?1",
                [thread_id.as_str()],
                |row| {
                    Ok(HelperOf {
                        parent: ThreadId::new(row.get(0)?),
                        kind: enum_column(
                            row,
                            1,
                            HelperKind::ALL,
                            HelperKind::as_str,
                            "helper kind",
                        )?,
                    })
                },
            )
            .optional()?)
    }

    pub fn unfinished_helper_threads_of(
        &self,
        parent: &ThreadId,
    ) -> Result<Vec<ThreadId>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT helper_threads.thread_id
             FROM helper_threads JOIN threads ON threads.id = helper_threads.thread_id
             WHERE helper_threads.parent_id = ?1 AND threads.archived_at IS NULL
               AND (threads.running_turn IS NOT NULL
                    OR threads.paused IS NOT NULL
                    OR EXISTS (SELECT 1 FROM working_helper_threads
                               WHERE thread_id = threads.id)
                    OR EXISTS (SELECT 1 FROM thread_messages
                               WHERE thread_id = threads.id
                                 AND status IN ('queued', 'submitting')))
             ORDER BY helper_threads.thread_id",
        )?;
        let helpers =
            statement.query_map([parent.as_str()], |row| Ok(ThreadId::new(row.get(0)?)))?;
        Ok(helpers.collect::<Result<_, _>>()?)
    }

    pub fn every_working_helper_thread(&self) -> Result<Vec<(ThreadId, ThreadId)>, StoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT parent_id, thread_id
             FROM helper_threads JOIN working_helper_threads USING (thread_id)
             ORDER BY parent_id, thread_id",
        )?;
        let helpers = statement.query_map([], |row| {
            Ok((ThreadId::new(row.get(0)?), ThreadId::new(row.get(1)?)))
        })?;
        Ok(helpers.collect::<Result<_, _>>()?)
    }
}

impl ThreadWrite<'_> {
    pub fn start_helper_thread(
        &mut self,
        helper: Helper,
    ) -> Result<HelperThreadStarted, StoreError> {
        self.require_active_thread()?;
        let is_new_work = self.transaction.execute(
            "INSERT OR IGNORE INTO working_helper_threads (thread_id) VALUES (?1)",
            [helper.id.as_str()],
        )? > 0;
        if !is_new_work {
            return Ok(HelperThreadStarted::Before);
        }
        self.append(ThreadEventBody::HelperStarted { helper })?;
        Ok(HelperThreadStarted::Now)
    }

    pub fn end_helper_thread(
        &mut self,
        helper: &ThreadId,
        when: EndHelperThread,
        end: HelperEnd,
        last_words: Option<ThreadEventBody>,
    ) -> Result<HelperThreadEnded, StoreError> {
        if when == EndHelperThread::WhenIdle && self.has_work(helper)? {
            return Ok(HelperThreadEnded::StillBusy);
        }
        let was_working = self.transaction.execute(
            "DELETE FROM working_helper_threads WHERE thread_id = ?1",
            [helper.as_str()],
        )? > 0;
        if !was_working {
            return Ok(HelperThreadEnded::Before);
        }
        if let Some(message) = last_words {
            self.append(message)?;
        }
        self.append(ThreadEventBody::HelperEnded {
            helper_id: HelperId::new(helper.as_str().to_owned()),
            end,
        })?;
        Ok(HelperThreadEnded::Now)
    }

    fn has_work(&self, thread_id: &ThreadId) -> Result<bool, StoreError> {
        Ok(self.transaction.query_row(
            "SELECT EXISTS (SELECT 1 FROM threads WHERE id = ?1 AND running_turn IS NOT NULL)
                 OR EXISTS (SELECT 1 FROM thread_messages
                            WHERE thread_id = ?1 AND status IN ('queued', 'submitting'))",
            [thread_id.as_str()],
            |row| row.get(0),
        )?)
    }
}

pub(crate) fn link(
    transaction: &Transaction<'_>,
    helper: &ThreadId,
    HelperOf { parent, kind }: &HelperOf,
) -> Result<(), StoreError> {
    transaction.execute(
        "INSERT INTO helper_threads (thread_id, parent_id, kind) VALUES (?1, ?2, ?3)",
        params![helper.as_str(), parent.as_str(), kind.as_str()],
    )?;
    Ok(())
}
