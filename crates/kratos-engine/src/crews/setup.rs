use std::num::NonZeroU8;
use std::path::{Path, PathBuf};

use kratos_protocol::crews::{CrewFeedKind, CrewMembers, CrewRole, CrewRun, CrewRunId};
use kratos_protocol::{CreateThread, Provider, RequiredText, ThreadId, ThreadSettings};
use kratos_store::{NewCrewMember, NewCrewRun, NewFeedEntry, NewPlace, StoreError, StoredCrewRun};

use crate::crews::folders::{BuilderWorktree, CrewFolders, copies_root, validate_segment};
use crate::crews::prompts::{RepoRules, RosterMemberSummary};
use crate::crews::runner::{
    CODEX_MCP_WARNING, CrewLaunchConfig, CrewMembersRuntime, CrewRunContext, CrewRunnerError,
    CrewSetup, RoleAssignment, SavedPlan,
};
use crate::crews::turns::{RoleSession, path_text};
use crate::store_thread::StoreThread;

fn validate_launch_config(config: &CrewLaunchConfig) -> Result<(), CrewRunnerError> {
    if RequiredText::new(&config.title).is_none() {
        return Err(CrewRunnerError::Protocol(
            "crew title must not be blank".to_owned(),
        ));
    }
    if RequiredText::new(&config.prompt).is_none() {
        return Err(CrewRunnerError::Protocol(
            "crew prompt must not be blank".to_owned(),
        ));
    }
    if RequiredText::new(&config.crew_branch).is_none() {
        return Err(CrewRunnerError::Protocol(
            "crew branch must not be blank".to_owned(),
        ));
    }
    let roles = [&config.orchestrator, &config.builder, &config.reviewer];
    for role in roles {
        validate_segment("slot id", role.slot_id.as_str())?;
        if RequiredText::new(&role.model).is_none() {
            return Err(CrewRunnerError::Protocol(
                "role model must not be blank".to_owned(),
            ));
        }
    }
    let [orch, builder, reviewer] = roles;
    if orch.slot_id == builder.slot_id
        || orch.slot_id == reviewer.slot_id
        || builder.slot_id == reviewer.slot_id
    {
        return Err(CrewRunnerError::Protocol(
            "crew role slot ids must be distinct".to_owned(),
        ));
    }
    Ok(())
}

struct CreatedWorktree {
    id: kratos_protocol::WorktreeId,
    branch: String,
}

#[derive(Default)]
struct PartialSetup {
    worktree: Option<CreatedWorktree>,
    member_threads: Vec<ThreadId>,
}

async fn cleanup_partial_setup(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
    run_dir: &Path,
    project: &Path,
    base_commit: &str,
    partial: PartialSetup,
) {
    let delete_id = run_id.clone();
    let _ = ctx
        .store
        .call(move |store| store.delete_crew_run(&delete_id))
        .await;
    for thread_id in partial.member_threads {
        let _ = ctx.hub.write(thread_id, |write| write.archive()).await;
    }
    if let Some(created) = partial.worktree {
        ctx.worktrees.clean_up_unused(&ctx.store, created.id).await;
        let _ = ctx
            .worktrees
            .delete_unmoved_branch(project, &created.branch, base_commit)
            .await;
    }
    for role in [CrewRole::Orchestrator, CrewRole::Reviewer] {
        let copy = crate::crews::role_copy_dir(&ctx.kratos_home, run_id, role);
        let _ = ctx.worktrees.remove_detached_copy(project, &copy).await;
    }
    let _ = std::fs::remove_dir_all(run_dir);
    let _ = std::fs::remove_dir_all(copies_root(&ctx.kratos_home, run_id));
}

