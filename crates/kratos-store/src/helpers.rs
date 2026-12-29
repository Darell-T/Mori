use kratos_protocol::{Helper, HelperEnd, HelperId, ThreadEventBody, ThreadId};
use rusqlite::params;

use crate::{Store, StoreError, ThreadWrite};

impl Store {
    pub fn threads_with_working_helpers(&self) -> Result<Vec<ThreadId>, StoreError> {
        let mut statement = self
            .connection
            .prepare_cached("SELECT DISTINCT thread_id FROM working_helpers")?;
        let threads = statement.query_map([], |row| Ok(ThreadId::new(row.get(0)?)))?;
        Ok(threads.collect::<Result<_, _>>()?)
    }
}

impl ThreadWrite<'_> {
    pub fn start_helper(&mut self, helper: Helper) -> Result<(), StoreError> {
        self.transaction.execute(
            "INSERT OR IGNORE INTO working_helpers (thread_id, helper_id) VALUES (?1, ?2)",
            params![self.thread_id().as_str(), helper.id.as_str()],
        )?;
        self.append(ThreadEventBody::HelperStarted { helper })
            .map(drop)
    }

    pub fn end_helper(&mut self, helper_id: HelperId, end: HelperEnd) -> Result<(), StoreError> {
        let was_working = self.transaction.execute(
            "DELETE FROM working_helpers WHERE thread_id = ?1 AND helper_id = ?2",
            params![self.thread_id().as_str(), helper_id.as_str()],
        )? > 0;
        if was_working {
            self.append(ThreadEventBody::HelperEnded { helper_id, end })?;
        }
        Ok(())
    }

    pub fn stop_working_helpers(&mut self) -> Result<(), StoreError> {
        for helper_id in self.working_helpers()? {
            self.end_helper(helper_id, HelperEnd::Stopped)?;
        }
        Ok(())
    }

    fn working_helpers(&self) -> Result<Vec<HelperId>, StoreError> {
        let mut statement = self.transaction.prepare_cached(
            "SELECT helper_id FROM working_helpers WHERE thread_id = ?1 ORDER BY helper_id",
        )?;
        let helpers = statement.query_map([self.thread_id().as_str()], |row| {
            Ok(HelperId::new(row.get(0)?))
        })?;
        Ok(helpers.collect::<Result<_, _>>()?)
    }
}
