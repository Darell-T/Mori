use std::num::NonZeroU32;

use kratos_protocol::crews::{
    BoardPostId, CrewBoardKind, CrewFeedKind, CrewMember, CrewRole, CrewRun, CrewRunId, CrewWork,
    FindingId, RosterSlotId, Round, RunState,
};
use kratos_protocol::{Seq, ThreadId, Timestamp, WorkspaceId};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

use crate::columns::{
    enum_column, required_column, timestamp_column, timestamp_now, to_column, unreadable,
};
use crate::{Store, StoreError, ThreadWrite};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewCrewRun {
    pub id: CrewRunId,
    pub workspace_id: WorkspaceId,
    pub title: String,
    pub prompt: String,
    pub crew_branch: String,
    pub base_commit: String,
    pub run_dir: String,
    pub run: CrewRun,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredCrewRun {
    pub id: CrewRunId,
    pub workspace_id: WorkspaceId,
    pub title: String,
    pub prompt: String,
    pub crew_branch: String,
    pub base_commit: String,
    pub run_dir: String,
    pub run: CrewRun,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug)]
pub struct UnreadableCrewRun {
    pub id: CrewRunId,
    pub error: StoreError,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredCrewStep {
    pub step: serde_json::Value,
    pub starts_after: Seq,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewCrewMember {
    pub slot_id: RosterSlotId,
    pub role: CrewRole,
    pub thread_id: ThreadId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrewMemberRecord {
    pub run_id: CrewRunId,
    pub slot_id: RosterSlotId,
    pub role: CrewRole,
    pub thread_id: ThreadId,
    pub created_at: Timestamp,
}

impl CrewMemberRecord {
    pub fn member(&self) -> CrewMember {
        CrewMember {
            run_id: self.run_id.clone(),
            role: self.role,
            slot_id: self.slot_id.clone(),
            thread_id: self.thread_id.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContractWrite {
    NewVersion(serde_json::Value),
    NoNewVersion,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContractVersion {
    pub run_id: CrewRunId,
    pub version: NonZeroU32,
    pub contract: serde_json::Value,
    pub created_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanVersion {
    pub run_id: CrewRunId,
    pub version: NonZeroU32,
    pub markdown: String,
    pub created_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewBoardItem {
    pub post_id: BoardPostId,
    pub author_slot: RosterSlotId,
    pub author_role: CrewRole,
    pub kind: CrewBoardKind,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrewBoardItem {
    pub run_id: CrewRunId,
    pub seq: Seq,
    pub post_id: BoardPostId,
    pub author_slot: RosterSlotId,
    pub author_role: CrewRole,
    pub kind: CrewBoardKind,
    pub body: String,
    pub created_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewCrewFinding {
    pub finding_id: FindingId,
    pub round: Round,
    pub payload: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrewFindingRecord {
    pub run_id: CrewRunId,
    pub finding_id: FindingId,
    pub round: Round,
    pub payload: serde_json::Value,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewFeedEntry {
    pub slot_id: RosterSlotId,
    pub role: CrewRole,
    pub kind: CrewFeedKind,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrewFeedEntry {
    pub run_id: CrewRunId,
    pub seq: Seq,
    pub slot_id: RosterSlotId,
    pub role: CrewRole,
    pub kind: CrewFeedKind,
    pub summary: String,
    pub created_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewCrewCommit {
    pub round: Round,
    pub commit_sha: String,
    pub slot_id: RosterSlotId,
    pub role: CrewRole,
    pub thread_id: ThreadId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrewCommitRecord {
    pub run_id: CrewRunId,
    pub round: Round,
    pub commit_sha: String,
    pub slot_id: RosterSlotId,
    pub role: CrewRole,
    pub thread_id: ThreadId,
    pub created_at: Timestamp,
}

const RUN_COLUMNS: &str = "id, workspace_id, title, prompt, crew_branch, base_commit, run_dir, run_state, created_at, updated_at";
const MEMBER_COLUMNS: &str = "run_id, slot_id, role, thread_id, created_at";

impl Store {
    pub fn create_crew_run(&mut self, new_run: &NewCrewRun) -> Result<StoredCrewRun, StoreError> {
        let now = timestamp_now()?;
        let stored = StoredCrewRun {
            id: new_run.id.clone(),
            workspace_id: new_run.workspace_id.clone(),
            title: new_run.title.clone(),
            prompt: new_run.prompt.clone(),
            crew_branch: new_run.crew_branch.clone(),
            base_commit: new_run.base_commit.clone(),
            run_dir: new_run.run_dir.clone(),
            run: new_run.run.clone(),
            created_at: now.clone(),
            updated_at: now,
        };
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_workspace_exists(&transaction, &stored.workspace_id)?;
        transaction.execute(
            "INSERT INTO crew_runs (id, workspace_id, title, prompt, crew_branch, base_commit,
               run_dir, run_state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                stored.id.as_str(),
                stored.workspace_id.as_str(),
                stored.title,
                stored.prompt,
                stored.crew_branch,
                stored.base_commit,
                stored.run_dir,
                to_column(&stored.run),
                stored.created_at.as_str(),
                stored.updated_at.as_str(),
            ],
        )?;
        transaction.commit()?;
        Ok(stored)
    }

    pub fn crew_run(&self, run_id: &CrewRunId) -> Result<StoredCrewRun, StoreError> {
        read_crew_run(&self.connection, run_id)
    }

    pub fn delete_crew_run(&mut self, run_id: &CrewRunId) -> Result<(), StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for sql in [
            "DELETE FROM crew_members WHERE run_id = ?1",
            "DELETE FROM crew_feed WHERE run_id = ?1",
            "DELETE FROM crew_plan_versions WHERE run_id = ?1",
            "DELETE FROM crew_contract_versions WHERE run_id = ?1",
            "DELETE FROM crew_board_items WHERE run_id = ?1",
            "DELETE FROM crew_findings WHERE run_id = ?1",
            "DELETE FROM crew_commits WHERE run_id = ?1",
            "DELETE FROM crew_base_tests WHERE run_id = ?1",
            "DELETE FROM crew_runs WHERE id = ?1",
        ] {
            transaction.execute(sql, [run_id.as_str()])?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn list_crew_runs(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Result<Vec<StoredCrewRun>, StoreError> {
        ensure_workspace_exists(&self.connection, workspace_id)?;
        let mut statement = self.connection.prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM crew_runs WHERE workspace_id = ?1 ORDER BY created_at, id"
        ))?;
        let rows = statement.query_map([workspace_id.as_str()], run_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn unfinished_crew_runs(
        &self,
    ) -> Result<Vec<Result<StoredCrewRun, UnreadableCrewRun>>, StoreError> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM crew_runs ORDER BY created_at, id"
        ))?;
        let rows = statement.query_map([], |row| {
            let id = CrewRunId::new(row.get(0)?);
            Ok(run_from_row(row).map_err(|error| UnreadableCrewRun {
                id,
                error: error.into(),
            }))
        })?;
        let mut runs = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        runs.retain(|run| run.as_ref().map_or(true, |stored| is_in_phase(&stored.run)));
        Ok(runs)
    }

    pub fn crew_step(&self, run_id: &CrewRunId) -> Result<StoredCrewStep, StoreError> {
        self.connection
            .query_row(
                "SELECT step, step_starts_after FROM crew_runs WHERE id = ?1",
                [run_id.as_str()],
                |row| {
                    Ok(StoredCrewStep {
                        step: required_column(row, 0)?,
                        starts_after: Seq::new(row.get(1)?),
                    })
                },
            )
            .optional()?
            .ok_or_else(|| StoreError::UnknownCrewRun(run_id.clone()))
    }

    pub fn save_crew_base_tests(
        &mut self,
        run_id: &CrewRunId,
        base_tests: &serde_json::Value,
    ) -> Result<(), StoreError> {
        ensure_run_exists(&self.connection, run_id)?;
        self.connection.execute(
            "INSERT INTO crew_base_tests (run_id, base_tests) VALUES (?1, ?2)
             ON CONFLICT (run_id) DO UPDATE SET base_tests = excluded.base_tests",
            params![run_id.as_str(), to_column(base_tests)],
        )?;
        Ok(())
    }

    pub fn crew_base_tests(
        &self,
        run_id: &CrewRunId,
    ) -> Result<Option<serde_json::Value>, StoreError> {
        ensure_run_exists(&self.connection, run_id)?;
        Ok(self
            .connection
            .query_row(
                "SELECT base_tests FROM crew_base_tests WHERE run_id = ?1",
                [run_id.as_str()],
                |row| required_column(row, 0),
            )
            .optional()?)
    }

    pub fn change_crew_contract<E>(
        &mut self,
        run_id: &CrewRunId,
        step: &serde_json::Value,
        write: &ContractWrite,
        entry: &NewFeedEntry,
        transition: impl FnOnce(&CrewRun) -> Result<CrewRun, E>,
    ) -> Result<Result<StoredCrewRun, E>, StoreError> {
        let now = timestamp_now()?;
        self.change_crew_run(run_id, transition, |transaction, _| {
            match write {
                ContractWrite::NewVersion(contract) => {
                    insert_contract_version(transaction, run_id, contract, &now)?;
                }
                ContractWrite::NoNewVersion => {}
            }
            insert_feed_entry(transaction, run_id, entry, &now)?;
            save_step(transaction, run_id, step)
        })
    }

    pub fn advance_crew_run<E>(
        &mut self,
        run_id: &CrewRunId,
        step: &serde_json::Value,
        transition: impl FnOnce(&CrewRun) -> Result<CrewRun, E>,
        entry_for: impl FnOnce(&CrewRun) -> Option<NewFeedEntry>,
    ) -> Result<Result<StoredCrewRun, E>, StoreError> {
        let now = timestamp_now()?;
        self.change_crew_run(run_id, transition, |transaction, next| {
            if let Some(entry) = entry_for(next) {
                insert_feed_entry(transaction, run_id, &entry, &now)?;
            }
            save_step(transaction, run_id, step)
        })
    }

    pub fn transition_crew_run_with_findings<E>(
        &mut self,
        run_id: &CrewRunId,
        findings: &[NewCrewFinding],
        entry: &NewFeedEntry,
        transition: impl FnOnce(&CrewRun) -> Result<CrewRun, E>,
    ) -> Result<Result<StoredCrewRun, E>, StoreError> {
        let now = timestamp_now()?;
        self.change_crew_run(run_id, transition, |transaction, _| {
            for finding in findings {
                upsert_finding_in_tx(transaction, run_id, finding, &now)?;
            }
            insert_feed_entry(transaction, run_id, entry, &now).map(drop)
        })
    }

    pub fn transition_crew_run_with_feed<E>(
        &mut self,
        run_id: &CrewRunId,
        entry: &NewFeedEntry,
        transition: impl FnOnce(&CrewRun) -> Result<CrewRun, E>,
    ) -> Result<Result<StoredCrewRun, E>, StoreError> {
        let now = timestamp_now()?;
        self.change_crew_run(run_id, transition, |transaction, _| {
            insert_feed_entry(transaction, run_id, entry, &now).map(drop)
        })
    }

    pub fn transition_crew_run<E>(
        &mut self,
        run_id: &CrewRunId,
        transition: impl FnOnce(&CrewRun) -> Result<CrewRun, E>,
    ) -> Result<Result<StoredCrewRun, E>, StoreError> {
        self.change_crew_run(run_id, transition, |_, _| Ok(()))
    }

    fn change_crew_run<E>(
        &mut self,
        run_id: &CrewRunId,
        transition: impl FnOnce(&CrewRun) -> Result<CrewRun, E>,
        also: impl FnOnce(&Transaction<'_>, &CrewRun) -> Result<(), StoreError>,
    ) -> Result<Result<StoredCrewRun, E>, StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut stored = read_crew_run(&transaction, run_id)?;
        let next = match transition(&stored.run) {
            Ok(next) => next,
            Err(refused) => return Ok(Err(refused)),
        };
        let now = timestamp_now()?;
        update_run_state(&transaction, run_id, &next, &now)?;
        also(&transaction, &next)?;
        transaction.commit()?;
        stored.run = next;
        stored.updated_at = now;
        Ok(Ok(stored))
    }

    pub fn add_crew_member(
        &mut self,
        run_id: &CrewRunId,
        member: &NewCrewMember,
    ) -> Result<CrewMemberRecord, StoreError> {
        let now = timestamp_now()?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_run_exists(&transaction, run_id)?;
        ensure_thread_exists(&transaction, &member.thread_id)?;
        transaction.execute(
            "INSERT INTO crew_members (run_id, slot_id, role, thread_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                run_id.as_str(),
                member.slot_id.as_str(),
                member.role.as_str(),
                member.thread_id.as_str(),
                now.as_str(),
            ],
        )?;
        transaction.commit()?;
        Ok(CrewMemberRecord {
            run_id: run_id.clone(),
            slot_id: member.slot_id.clone(),
            role: member.role,
            thread_id: member.thread_id.clone(),
            created_at: now,
        })
    }

    pub fn crew_members(&self, run_id: &CrewRunId) -> Result<Vec<CrewMemberRecord>, StoreError> {
        ensure_run_exists(&self.connection, run_id)?;
        let mut statement = self.connection.prepare(&format!(
            "SELECT {MEMBER_COLUMNS} FROM crew_members WHERE run_id = ?1 ORDER BY slot_id"
        ))?;
        let rows = statement.query_map([run_id.as_str()], member_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn crew_member_by_thread(
        &self,
        thread_id: &ThreadId,
    ) -> Result<Option<CrewMemberRecord>, StoreError> {
        self.connection
            .query_row(
                &format!("SELECT {MEMBER_COLUMNS} FROM crew_members WHERE thread_id = ?1"),
                [thread_id.as_str()],
                member_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn record_contract_version(
        &mut self,
        run_id: &CrewRunId,
        contract: &serde_json::Value,
    ) -> Result<ContractVersion, StoreError> {
        let now = timestamp_now()?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_run_exists(&transaction, run_id)?;
        let version = insert_contract_version(&transaction, run_id, contract, &now)?;
        transaction.commit()?;
        Ok(ContractVersion {
            run_id: run_id.clone(),
            version,
            contract: contract.clone(),
            created_at: now,
        })
    }

    pub fn contract_versions(
        &self,
        run_id: &CrewRunId,
    ) -> Result<Vec<ContractVersion>, StoreError> {
        ensure_run_exists(&self.connection, run_id)?;
        let mut statement = self.connection.prepare(
            "SELECT run_id, version, contract, created_at
             FROM crew_contract_versions WHERE run_id = ?1 ORDER BY version",
        )?;
        let rows = statement.query_map([run_id.as_str()], contract_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn record_plan_version(
        &mut self,
        run_id: &CrewRunId,
        markdown: &str,
    ) -> Result<PlanVersion, StoreError> {
        let now = timestamp_now()?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_run_exists(&transaction, run_id)?;
        let version = next_version(
            &transaction,
            "SELECT COALESCE(MAX(version), 0) + 1 FROM crew_plan_versions WHERE run_id = ?1",
            run_id,
        )?;
        transaction.execute(
            "INSERT INTO crew_plan_versions (run_id, version, markdown, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![run_id.as_str(), version.get(), markdown, now.as_str()],
        )?;
        transaction.commit()?;
        Ok(PlanVersion {
            run_id: run_id.clone(),
            version,
            markdown: markdown.to_owned(),
            created_at: now,
        })
    }

    pub fn plan_versions(&self, run_id: &CrewRunId) -> Result<Vec<PlanVersion>, StoreError> {
        ensure_run_exists(&self.connection, run_id)?;
        let mut statement = self.connection.prepare(
            "SELECT run_id, version, markdown, created_at
             FROM crew_plan_versions WHERE run_id = ?1 ORDER BY version",
        )?;
        let rows = statement.query_map([run_id.as_str()], plan_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn append_board_item(
        &mut self,
        run_id: &CrewRunId,
        item: &NewBoardItem,
    ) -> Result<CrewBoardItem, StoreError> {
        let now = timestamp_now()?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_run_exists(&transaction, run_id)?;
        let seq = next_seq(
            &transaction,
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM crew_board_items WHERE run_id = ?1",
            run_id,
        )?;
        transaction.execute(
            "INSERT INTO crew_board_items (run_id, seq, post_id, author_slot, author_role, kind, body, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                run_id.as_str(),
                seq.get(),
                item.post_id.as_str(),
                item.author_slot.as_str(),
                item.author_role.as_str(),
                item.kind.as_str(),
                item.body,
                now.as_str(),
            ],
        )?;
        transaction.commit()?;
        Ok(CrewBoardItem {
            run_id: run_id.clone(),
            seq,
            post_id: item.post_id.clone(),
            author_slot: item.author_slot.clone(),
            author_role: item.author_role,
            kind: item.kind,
            body: item.body.clone(),
            created_at: now,
        })
    }

    pub fn board_items(&self, run_id: &CrewRunId) -> Result<Vec<CrewBoardItem>, StoreError> {
        ensure_run_exists(&self.connection, run_id)?;
        let mut statement = self.connection.prepare(
            "SELECT run_id, seq, post_id, author_slot, author_role, kind, body, created_at
             FROM crew_board_items WHERE run_id = ?1 ORDER BY seq",
        )?;
        let rows = statement.query_map([run_id.as_str()], board_item_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn upsert_crew_finding(
        &mut self,
        run_id: &CrewRunId,
        finding: &NewCrewFinding,
    ) -> Result<CrewFindingRecord, StoreError> {
        let now = timestamp_now()?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_run_exists(&transaction, run_id)?;
        let saved = upsert_finding_in_tx(&transaction, run_id, finding, &now)?;
        transaction.commit()?;
        Ok(saved)
    }

    pub fn save_crew_findings(
        &mut self,
        run_id: &CrewRunId,
        findings: &[NewCrewFinding],
        feed_entry: &NewFeedEntry,
    ) -> Result<(), StoreError> {
        let now = timestamp_now()?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_run_exists(&transaction, run_id)?;
        for finding in findings {
            upsert_finding_in_tx(&transaction, run_id, finding, &now)?;
        }
        insert_feed_entry(&transaction, run_id, feed_entry, &now)?;
        transaction.commit()?;
        Ok(())
    }

    pub fn crew_findings(&self, run_id: &CrewRunId) -> Result<Vec<CrewFindingRecord>, StoreError> {
        ensure_run_exists(&self.connection, run_id)?;
        let mut statement = self.connection.prepare(
            "SELECT run_id, finding_id, round, payload, created_at, updated_at
             FROM crew_findings WHERE run_id = ?1
             ORDER BY CAST(SUBSTR(finding_id, 2) AS INTEGER), finding_id",
        )?;
        let rows = statement.query_map([run_id.as_str()], finding_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn append_crew_feed(
        &mut self,
        run_id: &CrewRunId,
        entry: &NewFeedEntry,
    ) -> Result<CrewFeedEntry, StoreError> {
        let now = timestamp_now()?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_run_exists(&transaction, run_id)?;
        let saved = insert_feed_entry(&transaction, run_id, entry, &now)?;
        transaction.commit()?;
        Ok(saved)
    }

    pub fn crew_feed(&self, run_id: &CrewRunId) -> Result<Vec<CrewFeedEntry>, StoreError> {
        ensure_run_exists(&self.connection, run_id)?;
        let mut statement = self.connection.prepare(
            "SELECT run_id, seq, slot_id, role, kind, summary, created_at
             FROM crew_feed WHERE run_id = ?1 ORDER BY seq",
        )?;
        let rows = statement.query_map([run_id.as_str()], feed_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn record_crew_commit(
        &mut self,
        run_id: &CrewRunId,
        commit: &NewCrewCommit,
    ) -> Result<CrewCommitRecord, StoreError> {
        let now = timestamp_now()?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_run_exists(&transaction, run_id)?;
        ensure_thread_exists(&transaction, &commit.thread_id)?;
        transaction.execute(
            "INSERT INTO crew_commits (run_id, round, commit_sha, slot_id, role, thread_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (run_id, round) DO UPDATE SET
               commit_sha = excluded.commit_sha,
               slot_id = excluded.slot_id,
               role = excluded.role,
               thread_id = excluded.thread_id,
               created_at = excluded.created_at",
            params![
                run_id.as_str(),
                u32::from(commit.round.get()),
                commit.commit_sha,
                commit.slot_id.as_str(),
                commit.role.as_str(),
                commit.thread_id.as_str(),
                now.as_str(),
            ],
        )?;
        transaction.commit()?;
        Ok(CrewCommitRecord {
            run_id: run_id.clone(),
            round: commit.round,
            commit_sha: commit.commit_sha.clone(),
            slot_id: commit.slot_id.clone(),
            role: commit.role,
            thread_id: commit.thread_id.clone(),
            created_at: now,
        })
    }

    pub fn crew_commits(&self, run_id: &CrewRunId) -> Result<Vec<CrewCommitRecord>, StoreError> {
        ensure_run_exists(&self.connection, run_id)?;
        let mut statement = self.connection.prepare(
            "SELECT run_id, round, commit_sha, slot_id, role, thread_id, created_at
             FROM crew_commits WHERE run_id = ?1 ORDER BY round",
        )?;
        let rows = statement.query_map([run_id.as_str()], commit_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }
}

fn is_in_phase(run: &CrewRun) -> bool {
    matches!(
        run.state,
        RunState::NoPrYet(CrewWork::InPhase(_))
            | RunState::PrOpen {
                work: CrewWork::InPhase(_),
                ..
            }
    )
}

fn ensure_exists(connection: &Connection, sql: &str, id: &str) -> rusqlite::Result<bool> {
    connection.query_row(sql, [id], |row| row.get(0))
}

impl ThreadWrite<'_> {
    pub fn append_crew_feed(
        &mut self,
        run_id: &CrewRunId,
        entry: &NewFeedEntry,
    ) -> Result<CrewFeedEntry, StoreError> {
        ensure_run_exists(&self.transaction, run_id)?;
        insert_feed_entry(&self.transaction, run_id, entry, self.at())
    }
}

fn insert_feed_entry(
    transaction: &Transaction<'_>,
    run_id: &CrewRunId,
    entry: &NewFeedEntry,
    now: &Timestamp,
) -> Result<CrewFeedEntry, StoreError> {
    let seq = next_seq(
        transaction,
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM crew_feed WHERE run_id = ?1",
        run_id,
    )?;
    transaction.execute(
        "INSERT INTO crew_feed (run_id, seq, slot_id, role, kind, summary, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            run_id.as_str(),
            seq.get(),
            entry.slot_id.as_str(),
            entry.role.as_str(),
            entry.kind.as_str(),
            entry.summary,
            now.as_str(),
        ],
    )?;
    Ok(CrewFeedEntry {
        run_id: run_id.clone(),
        seq,
        slot_id: entry.slot_id.clone(),
        role: entry.role,
        kind: entry.kind,
        summary: entry.summary.clone(),
        created_at: now.clone(),
    })
}

fn upsert_finding_in_tx(
    connection: &Connection,
    run_id: &CrewRunId,
    finding: &NewCrewFinding,
    now: &Timestamp,
) -> Result<CrewFindingRecord, StoreError> {
    let (round, created_at) = connection.query_row(
        "INSERT INTO crew_findings (run_id, finding_id, round, payload, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)
         ON CONFLICT (run_id, finding_id) DO UPDATE SET
           round = excluded.round,
           payload = excluded.payload,
           updated_at = excluded.updated_at
         RETURNING round, created_at",
        params![
            run_id.as_str(),
            finding.finding_id.to_string(),
            u32::from(finding.round.get()),
            to_column(&finding.payload),
            now.as_str(),
        ],
        |row| {
            Ok((
                round_column(row, 0)?,
                timestamp_column(row, 1, "created_at")?,
            ))
        },
    )?;
    Ok(CrewFindingRecord {
        run_id: run_id.clone(),
        finding_id: finding.finding_id,
        round,
        payload: finding.payload.clone(),
        created_at,
        updated_at: now.clone(),
    })
}

fn ensure_workspace_exists(
    connection: &Connection,
    workspace_id: &WorkspaceId,
) -> Result<(), StoreError> {
    if ensure_exists(
        connection,
        "SELECT EXISTS (SELECT 1 FROM workspaces WHERE id = ?1)",
        workspace_id.as_str(),
    )? {
        Ok(())
    } else {
        Err(StoreError::UnknownWorkspace(workspace_id.clone()))
    }
}

fn ensure_run_exists(connection: &Connection, run_id: &CrewRunId) -> Result<(), StoreError> {
    if ensure_exists(
        connection,
        "SELECT EXISTS (SELECT 1 FROM crew_runs WHERE id = ?1)",
        run_id.as_str(),
    )? {
        Ok(())
    } else {
        Err(StoreError::UnknownCrewRun(run_id.clone()))
    }
}

fn ensure_thread_exists(connection: &Connection, thread_id: &ThreadId) -> Result<(), StoreError> {
    if ensure_exists(
        connection,
        "SELECT EXISTS (SELECT 1 FROM threads WHERE id = ?1)",
        thread_id.as_str(),
    )? {
        Ok(())
    } else {
        Err(StoreError::UnknownThread(thread_id.clone()))
    }
}

fn read_crew_run(connection: &Connection, run_id: &CrewRunId) -> Result<StoredCrewRun, StoreError> {
    connection
        .query_row(
            &format!("SELECT {RUN_COLUMNS} FROM crew_runs WHERE id = ?1"),
            [run_id.as_str()],
            run_from_row,
        )
        .optional()?
        .ok_or_else(|| StoreError::UnknownCrewRun(run_id.clone()))
}

fn update_run_state(
    connection: &Connection,
    run_id: &CrewRunId,
    run: &CrewRun,
    now: &Timestamp,
) -> rusqlite::Result<()> {
    connection.execute(
        "UPDATE crew_runs SET run_state = ?1, updated_at = ?2 WHERE id = ?3",
        params![to_column(run), now.as_str(), run_id.as_str()],
    )?;
    Ok(())
}

fn next_version(
    connection: &Connection,
    sql: &str,
    run_id: &CrewRunId,
) -> Result<NonZeroU32, StoreError> {
    let raw: i64 = connection.query_row(sql, [run_id.as_str()], |row| row.get(0))?;
    u32::try_from(raw)
        .ok()
        .and_then(NonZeroU32::new)
        .ok_or_else(|| unreadable(0, format!("version out of range: {raw}")).into())
}

fn next_seq(connection: &Connection, sql: &str, run_id: &CrewRunId) -> Result<Seq, StoreError> {
    let raw: i64 = connection.query_row(sql, [run_id.as_str()], |row| row.get(0))?;
    u64::try_from(raw)
        .map(Seq::new)
        .map_err(|_| unreadable(0, format!("sequence out of range: {raw}")).into())
}

fn nonzero_u32_column(row: &Row<'_>, index: usize, column: &str) -> rusqlite::Result<NonZeroU32> {
    let raw: i64 = row.get(index)?;
    u32::try_from(raw)
        .ok()
        .and_then(NonZeroU32::new)
        .ok_or_else(|| {
            unreadable(
                index,
                format!("column {column}: invalid positive integer {raw}"),
            )
        })
}

fn round_column(row: &Row<'_>, index: usize) -> rusqlite::Result<Round> {
    let raw: i64 = row.get(index)?;
    u8::try_from(raw)
        .ok()
        .and_then(Round::new)
        .ok_or_else(|| unreadable(index, format!("column round: invalid round {raw}")))
}

fn finding_id_column(row: &Row<'_>, index: usize) -> rusqlite::Result<FindingId> {
    let text: String = row.get(index)?;
    text.parse()
        .map_err(|error| unreadable(index, format!("column finding_id: {error}")))
}

pub(crate) fn seq_column(row: &Row<'_>, index: usize) -> rusqlite::Result<Seq> {
    let raw: i64 = row.get(index)?;
    u64::try_from(raw)
        .map(Seq::new)
        .map_err(|_| unreadable(index, format!("column seq: invalid sequence {raw}")))
}

fn run_from_row(row: &Row<'_>) -> rusqlite::Result<StoredCrewRun> {
    let texts = (0..7)
        .map(|index| row.get::<_, String>(index))
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let [
        id,
        workspace_id,
        title,
        prompt,
        crew_branch,
        base_commit,
        run_dir,
    ]: [String; 7] = texts
        .try_into()
        .map_err(|_| unreadable(0, "expected seven text columns".to_owned()))?;
    Ok(StoredCrewRun {
        id: CrewRunId::new(id),
        workspace_id: WorkspaceId::new(workspace_id),
        title,
        prompt,
        crew_branch,
        base_commit,
        run_dir,
        run: required_column(row, 7)?,
        created_at: timestamp_column(row, 8, "created_at")?,
        updated_at: timestamp_column(row, 9, "updated_at")?,
    })
}

fn member_from_row(row: &Row<'_>) -> rusqlite::Result<CrewMemberRecord> {
    Ok(CrewMemberRecord {
        run_id: CrewRunId::new(row.get(0)?),
        slot_id: RosterSlotId::new(row.get(1)?),
        role: enum_column(row, 2, CrewRole::ALL, CrewRole::as_str, "crew role")?,
        thread_id: ThreadId::new(row.get(3)?),
        created_at: timestamp_column(row, 4, "created_at")?,
    })
}

fn insert_contract_version(
    transaction: &Transaction<'_>,
    run_id: &CrewRunId,
    contract: &serde_json::Value,
    now: &Timestamp,
) -> Result<NonZeroU32, StoreError> {
    let version = next_version(
        transaction,
        "SELECT COALESCE(MAX(version), 0) + 1 FROM crew_contract_versions WHERE run_id = ?1",
        run_id,
    )?;
    transaction.execute(
        "INSERT INTO crew_contract_versions (run_id, version, contract, created_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            run_id.as_str(),
            version.get(),
            to_column(contract),
            now.as_str()
        ],
    )?;
    Ok(version)
}

fn save_step(
    transaction: &Transaction<'_>,
    run_id: &CrewRunId,
    step: &serde_json::Value,
) -> Result<(), StoreError> {
    transaction.execute(
        "UPDATE crew_runs SET step = ?1, step_starts_after =
           (SELECT COALESCE(MAX(seq), 0) FROM crew_feed WHERE run_id = ?2)
         WHERE id = ?2",
        params![to_column(step), run_id.as_str()],
    )?;
    Ok(())
}

fn contract_from_row(row: &Row<'_>) -> rusqlite::Result<ContractVersion> {
    Ok(ContractVersion {
        run_id: CrewRunId::new(row.get(0)?),
        version: nonzero_u32_column(row, 1, "version")?,
        contract: required_column(row, 2)?,
        created_at: timestamp_column(row, 3, "created_at")?,
    })
}

fn plan_from_row(row: &Row<'_>) -> rusqlite::Result<PlanVersion> {
    Ok(PlanVersion {
        run_id: CrewRunId::new(row.get(0)?),
        version: nonzero_u32_column(row, 1, "version")?,
        markdown: row.get(2)?,
        created_at: timestamp_column(row, 3, "created_at")?,
    })
}

fn board_item_from_row(row: &Row<'_>) -> rusqlite::Result<CrewBoardItem> {
    Ok(CrewBoardItem {
        run_id: CrewRunId::new(row.get(0)?),
        seq: seq_column(row, 1)?,
        post_id: BoardPostId::new(row.get(2)?),
        author_slot: RosterSlotId::new(row.get(3)?),
        author_role: enum_column(row, 4, CrewRole::ALL, CrewRole::as_str, "crew role")?,
        kind: enum_column(
            row,
            5,
            CrewBoardKind::ALL,
            CrewBoardKind::as_str,
            "crew board kind",
        )?,
        body: row.get(6)?,
        created_at: timestamp_column(row, 7, "created_at")?,
    })
}

fn finding_from_row(row: &Row<'_>) -> rusqlite::Result<CrewFindingRecord> {
    Ok(CrewFindingRecord {
        run_id: CrewRunId::new(row.get(0)?),
        finding_id: finding_id_column(row, 1)?,
        round: round_column(row, 2)?,
        payload: required_column(row, 3)?,
        created_at: timestamp_column(row, 4, "created_at")?,
        updated_at: timestamp_column(row, 5, "updated_at")?,
    })
}

fn feed_from_row(row: &Row<'_>) -> rusqlite::Result<CrewFeedEntry> {
    Ok(CrewFeedEntry {
        run_id: CrewRunId::new(row.get(0)?),
        seq: seq_column(row, 1)?,
        slot_id: RosterSlotId::new(row.get(2)?),
        role: enum_column(row, 3, CrewRole::ALL, CrewRole::as_str, "crew role")?,
        kind: enum_column(
            row,
            4,
            CrewFeedKind::ALL,
            CrewFeedKind::as_str,
            "crew feed kind",
        )?,
        summary: row.get(5)?,
        created_at: timestamp_column(row, 6, "created_at")?,
    })
}

fn commit_from_row(row: &Row<'_>) -> rusqlite::Result<CrewCommitRecord> {
    Ok(CrewCommitRecord {
        run_id: CrewRunId::new(row.get(0)?),
        round: round_column(row, 1)?,
        commit_sha: row.get(2)?,
        slot_id: RosterSlotId::new(row.get(3)?),
        role: enum_column(row, 4, CrewRole::ALL, CrewRole::as_str, "crew role")?,
        thread_id: ThreadId::new(row.get(5)?),
        created_at: timestamp_column(row, 6, "created_at")?,
    })
}
