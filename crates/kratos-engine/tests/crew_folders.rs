use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::Command;

use kratos_engine::crews::{CrewFolderError, CrewFolders, RunFolder};
use kratos_engine::store_thread::{StoreThread, channel};
use kratos_engine::worktrees::Worktrees;
use kratos_protocol::crews::{CrewRole, CrewRunId, RosterSlotId};
use kratos_store::Store;
use tempfile::TempDir;

fn git(folder: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed in {}: {}",
        folder.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn init_repo(dir: &Path) -> String {
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    fs::write(dir.join(".gitignore"), "target/\n").unwrap();
    fs::write(dir.join("file.txt"), "v1").unwrap();
    fs::write(dir.join("app.txt"), "base").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "c1"]);
    git(dir, &["rev-parse", "HEAD"])
}

fn commit_file(dir: &Path, name: &str, content: &str, message: &str) -> String {
    fs::write(dir.join(name), content).unwrap();
    git(dir, &["add", name]);
    git(dir, &["commit", "-m", message]);
    git(dir, &["rev-parse", "HEAD"])
}

fn start_store(home: &Path) -> (StoreThread, std::thread::JoinHandle<()>) {
    let store = Store::open(home).unwrap();
    let (store_thread, jobs) = channel();
    let handle = std::thread::spawn(move || jobs.run(store));
    (store_thread, handle)
}

#[tokio::test]
async fn the_reviewer_copy_is_at_the_round_commit() {
    let home: TempDir = tempfile::tempdir().unwrap();
    let repo: TempDir = tempfile::tempdir().unwrap();
    let _c1 = init_repo(repo.path());
    let c2 = commit_file(repo.path(), "file.txt", "v2", "c2");
    let c3 = commit_file(repo.path(), "file.txt", "v3", "c3");

    let worktrees = Worktrees::open(home.path(), OsString::from("gh")).unwrap();
    let run_id = CrewRunId::new("run-reviewer".to_owned());
    let folders = CrewFolders::new(
        home.path().to_path_buf(),
        run_id.clone(),
        repo.path().to_path_buf(),
    )
    .unwrap();

    let run_folder = folders.ensure_run_folder().unwrap();
    assert_eq!(
        run_folder.dir(),
        home.path().join("crews").join(run_id.as_str())
    );
    let entries: Vec<String> = fs::read_dir(run_folder.dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["spec.md".to_owned()]);

    let review_c2 = folders.sync_reviewer_copy(&worktrees, &c2).await.unwrap();
    assert_eq!(review_c2.role, CrewRole::Reviewer);
    assert_eq!(review_c2.commit, c2);
    assert_ne!(review_c2.path, repo.path());
    assert_eq!(git(&review_c2.path, &["rev-parse", "HEAD"]), c2);
    assert_eq!(
        fs::read_to_string(review_c2.path.join("file.txt")).unwrap(),
        "v2"
    );

    let review_c3 = folders.sync_reviewer_copy(&worktrees, &c3).await.unwrap();
    assert_eq!(review_c3.commit, c3);
    assert_eq!(review_c3.path, review_c2.path);
    assert_eq!(git(&review_c3.path, &["rev-parse", "HEAD"]), c3);
    assert_eq!(
        fs::read_to_string(review_c3.path.join("file.txt")).unwrap(),
        "v3"
    );
}

