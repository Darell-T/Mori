#![deny(clippy::wildcard_enum_match_arm)]

mod agent_waits;
mod build_step;
mod checks;
mod contract_change;
mod decide_step;
mod disputes;
pub mod folders;
mod old_tests;
mod plan_step;
pub mod prompts;
pub mod restart;
mod review_step;
pub mod runner;
mod setup;
mod steps;
#[cfg(test)]
mod test_support;
pub mod tools;
mod turns;
mod usage_limits;
mod user_requests;

use kratos_protocol::ThreadId;
use kratos_store::{CrewMemberRecord, StoreError};

use crate::store_thread::StoreThread;

pub use folders::{
    BuilderWorktree, CheckFolder, CrewFolderError, CrewFolders, RoleCopy, RunFolder,
    builder_build_dir, role_copy_dir, run_dir, run_plan_path,
};
pub use restart::CrewRuns;
pub use runner::{
    CrewLaunchConfig, CrewRunContext, CrewRunResult, CrewRunner, CrewRunnerError, RoleAssignment,
};
pub use tools::{CrewToolAction, CrewToolEvent, CrewToolRouter, is_crew_tool, tools_for_role};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadKind {
    Normal,
    Crew(CrewMemberRecord),
}

impl ThreadKind {
    pub fn is_crew(&self) -> bool {
        matches!(self, ThreadKind::Crew(_))
    }
}

pub async fn thread_kind(
    store: &StoreThread,
    thread_id: &ThreadId,
) -> Result<ThreadKind, StoreError> {
    let lookup = thread_id.clone();
    match store
        .call(move |store| store.crew_member_by_thread(&lookup))
        .await?
    {
        Some(member) => Ok(ThreadKind::Crew(member)),
        None => Ok(ThreadKind::Normal),
    }
}
