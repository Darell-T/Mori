use rusqlite::{Connection, TransactionBehavior};

use crate::OpenError;

const STEPS: [&str; 25] = [
    include_str!("../migrations/0001_workspaces_and_threads.sql"),
    include_str!("../migrations/0002_codex_threads.sql"),
    include_str!("../migrations/0003_claude_threads.sql"),
    include_str!("../migrations/0004_plan_mode.sql"),
    include_str!("../migrations/0005_thread_sandbox_and_usage.sql"),
    include_str!("../migrations/0006_messages_from_threads.sql"),
    include_str!("../migrations/0007_report_format.sql"),
    include_str!("../migrations/0008_thread_places.sql"),
    include_str!("../migrations/0009_thread_lifecycle_invariants.sql"),
    include_str!("../migrations/0010_message_drafts.sql"),
    include_str!("../migrations/0011_thread_effort.sql"),
    include_str!("../migrations/0012_thread_effort_ultra.sql"),
    include_str!("../migrations/0013_tool_rules.sql"),
    include_str!("../migrations/0014_crews.sql"),
    include_str!("../migrations/0015_side_chats.sql"),
    include_str!("../migrations/0016_antigravity.sql"),
    include_str!("../migrations/0017_working_helpers.sql"),
    include_str!("../migrations/0018_helper_threads.sql"),
    include_str!("../migrations/0019_project_tests.sql"),
    include_str!("../migrations/0020_reviews.sql"),
    include_str!("../migrations/0021_advisor.sql"),
    include_str!("../migrations/0022_chat_changes.sql"),
    include_str!("../migrations/0023_helper_runs.sql"),
    include_str!("../migrations/0024_worktree_seeded_base.sql"),
    include_str!("../migrations/0025_code_writer.sql"),
];

pub const SCHEMA_VERSION: u32 = 25;
const _: () = assert!(STEPS.len() == SCHEMA_VERSION as usize);

pub(crate) fn schema_version(connection: &Connection) -> rusqlite::Result<u32> {
    connection.pragma_query_value(None, "user_version", |row| row.get(0))
}

pub(crate) fn migrate(connection: &mut Connection, from: u32) -> Result<(), OpenError> {
    if from < SCHEMA_VERSION {
        connection
            .pragma_update(None, "foreign_keys", "OFF")
            .map_err(|source| OpenError::Migration {
                version: from + 1,
                source,
            })?;
        for (index, step) in STEPS.iter().enumerate().skip(from as usize) {
            let version = index as u32 + 1;
            apply(connection, version, step)
                .map_err(|source| OpenError::Migration { version, source })?;
        }
        let broken = connection
            .prepare("PRAGMA foreign_key_check")
            .and_then(|mut statement| statement.exists([]))
            .map_err(|source| OpenError::Migration {
                version: SCHEMA_VERSION,
                source,
            })?;
        if broken {
            return Err(OpenError::Migration {
                version: SCHEMA_VERSION,
                source: rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY),
                    Some("migration left a dangling foreign key".to_owned()),
                ),
            });
        }
    }
    connection
        .pragma_update(None, "foreign_keys", "ON")
        .map_err(|source| OpenError::Migration {
            version: SCHEMA_VERSION,
            source,
        })?;
    Ok(())
}

fn apply(connection: &mut Connection, version: u32, step: &str) -> rusqlite::Result<()> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute_batch(step)?;
    transaction.pragma_update(None, "user_version", version)?;
    transaction.commit()
}