#[tokio::test]
async fn the_orchestrator_copy_follows_the_crew_branch() {
    let home: TempDir = tempfile::tempdir().unwrap();
    let repo: TempDir = tempfile::tempdir().unwrap();
    let c1 = init_repo(repo.path());
    let (store, handle) = start_store(home.path());
    let worktrees = Worktrees::open(home.path(), OsString::from("gh")).unwrap();

    let folders = CrewFolders::new(
        home.path().to_path_buf(),
        CrewRunId::new("run-orch".to_owned()),
        repo.path().to_path_buf(),
    )
    .unwrap();
    let builder = folders
        .prepare_builder(
            &worktrees,
            &store,
            &RosterSlotId::new("builder-1".to_owned()),
            "Crew feature",
        )
        .await
        .unwrap();

    let copy1 = folders
        .sync_orchestrator_copy(&worktrees, &builder.branch)
        .await
        .unwrap();
    assert_eq!(copy1.role, CrewRole::Orchestrator);
    assert_eq!(copy1.commit, c1);
    assert_eq!(git(&copy1.path, &["rev-parse", "HEAD"]), c1);
    assert_eq!(
        fs::read_to_string(copy1.path.join("app.txt")).unwrap(),
        "base"
    );

    fs::create_dir_all(copy1.path.join("target")).unwrap();
    fs::write(copy1.path.join("target").join("cached.bin"), "keep-me").unwrap();
    fs::write(copy1.path.join("stray.tmp"), "drop-me").unwrap();

    let c2 = commit_file(&builder.path, "app.txt", "round-1", "r1");
    let copy2 = folders
        .sync_orchestrator_copy(&worktrees, &builder.branch)
        .await
        .unwrap();
    assert_eq!(copy2.commit, c2);
    assert_eq!(git(&copy2.path, &["rev-parse", "HEAD"]), c2);
    assert_eq!(
        fs::read_to_string(copy2.path.join("app.txt")).unwrap(),
        "round-1"
    );
    assert!(!copy2.path.join("stray.tmp").exists());
    assert_eq!(
        fs::read_to_string(copy2.path.join("target").join("cached.bin")).unwrap(),
        "keep-me"
    );

    drop(store);
    handle.join().unwrap();
}

#[tokio::test]
async fn each_builder_worktree_gets_its_own_build_folder() {
    let home: TempDir = tempfile::tempdir().unwrap();
    let repo: TempDir = tempfile::tempdir().unwrap();
    let c1 = init_repo(repo.path());
    let (store, handle) = start_store(home.path());
    let worktrees = Worktrees::open(home.path(), OsString::from("gh")).unwrap();

    let run_id = CrewRunId::new("run-builds".to_owned());
    let folders = CrewFolders::new(
        home.path().to_path_buf(),
        run_id.clone(),
        repo.path().to_path_buf(),
    )
    .unwrap();
    let run_folder = folders.ensure_run_folder().unwrap();

    let b1 = folders
        .prepare_builder(
            &worktrees,
            &store,
            &RosterSlotId::new("builder-1".to_owned()),
            "Part one",
        )
        .await
        .unwrap();
    let b2 = folders
        .prepare_builder(
            &worktrees,
            &store,
            &RosterSlotId::new("builder-2".to_owned()),
            "Part two",
        )
        .await
        .unwrap();
    let orch = folders
        .sync_orchestrator_copy(&worktrees, &b1.branch)
        .await
        .unwrap();
    let rev = folders.sync_reviewer_copy(&worktrees, &c1).await.unwrap();

    let work_dirs: HashSet<_> = [&b1.path, &b2.path, &orch.path, &rev.path]
        .into_iter()
        .collect();
    assert_eq!(work_dirs.len(), 4);
    assert!(work_dirs.iter().all(|dir| dir.is_dir()));

    let build_dirs: HashSet<_> = [&b1.build_dir, &b2.build_dir].into_iter().collect();
    assert_eq!(build_dirs.len(), 2);
    let repo_target = repo.path().join("target");
    for dir in &build_dirs {
        assert!(dir.is_dir());
        assert!(!dir.starts_with(&repo_target));
        assert!(!dir.starts_with(run_folder.dir()));
    }

    assert_eq!(
        b1.build_env(),
        [("CARGO_TARGET_DIR", b1.build_dir.as_path())]
    );
    assert_eq!(
        b2.build_env(),
        [("CARGO_TARGET_DIR", b2.build_dir.as_path())]
    );

    let id1 = b1.worktree_id.clone();
    let id2 = b2.worktree_id.clone();
    assert!(
        store
            .call(move |s| s.kratos_worktree(&id1))
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .call(move |s| s.kratos_worktree(&id2))
            .await
            .unwrap()
            .is_some()
    );

    drop(store);
    handle.join().unwrap();
}

