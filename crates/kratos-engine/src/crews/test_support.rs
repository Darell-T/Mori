use std::num::NonZeroU8;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kratos_protocol::crews::{CrewMembers, CrewRole, CrewRules, CrewRun, CrewRunId, RosterSlotId};
use kratos_protocol::{
    CreateThread, Effort, Permission, Provider, RequiredText, ThreadId, WorkspaceId,
};
use kratos_store::{NewCrewRun, NewPlace};

use crate::crews::runner::{CrewLaunchConfig, CrewRunContext, RoleAssignment};
use crate::crews::tools::CrewToolRouter;
use crate::hub::Hub;
use crate::providers::Providers;
use crate::store_thread::StoreThread;
use crate::worktrees::Worktrees;

pub(super) fn sample_role(slot: &str, role: CrewRole, provider: Provider) -> RoleAssignment {
    RoleAssignment {
        slot_id: RosterSlotId::new(slot.to_owned()),
        role,
        provider,
        model: "test-model".to_owned(),
        effort: Effort::Medium,
    }
}

pub(super) fn sample_config(
    workspace_id: WorkspaceId,
    project: PathBuf,
    reviewer_provider: Provider,
) -> CrewLaunchConfig {
    CrewLaunchConfig {
        workspace_id,
        project,
        title: "Test".to_owned(),
        prompt: "Do work".to_owned(),
        crew_branch: "crew/test".to_owned(),
        permission: Permission::AskMe,
        rules: CrewRules::default(),
        orchestrator: sample_role("orch", CrewRole::Orchestrator, Provider::Claude),
        builder: sample_role("builder", CrewRole::Builder, Provider::Claude),
        reviewer: sample_role("reviewer", CrewRole::Reviewer, reviewer_provider),
    }
}

pub(super) fn seed_run(
    store: &mut kratos_store::Store,
    id: &str,
    path: &Path,
) -> (WorkspaceId, CrewRunId) {
    let workspace: kratos_protocol::CreateWorkspace = serde_json::from_value(serde_json::json!({
        "name": "repo",
        "path": path.to_string_lossy()
    }))
    .unwrap();
    let workspace = store.create_workspace(&workspace).unwrap();
    let run_id = CrewRunId::new(id.to_owned());
    store
        .create_crew_run(&NewCrewRun {
            id: run_id.clone(),
            workspace_id: workspace.id.clone(),
            title: "Test".to_owned(),
            prompt: "Do work".to_owned(),
            crew_branch: "crew/test".to_owned(),
            base_commit: "abc123".to_owned(),
            run_dir: path.to_string_lossy().into_owned(),
            run: CrewRun::start(CrewMembers::OrchestratorBuilderAndReviewer, NonZeroU8::MIN),
        })
        .unwrap();
    (workspace.id, run_id)
}

pub(super) fn test_context(dir: &Path) -> (CrewRunContext, std::thread::JoinHandle<()>) {
    let store = kratos_store::Store::open(dir).unwrap();
    let (store_thread, jobs) = crate::store_thread::channel();
    let worker = std::thread::spawn(move || jobs.run(store));
    let hub = Hub::new(store_thread.clone());
    let providers = Providers {
        codex: Err("disabled".to_owned()),
        claude: Err("disabled".to_owned()),
        antigravity: Err("Antigravity is not running in this test".to_owned()),
    };
    let worktrees = Arc::new(Worktrees::open(dir, "gh".into()).unwrap());
    let crew_tools = Arc::new(CrewToolRouter::new());
    let ctx = CrewRunContext {
        kratos_home: dir.to_path_buf(),
        store: store_thread,
        hub,
        providers,
        worktrees,
        crew_tools,
    };
    (ctx, worker)
}

pub(super) async fn create_test_thread(
    store: &StoreThread,
    workspace_id: &WorkspaceId,
    dir: &Path,
    title: &str,
) -> ThreadId {
    let req = CreateThread {
        workspace_id: workspace_id.clone(),
        title: RequiredText::new(title).unwrap(),
        provider: Provider::Claude,
        settings: None,
        place: None,
    };
    let path = dir.to_string_lossy().into_owned();
    store
        .call(move |store| {
            store.create_thread(
                &req,
                &NewPlace::Borrowed(kratos_store::Checkout {
                    path,
                    branch: None,
                    repository: String::new(),
                }),
            )
        })
        .await
        .unwrap()
        .id
}
