use kratos_protocol::{
    ClaimHelperDelivery, CodeWriter, DeliveryOutcome, Helper, HelperDeliveryClaim, HelperEnd,
    HelperId, HelperKind, HelperModels, HelperOf, HelperRunId, HelperRunState, MessageId,
    MessageStatus, Seq, SetHelperModel, ThreadEventBody, ThreadId,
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
pub enum DeliveryClaim {
    Owned,
    Taken,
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
    pub fn code_writer(&self) -> Result<CodeWriter, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT writer FROM code_writer WHERE only_row = 1",
                [],
                |row| enum_column(row, 0, CodeWriter::ALL, CodeWriter::as_str, "code writer"),
            )
            .optional()?
            .unwrap_or_default())
    }

    pub fn set_code_writer(&self, code_writer: CodeWriter) -> Result<HelperModels, StoreError> {
        self.connection.execute(
            "INSERT INTO code_writer (only_row, writer) VALUES (1, ?1)
             ON CONFLICT (only_row) DO UPDATE SET writer = excluded.writer",
            [code_writer.as_str()],
        )?;
        self.helper_models()
    }

    pub fn lead_code_writer(&self, thread_id: &ThreadId) -> Result<Option<CodeWriter>, StoreError> {
        if self.helper_of(thread_id)?.is_none() && self.side_chat_of(thread_id)?.is_none() {
            Ok(Some(self.code_writer()?))
        } else {
            Ok(None)
        }
    }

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
        models.code_writer = self.code_writer()?;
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

    pub fn helper_run(&self, helper: &ThreadId) -> Result<Option<(HelperRunId, Seq)>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT run_id, started_after_seq FROM helper_runs WHERE thread_id = ?1",
                [helper.as_str()],
                |row| Ok((HelperRunId::new(row.get(0)?), Seq::new(row.get(1)?))),
            )
            .optional()?)
    }

    pub(crate) fn helper_run_state(&self, helper: &ThreadId) -> Result<HelperRunState, StoreError> {
        let is_working: bool = self.connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM working_helper_threads WHERE thread_id = ?1)",
            [helper.as_str()],
            |row| row.get(0),
        )?;
        Ok(if is_working {
            HelperRunState::Working
        } else {
            HelperRunState::NotWorking
        })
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
        run_id: &HelperRunId,
        started_after: Seq,
    ) -> Result<HelperThreadStarted, StoreError> {
        self.require_active_thread()?;
        let is_new_work = self.transaction.execute(
            "INSERT OR IGNORE INTO working_helper_threads (thread_id) VALUES (?1)",
            [helper.id.as_str()],
        )? > 0;
        if !is_new_work {
            return Ok(HelperThreadStarted::Before);
        }
        self.transaction.execute(
            "INSERT INTO helper_runs (thread_id, run_id, started_after_seq) VALUES (?1, ?2, ?3)
             ON CONFLICT (thread_id) DO UPDATE SET run_id = excluded.run_id,
                 started_after_seq = excluded.started_after_seq",
            params![helper.id.as_str(), run_id.as_str(), started_after.get()],
        )?;
        self.transaction.execute(
            "INSERT INTO helper_deliveries (thread_id, delivery_key, owner)
             VALUES (?1, ?2, 'unclaimed')",
            params![helper.id.as_str(), format!("run:{run_id}")],
        )?;
        self.append(ThreadEventBody::HelperStarted { helper })?;
        Ok(HelperThreadStarted::Now)
    }

    pub fn claim_helper_delivery_for_follow(
        &mut self,
        helper: &ThreadId,
        key: &str,
        message_id: &MessageId,
    ) -> Result<DeliveryClaim, StoreError> {
        let changed = self.transaction.execute(
            "INSERT INTO helper_deliveries (thread_id, delivery_key, owner, report_message_id)
             VALUES (?1, ?2, 'follow', ?3)
             ON CONFLICT (thread_id, delivery_key) DO UPDATE SET
                 owner = 'follow', report_message_id = excluded.report_message_id
             WHERE owner = 'unclaimed'",
            params![helper.as_str(), key, message_id.as_str()],
        )?;
        Ok(if changed == 0 {
            DeliveryClaim::Taken
        } else {
            DeliveryClaim::Owned
        })
    }

    pub fn cancel_helper_report_if_wait_claimed(
        &mut self,
        helper: &ThreadId,
        key: &str,
        message_id: &MessageId,
    ) -> Result<(), StoreError> {
        let is_waiting = self.transaction.query_row(
            "SELECT EXISTS (
                SELECT 1 FROM helper_deliveries d JOIN thread_messages m ON m.id = d.report_message_id
                WHERE d.thread_id = ?1 AND d.delivery_key = ?2 AND d.owner = 'wait'
                  AND m.thread_id = ?3 AND m.id = ?4 AND m.status IN ('queued', 'draft')
             )",
            params![helper.as_str(), key, self.thread_id().as_str(), message_id.as_str()],
            |row| row.get::<_, bool>(0),
        )?;
        if is_waiting {
            self.set_message_status(message_id, MessageStatus::Cancelled)?;
        }
        Ok(())
    }

    pub fn claim_helper_deliveries_for_wait(
        &mut self,
        claims: &[HelperDeliveryClaim],
    ) -> Result<Vec<DeliveryOutcome>, StoreError> {
        claims
            .iter()
            .map(|claim| self.claim_helper_delivery_for_wait(claim))
            .collect()
    }

    fn claim_helper_delivery_for_wait(
        &mut self,
        HelperDeliveryClaim { helper, delivery }: &HelperDeliveryClaim,
    ) -> Result<DeliveryOutcome, StoreError> {
        let key = match delivery {
            ClaimHelperDelivery::RunEnd { settled_seq } => {
                let Some(run_id) = self.run_settled_at(helper, *settled_seq)? else {
                    return Ok(DeliveryOutcome::NoSuchRun);
                };
                format!("run:{run_id}")
            }
            ClaimHelperDelivery::Question { question_id } => format!("question:{question_id}"),
        };
        let claimed: Option<Option<String>> = self
            .transaction
            .query_row(
                "INSERT INTO helper_deliveries (thread_id, delivery_key, owner)
                 VALUES (?1, ?2, 'wait')
                 ON CONFLICT (thread_id, delivery_key) DO UPDATE SET owner = 'wait'
                 WHERE owner = 'unclaimed'
                    OR (owner = 'follow' AND NOT EXISTS (
                            SELECT 1 FROM thread_messages m
                            WHERE m.thread_id = ?3 AND m.id = report_message_id
                              AND m.status NOT IN ('queued', 'draft', 'submitting')))
                 RETURNING report_message_id",
                params![helper.as_str(), key, self.thread_id().as_str()],
                |row| row.get(0),
            )
            .optional()?;
        let Some(report) = claimed else {
            return self.owner_that_kept(helper, &key);
        };
        if let Some(id) = report {
            self.cancel_helper_report_if_wait_claimed(helper, &key, &MessageId::new(id))?;
        }
        Ok(DeliveryOutcome::Claimed)
    }

    fn run_settled_at(
        &self,
        helper: &ThreadId,
        settled_seq: Seq,
    ) -> Result<Option<HelperRunId>, StoreError> {
        Ok(self
            .transaction
            .query_row(
                "SELECT run_id FROM helper_runs WHERE thread_id = ?1 AND started_after_seq <= ?2",
                params![helper.as_str(), settled_seq.get()],
                |row| Ok(HelperRunId::new(row.get(0)?)),
            )
            .optional()?)
    }

    fn owner_that_kept(&self, helper: &ThreadId, key: &str) -> Result<DeliveryOutcome, StoreError> {
        let is_a_waits: bool = self.transaction.query_row(
            "SELECT owner = 'wait' FROM helper_deliveries
             WHERE thread_id = ?1 AND delivery_key = ?2",
            params![helper.as_str(), key],
            |row| row.get(0),
        )?;
        Ok(if is_a_waits {
            DeliveryOutcome::AlreadyClaimedByWait
        } else {
            DeliveryOutcome::AlreadyDeliveredByFollow
        })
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
