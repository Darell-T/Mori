use super::harder::{Lane, run_lane_in};
use super::*;

const TIME_LIMIT: Duration = Duration::from_secs(90 * 60);

fn clone_project(source: &Path, repo: &Path) {
    fs::remove_dir_all(repo).unwrap();
    let parent = repo.parent().unwrap();
    git(
        parent,
        &[
            "clone",
            "--quiet",
            source.to_str().unwrap(),
            repo.to_str().unwrap(),
        ],
    );
    git(repo, &["remote", "remove", "origin"]);
    git(repo, &["config", "user.name", "Test"]);
    git(repo, &["config", "user.email", "test@example.com"]);
    if source.join("AGENTS.md").exists() {
        fs::copy(source.join("AGENTS.md"), repo.join("AGENTS.md")).unwrap();
        fs::write(repo.join(".git/info/exclude"), "/AGENTS.md\n").unwrap();
    }
}

#[tokio::test]
#[ignore = "costs real Claude/Codex usage; run via scripts/run-real-crew-lane.ps1"]
async fn real_crew_does_a_task_in_a_clone() {
    let Some(source) = std::env::var_os("KRATOS_REAL_CREW_REPO").map(PathBuf::from) else {
        println!("set KRATOS_REAL_CREW_REPO and KRATOS_REAL_CREW_PROMPT_FILE to run this lane");
        return;
    };
    let prompt = std::env::var_os("KRATOS_REAL_CREW_PROMPT_FILE").unwrap();
    let prompt = fs::read_to_string(prompt).unwrap();
    let results = PathBuf::from(std::env::var_os("KRATOS_REAL_CREW_EVENTS").unwrap());
    let rig = RealRig::start(true).await;
    clone_project(&source, &rig.repo);
    let lane = Lane {
        name: "crew-task",
        prompt: &prompt,
        permission: Permission::FullAccess,
        makers: Provider::Claude,
        reviewer: Provider::Codex,
    };
    let done = run_lane_in(rig, lane, TIME_LIMIT).await;
    git(
        &done.rig.repo,
        &[
            "bundle",
            "create",
            results.join("crew-task.bundle").to_str().unwrap(),
            "crew-task",
        ],
    );
    done.rig.stop().await;
}