pub(super) async fn prepare_run(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
) -> Result<CrewSetup, CrewRunnerError> {
    validate_launch_config(config)?;
    ctx.worktrees
        .ensure_branch_free(&config.project, &config.crew_branch)
        .await?;
    let base_commit = ctx.worktrees.head_commit(&config.project).await?;
    let repository = ctx.worktrees.shared_dir(&config.project).await?;
    let run_id = CrewRunId::new(uuid::Uuid::new_v4().to_string());
    let folders = CrewFolders::new(
        ctx.kratos_home.clone(),
        run_id.clone(),
        config.project.clone(),
    )?;
    let run_folder = folders.ensure_run_folder()?;
    let stored_run =
        match create_run_record(ctx, config, run_id, &base_commit, run_folder.dir()).await {
            Ok(stored) => stored,
            Err(error) => {
                let _ = std::fs::remove_dir_all(run_folder.dir());
                return Err(error);
            }
        };
    let (builder_worktree, members) = populate_run_resources(
        ctx,
        config,
        &stored_run.id,
        &folders,
        &repository,
        &base_commit,
        run_folder.dir(),
    )
    .await?;
    let roster = vec![
        roster_summary(&config.orchestrator),
        roster_summary(&config.builder),
        roster_summary(&config.reviewer),
    ];
    Ok(CrewSetup {
        run_id: stored_run.id,
        run_folder,
        last_saved_plan: SavedPlan::Unsaved,
        base_commit,
        builder_worktree,
        folders,
        rules: RepoRules::load(&config.project),
        roster,
        members,
    })
}

async fn populate_run_resources(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    run_id: &CrewRunId,
    folders: &CrewFolders,
    repository: &str,
    base_commit: &str,
    run_dir: &Path,
) -> Result<(BuilderWorktree, CrewMembersRuntime), CrewRunnerError> {
    let mut partial = PartialSetup::default();
    let result = populate_run_resources_inner(
        ctx,
        config,
        run_id,
        folders,
        repository,
        base_commit,
        &mut partial,
    )
    .await;
    if result.is_err() {
        cleanup_partial_setup(ctx, run_id, run_dir, &config.project, base_commit, partial).await;
    }
    result
}

async fn populate_run_resources_inner(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    run_id: &CrewRunId,
    folders: &CrewFolders,
    repository: &str,
    base_commit: &str,
    partial: &mut PartialSetup,
) -> Result<(BuilderWorktree, CrewMembersRuntime), CrewRunnerError> {
    let (builder_worktree, orch_path, rev_path) =
        prepare_copies(ctx, config, folders, base_commit, partial).await?;
    let members = create_all_members(
        ctx,
        config,
        run_id,
        repository,
        &orch_path,
        &builder_worktree.worktree_id,
        &rev_path,
        partial,
    )
    .await?;
    record_codex_warning_if_needed(&ctx.store, run_id, config).await?;
    Ok((builder_worktree, members))
}

async fn prepare_copies(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    folders: &CrewFolders,
    base_commit: &str,
    partial: &mut PartialSetup,
) -> Result<(BuilderWorktree, PathBuf, PathBuf), CrewRunnerError> {
    let mut builder_worktree = folders
        .prepare_builder(
            &ctx.worktrees,
            &ctx.store,
            &config.builder.slot_id,
            &config.crew_branch,
        )
        .await?;
    let created = partial.worktree.insert(CreatedWorktree {
        id: builder_worktree.worktree_id.clone(),
        branch: builder_worktree.branch.clone(),
    });
    if builder_worktree.branch != config.crew_branch {
        ctx.worktrees
            .rename_branch(&builder_worktree.path, &config.crew_branch)
            .await?;
        created.branch.clone_from(&config.crew_branch);
        let wt_id = builder_worktree.worktree_id.clone();
        let branch = config.crew_branch.clone();
        ctx.store
            .call(move |store| store.update_worktree_branch(&wt_id, &branch))
            .await?;
        builder_worktree.branch = config.crew_branch.clone();
    }
    let orch_copy = folders
        .sync_orchestrator_copy(&ctx.worktrees, &config.crew_branch)
        .await?;
    let rev_copy = folders
        .sync_reviewer_copy(&ctx.worktrees, base_commit)
        .await?;
    Ok((builder_worktree, orch_copy.path, rev_copy.path))
}