#[tokio::test]
async fn run_folder_rejects_path_traversal_and_preserves_existing_spec() {
    let home: TempDir = tempfile::tempdir().unwrap();
    let repo: TempDir = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let (store, handle) = start_store(home.path());
    let worktrees = Worktrees::open(home.path(), OsString::from("gh")).unwrap();

    let bad_run = CrewRunId::new("../escape".to_owned());
    assert!(matches!(
        RunFolder::open(home.path(), &bad_run),
        Err(CrewFolderError::InvalidSegment { kind: "run id", .. })
    ));
    assert!(matches!(
        CrewFolders::new(
            home.path().to_path_buf(),
            bad_run,
            repo.path().to_path_buf()
        ),
        Err(CrewFolderError::InvalidSegment { kind: "run id", .. })
    ));

    let valid_run = CrewRunId::new("run-safe".to_owned());
    let folders = CrewFolders::new(
        home.path().to_path_buf(),
        valid_run.clone(),
        repo.path().to_path_buf(),
    )
    .unwrap();
    let bad_slot = RosterSlotId::new("a/b".to_owned());
    assert!(matches!(
        folders
            .prepare_builder(&worktrees, &store, &bad_slot, "Part")
            .await,
        Err(CrewFolderError::InvalidSegment {
            kind: "slot id",
            ..
        })
    ));

    let opened = RunFolder::open(home.path(), &valid_run).unwrap();
    opened.write_spec("# Existing spec\n").unwrap();
    let reopened = RunFolder::open(home.path(), &valid_run).unwrap();
    assert_eq!(reopened.read_spec().unwrap(), "# Existing spec\n");

    drop(store);
    handle.join().unwrap();
}

#[test]
fn run_folder_read_and_write_refuse_non_plain_spec() {
    let home: TempDir = tempfile::tempdir().unwrap();
    let run_id = CrewRunId::new("run-link".to_owned());
    let folder = RunFolder::open(home.path(), &run_id).unwrap();
    let spec_path = folder.spec_path();
    let secret = home.path().join("client-token");
    fs::write(&secret, "SECRET_TOKEN").unwrap();

    fs::remove_file(&spec_path).unwrap();
    assert!(folder.read_spec().is_err());
    assert!(folder.write_spec("recreated").is_err());
    assert!(!spec_path.exists());

    fs::create_dir(&spec_path).unwrap();
    assert!(matches!(
        folder.read_spec(),
        Err(CrewFolderError::NotPlainFile { .. })
    ));
    assert!(matches!(
        folder.write_spec("overwrite"),
        Err(CrewFolderError::NotPlainFile { .. })
    ));
    fs::remove_dir(&spec_path).unwrap();

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&secret, &spec_path).unwrap();
        assert!(matches!(
            folder.read_spec(),
            Err(CrewFolderError::NotPlainFile { .. })
        ));
        assert!(matches!(
            folder.write_spec("overwrite"),
            Err(CrewFolderError::NotPlainFile { .. })
        ));
        assert_eq!(fs::read_to_string(&secret).unwrap(), "SECRET_TOKEN");
    }

    #[cfg(windows)]
    {
        let secret_dir = home.path().join("secret-dir");
        fs::create_dir(&secret_dir).unwrap();
        let output = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&spec_path)
            .arg(&secret_dir)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "mklink /J failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(matches!(
            folder.read_spec(),
            Err(CrewFolderError::NotPlainFile { .. })
        ));
        assert!(matches!(
            folder.write_spec("overwrite"),
            Err(CrewFolderError::NotPlainFile { .. })
        ));
        fs::remove_dir(&spec_path).unwrap();

        if std::os::windows::fs::symlink_file(&secret, &spec_path).is_ok() {
            assert!(matches!(
                folder.read_spec(),
                Err(CrewFolderError::NotPlainFile { .. })
            ));
            assert!(matches!(
                folder.write_spec("overwrite"),
                Err(CrewFolderError::NotPlainFile { .. })
            ));
            assert_eq!(fs::read_to_string(&secret).unwrap(), "SECRET_TOKEN");
        }
    }
}
