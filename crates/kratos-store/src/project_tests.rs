use kratos_protocol::{RequiredText, RunTestsWhen, SetProjectTests, WorkspaceId};
use rusqlite::{OptionalExtension as _, params};

use crate::columns::enum_column;
use crate::{Store, StoreError};

impl Store {
    pub fn project_tests(&self, workspace_id: &WorkspaceId) -> Result<SetProjectTests, StoreError> {
        let saved = self
            .connection
            .query_row(
                "SELECT command, run_when FROM project_tests WHERE workspace_id = ?1",
                [workspace_id.as_str()],
                |row| {
                    Ok(SetProjectTests {
                        test_command: row
                            .get::<_, Option<String>>(0)?
                            .and_then(|command| RequiredText::new(&command)),
                        run_when: enum_column(
                            row,
                            1,
                            RunTestsWhen::ALL,
                            RunTestsWhen::as_str,
                            "time to run tests",
                        )?,
                    })
                },
            )
            .optional()?;
        Ok(saved.unwrap_or(SetProjectTests {
            test_command: None,
            run_when: RunTestsWhen::default(),
        }))
    }

    pub fn set_project_tests(
        &self,
        workspace_id: &WorkspaceId,
        chosen: &SetProjectTests,
    ) -> Result<(), StoreError> {
        self.workspace(workspace_id)?;
        self.connection.execute(
            "INSERT INTO project_tests (workspace_id, command, run_when) VALUES (?1, ?2, ?3)
             ON CONFLICT (workspace_id) DO UPDATE
             SET command = excluded.command, run_when = excluded.run_when",
            params![
                workspace_id.as_str(),
                chosen.test_command.as_ref().map(RequiredText::as_str),
                chosen.run_when.as_str()
            ],
        )?;
        Ok(())
    }
}