#[expect(
    clippy::too_many_arguments,
    reason = "member setup threads run context, copy paths, and partial cleanup tracker"
)]
async fn create_all_members(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    run_id: &CrewRunId,
    repository: &str,
    orch_path: &Path,
    builder_worktree_id: &kratos_protocol::WorktreeId,
    rev_path: &Path,
    partial: &mut PartialSetup,
) -> Result<CrewMembersRuntime, CrewRunnerError> {
    let orch_thread = create_member_thread(
        ctx,
        config,
        run_id,
        &config.orchestrator,
        NewPlace::Borrowed(kratos_store::Checkout {
            path: path_text(orch_path),
            branch: None,
            repository: repository.to_owned(),
        }),
        partial,
    )
    .await?;
    let builder_thread = create_member_thread(
        ctx,
        config,
        run_id,
        &config.builder,
        NewPlace::Created(builder_worktree_id.clone()),
        partial,
    )
    .await?;
    let rev_thread = create_member_thread(
        ctx,
        config,
        run_id,
        &config.reviewer,
        NewPlace::Borrowed(kratos_store::Checkout {
            path: path_text(rev_path),
            branch: None,
            repository: repository.to_owned(),
        }),
        partial,
    )
    .await?;
    Ok(CrewMembersRuntime {
        orchestrator: RoleSession::new(orch_thread, config.orchestrator.clone()),
        builder: RoleSession::new(builder_thread, config.builder.clone()),
        reviewer: RoleSession::new(rev_thread, config.reviewer.clone()),
    })
}

async fn create_run_record(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    run_id: CrewRunId,
    base_commit: &str,
    run_dir: &Path,
) -> Result<StoredCrewRun, CrewRunnerError> {
    let new_run = NewCrewRun {
        id: run_id,
        workspace_id: config.workspace_id.clone(),
        title: config.title.clone(),
        prompt: config.prompt.clone(),
        crew_branch: config.crew_branch.clone(),
        base_commit: base_commit.to_owned(),
        run_dir: path_text(run_dir),
        run: CrewRun::start_with_rules(
            CrewMembers::OrchestratorBuilderAndReviewer,
            NonZeroU8::MIN,
            config.rules.clone(),
        ),
    };
    Ok(ctx
        .store
        .call(move |store| store.create_crew_run(&new_run))
        .await?)
}

async fn create_member_thread(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    run_id: &CrewRunId,
    assignment: &RoleAssignment,
    place: NewPlace,
    partial: &mut PartialSetup,
) -> Result<ThreadId, CrewRunnerError> {
    let title = RequiredText::new(&format!("{} ({})", config.title, assignment.role.as_str()))
        .ok_or_else(|| {
            CrewRunnerError::Protocol("crew thread title must not be blank".to_owned())
        })?;
    let model = RequiredText::new(&assignment.model)
        .ok_or_else(|| CrewRunnerError::Protocol("role model must not be blank".to_owned()))?;
    let request = CreateThread {
        workspace_id: config.workspace_id.clone(),
        title,
        provider: assignment.provider,
        settings: Some(ThreadSettings {
            model: Some(model),
            permission: config.permission,
            plan_mode: false,
            effort: Some(assignment.effort),
            ..ThreadSettings::default()
        }),
        place: None,
    };
    let thread = ctx
        .store
        .call(move |store| store.create_thread(&request, &place))
        .await?;
    partial.member_threads.push(thread.id.clone());
    let member = NewCrewMember {
        slot_id: assignment.slot_id.clone(),
        role: assignment.role,
        thread_id: thread.id.clone(),
    };
    let run_id = run_id.clone();
    ctx.store
        .call(move |store| store.add_crew_member(&run_id, &member).map(drop))
        .await?;
    Ok(thread.id)
}

async fn record_codex_warning_if_needed(
    store: &StoreThread,
    run_id: &CrewRunId,
    config: &CrewLaunchConfig,
) -> Result<(), CrewRunnerError> {
    let entries: Vec<NewFeedEntry> = [&config.orchestrator, &config.builder, &config.reviewer]
        .into_iter()
        .filter(|assignment| assignment.provider == Provider::Codex)
        .map(|assignment| NewFeedEntry {
            slot_id: assignment.slot_id.clone(),
            role: assignment.role,
            kind: CrewFeedKind::McpIsolationWarning,
            summary: CODEX_MCP_WARNING.to_owned(),
        })
        .collect();
    if entries.is_empty() {
        return Ok(());
    }
    let run_id = run_id.clone();
    store
        .call(move |store| {
            for entry in &entries {
                store.append_crew_feed(&run_id, entry)?;
            }
            Ok::<_, StoreError>(())
        })
        .await?;
    Ok(())
}

