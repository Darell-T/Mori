pub mod folders;
pub mod prompts;
pub mod runner;
pub mod tools;

use kratos_protocol::ThreadId;
use kratos_store::{CrewMemberRecord, StoreError};

use crate::store_thread::StoreThread;

pub use folders::{
    BuilderWorktree, CrewFolderError, CrewFolders, RoleCopy, RunFolder, builder_build_dir,
    run_spec_path,
};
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

    pub fn crew_member(&self) -> Option<&CrewMemberRecord> {
        match self {
            ThreadKind::Normal => None,
            ThreadKind::Crew(member) => Some(member),
        }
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