pub(super) fn roster_summary(assignment: &RoleAssignment) -> RosterMemberSummary {
    RosterMemberSummary {
        slot_id: assignment.slot_id.clone(),
        role: assignment.role,
        provider: assignment.provider,
        model: assignment.model.clone(),
        effort: assignment.effort,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use kratos_protocol::WorkspaceId;

    use crate::crews::folders::RunFolder;
    use crate::crews::test_support::{sample_config, seed_run, test_context};

    #[tokio::test]
    async fn codex_warning_is_recorded_only_for_codex_roles_with_plain_wording() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = kratos_store::Store::open(dir.path()).unwrap();
        let (ws_id, claude_run) = seed_run(&mut store, "run-claude", dir.path());
        let mixed_run = CrewRunId::new("run-mixed".to_owned());
        store
            .create_crew_run(&NewCrewRun {
                id: mixed_run.clone(),
                workspace_id: ws_id.clone(),
                title: "Mixed".to_owned(),
                prompt: "Do work".to_owned(),
                crew_branch: "crew/mixed".to_owned(),
                base_commit: "abc123".to_owned(),
                run_dir: dir.path().to_string_lossy().into_owned(),
                run: CrewRun::start(CrewMembers::OrchestratorBuilderAndReviewer, NonZeroU8::MIN),
            })
            .unwrap();
        let (store_thread, jobs) = crate::store_thread::channel();
        let worker = std::thread::spawn(move || jobs.run(store));

        let claude_cfg = sample_config(ws_id.clone(), dir.path().to_path_buf(), Provider::Claude);
        record_codex_warning_if_needed(&store_thread, &claude_run, &claude_cfg)
            .await
            .unwrap();
        let mixed_cfg = sample_config(ws_id, dir.path().to_path_buf(), Provider::Codex);
        record_codex_warning_if_needed(&store_thread, &mixed_run, &mixed_cfg)
            .await
            .unwrap();

        let (claude_feed, mixed_feed) = store_thread
            .call(move |store| {
                (
                    store.crew_feed(&claude_run).unwrap(),
                    store.crew_feed(&mixed_run).unwrap(),
                )
            })
            .await;
        drop(store_thread);
        worker.join().unwrap();

        assert!(claude_feed.is_empty());
        assert_eq!(mixed_feed.len(), 1);
        assert_eq!(mixed_feed[0].slot_id.as_str(), "reviewer");
        assert_eq!(mixed_feed[0].role, CrewRole::Reviewer);
        assert_eq!(mixed_feed[0].kind, CrewFeedKind::McpIsolationWarning);
        assert_eq!(mixed_feed[0].summary, CODEX_MCP_WARNING);
        assert!(!mixed_feed[0].summary.contains("MCP"));
    }

    fn git_in(dir: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn init_temp_repo(dir: &Path) -> String {
        git_in(dir, &["init", "-b", "main"]);
        git_in(dir, &["config", "user.name", "Test"]);
        git_in(dir, &["config", "user.email", "test@example.com"]);
        std::fs::write(dir.join("app.txt"), "base\n").unwrap();
        git_in(dir, &["add", "app.txt"]);
        git_in(dir, &["commit", "-m", "initial"]);
        git_in(dir, &["rev-parse", "HEAD"])
    }

    async fn assert_partial_setup_cleaned(
        ctx: &CrewRunContext,
        workspace_id: &WorkspaceId,
        run_id: &CrewRunId,
        run_dir: &Path,
        project: &Path,
    ) {
        let check_run = run_id.clone();
        let ws = workspace_id.clone();
        let (run_res, worktrees, threads) = ctx
            .store
            .call(move |store| {
                let threads = store
                    .list_threads(&ws)?
                    .into_iter()
                    .map(|thread| store.provider_thread(&thread.id))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok::<_, StoreError>((
                    store.crew_run(&check_run),
                    store.kratos_worktrees()?,
                    threads,
                ))
            })
            .await
            .unwrap();
        assert!(matches!(run_res, Err(StoreError::UnknownCrewRun(_))));
        assert!(worktrees.is_empty(), "leaked worktrees: {worktrees:?}");
        assert!(
            threads.iter().all(|thread| thread.lifecycle.is_archived()),
            "leaked active threads: {threads:?}"
        );
        assert!(!run_dir.exists(), "leaked run_dir: {}", run_dir.display());
        let copies = copies_root(&ctx.kratos_home, run_id);
        assert!(!copies.exists(), "leaked copies_root: {}", copies.display());
        let listed = git_in(project, &["worktree", "list", "--porcelain"]);
        let count = listed
            .lines()
            .filter(|l| l.starts_with("worktree "))
            .count();
        assert_eq!(count, 1, "stale git worktree entries left:\n{listed}");
    }

    struct MidSetupFixture {
        home: tempfile::TempDir,
        repo: tempfile::TempDir,
        base_commit: String,
        ctx: CrewRunContext,
        worker: std::thread::JoinHandle<()>,
        workspace_id: WorkspaceId,
        config: CrewLaunchConfig,
        run_id: CrewRunId,
        folders: CrewFolders,
        run_folder: RunFolder,
        repository: String,
    }

    impl MidSetupFixture {
        async fn new(run_id_text: &str) -> MidSetupFixture {
            let home = tempfile::tempdir().unwrap();
            let repo = tempfile::tempdir().unwrap();
            let base_commit = init_temp_repo(repo.path());
            let (ctx, worker) = test_context(home.path());
            let repo_path = repo.path().to_path_buf();
            let workspace = ctx
                .store
                .call(move |store| {
                    let req: kratos_protocol::CreateWorkspace =
                        serde_json::from_value(serde_json::json!({
                            "name": "repo",
                            "path": repo_path.to_string_lossy()
                        }))
                        .unwrap();
                    store.create_workspace(&req)
                })
                .await
                .unwrap();
            let config = sample_config(
                workspace.id.clone(),
                repo.path().to_path_buf(),
                Provider::Claude,
            );
            let run_id = CrewRunId::new(run_id_text.to_owned());
            let folders = CrewFolders::new(
                home.path().to_path_buf(),
                run_id.clone(),
                repo.path().to_path_buf(),
            )
            .unwrap();
            let run_folder = folders.ensure_run_folder().unwrap();
            let repository = ctx.worktrees.shared_dir(repo.path()).await.unwrap();
            create_run_record(
                &ctx,
                &config,
                run_id.clone(),
                &base_commit,
                run_folder.dir(),
            )
            .await
            .unwrap();
            MidSetupFixture {
                home,
                repo,
                base_commit,
                ctx,
                worker,
                workspace_id: workspace.id,
                config,
                run_id,
                folders,
                run_folder,
                repository,
            }
        }

        async fn run_populate(
            &self,
        ) -> Result<(BuilderWorktree, CrewMembersRuntime), CrewRunnerError> {
            populate_run_resources(
                &self.ctx,
                &self.config,
                &self.run_id,
                &self.folders,
                &self.repository,
                &self.base_commit,
                self.run_folder.dir(),
            )
            .await
        }

        fn finish(self) {
            drop(self.ctx);
            self.worker.join().unwrap();
        }
    }

    #[tokio::test]
    async fn populate_run_resources_cleans_up_worktree_threads_and_copies_on_mid_setup_failure() {
        for fail_on_member in [false, true] {
            let mut fixture = MidSetupFixture::new(if fail_on_member {
                "run-fail-member"
            } else {
                "run-fail-copy"
            })
            .await;

            if fail_on_member {
                fixture.config.reviewer.slot_id = fixture.config.builder.slot_id.clone();
            } else {
                let rev_blocker = crate::crews::role_copy_dir(
                    fixture.home.path(),
                    &fixture.run_id,
                    CrewRole::Reviewer,
                );
                std::fs::create_dir_all(rev_blocker.parent().unwrap()).unwrap();
                std::fs::write(&rev_blocker, "block-worktree-add").unwrap();
            }

            let err = fixture.run_populate().await;
            assert!(err.is_err(), "expected mid-setup failure");
            assert_partial_setup_cleaned(
                &fixture.ctx,
                &fixture.workspace_id,
                &fixture.run_id,
                fixture.run_folder.dir(),
                fixture.repo.path(),
            )
            .await;

            fixture.finish();
        }
    }

    #[tokio::test]
    async fn mid_setup_failure_preserves_unrelated_missing_worktree_entry() {
        let mut fixture = MidSetupFixture::new("run-preserve-unrelated").await;
        let unrelated_parent = tempfile::tempdir().unwrap();
        let unrelated = unrelated_parent.path().join("unplugged-wt");
        let unrelated_str = unrelated.to_string_lossy().into_owned();
        git_in(
            fixture.repo.path(),
            &["worktree", "add", "--detach", &unrelated_str],
        );
        let before = git_in(fixture.repo.path(), &["worktree", "list", "--porcelain"]);
        let unrelated_entry = before
            .lines()
            .find(|line| line.starts_with("worktree ") && line.ends_with("unplugged-wt"))
            .expect("expected unrelated worktree entry")
            .to_owned();
        std::fs::remove_dir_all(&unrelated).unwrap();

        fixture.config.reviewer.slot_id = fixture.config.builder.slot_id.clone();
        let err = fixture.run_populate().await;
        assert!(err.is_err(), "expected duplicate slot id failure");

        let after = git_in(fixture.repo.path(), &["worktree", "list", "--porcelain"]);
        let entries: Vec<&str> = after
            .lines()
            .filter(|line| line.starts_with("worktree "))
            .collect();
        assert!(
            entries.iter().any(|line| *line == unrelated_entry),
            "unrelated missing worktree entry was dropped:\n{after}"
        );
        let copies_marker = fixture.run_id.as_str();
        assert!(
            entries.iter().all(|line| !line.contains(copies_marker)),
            "crew copy worktree entries remained:\n{after}"
        );
        assert_eq!(entries.len(), 2, "unexpected worktree entries:\n{after}");

        fixture.finish();
    }

    #[tokio::test]
    async fn a_failed_setup_never_deletes_a_branch_it_did_not_create() {
        let fixture = MidSetupFixture::new("run-branch-taken").await;
        let repo = fixture.repo.path();
        git_in(repo, &["checkout", "-b", &fixture.config.crew_branch]);
        let before = git_in(repo, &["branch", "--list", "-v"]);

        let failed = fixture.run_populate().await;
        assert!(failed.is_err(), "the branch name is taken");
        assert_eq!(git_in(repo, &["branch", "--list", "-v"]), before);

        fixture.finish();
    }

    #[tokio::test]
    async fn a_branch_with_new_commits_is_not_deleted() {
        let fixture = MidSetupFixture::new("run-branch-moved").await;
        let repo = fixture.repo.path();
        git_in(repo, &["branch", "moved"]);
        git_in(repo, &["commit", "--allow-empty", "-m", "newer"]);
        git_in(repo, &["branch", "--force", "moved", "HEAD"]);

        let refused = fixture
            .ctx
            .worktrees
            .delete_unmoved_branch(repo, "moved", &fixture.base_commit)
            .await;
        assert!(refused.is_err());
        assert!(git_in(repo, &["branch", "--list", "moved"]).contains("moved"));

        fixture.finish();
    }

    #[tokio::test]
    async fn a_crew_can_be_started_again_under_the_same_branch_after_its_setup_failed() {
        let mut fixture = MidSetupFixture::new("run-branch-free").await;
        fixture.config.reviewer.slot_id = fixture.config.builder.slot_id.clone();
        let failed = fixture.run_populate().await;
        assert!(failed.is_err(), "two members share a slot");

        fixture
            .ctx
            .worktrees
            .ensure_branch_free(fixture.repo.path(), &fixture.config.crew_branch)
            .await
            .unwrap();

        fixture.finish();
    }
}
