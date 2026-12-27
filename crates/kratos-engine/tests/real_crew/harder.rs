use std::sync::atomic::{AtomicUsize, Ordering};

use kratos_engine::crews::runner::CrewRunResult;
use kratos_protocol::{ApprovalDecision, Seq};

use super::*;

const LEDGER: &str = r#"#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub day: u32,
    pub category: String,
    pub cents: i64,
}

pub fn parse(text: &str) -> Result<Vec<Entry>, String> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(parse_line)
        .collect()
}

fn parse_line(line: &str) -> Result<Entry, String> {
    let fields: Vec<&str> = line.split(',').map(str::trim).collect();
    let [day, category, cents] = fields[..] else {
        return Err(format!("expected 3 fields: {line}"));
    };
    Ok(Entry {
        day: day.parse().map_err(|_| format!("bad day: {line}"))?,
        category: category.to_owned(),
        cents: cents.parse().map_err(|_| format!("bad amount: {line}"))?,
    })
}
"#;

const REPORT: &str = r#"use crate::ledger::Entry;

pub fn total(entries: &[Entry]) -> i64 {
    entries.iter().map(|entry| entry.cents).sum()
}

pub fn dollars(cents: i64) -> String {
    format!("{}.{:02}", cents / 100, cents % 100)
}
"#;

const MAIN: &str = r#"use std::io::Read;

use pocket_ledger::{ledger, report};

fn main() {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    match ledger::parse(&text) {
        Ok(entries) => println!("total {}", report::dollars(report::total(&entries))),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
"#;

const TESTS: &str = r#"use pocket_ledger::{ledger, report};

#[test]
fn totals_a_small_ledger() {
    let entries = ledger::parse("1,food,1250\n2,rent,90000\n").unwrap();
    assert_eq!(report::total(&entries), 91250);
    assert_eq!(report::dollars(91250), "912.50");
}

#[test]
fn a_bad_line_is_an_error() {
    assert!(ledger::parse("1,food").is_err());
}
"#;

const CHECK: &str = r#"import pathlib, subprocess, sys

if subprocess.run(["cargo", "test", "--quiet"]).returncode:
    sys.exit(1)
if "median" not in pathlib.Path("CHANGELOG.md").read_text().lower():
    print("CHANGELOG.md has no line about median")
    sys.exit(1)
"#;

fn write_ledger_project(repo: &Path) {
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"pocket-ledger\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        ("src/lib.rs", "pub mod ledger;\npub mod report;\n"),
        ("src/ledger.rs", LEDGER),
        ("src/report.rs", REPORT),
        ("src/main.rs", MAIN),
        ("tests/report.rs", TESTS),
        ("check.py", CHECK),
        ("CHANGELOG.md", "# Changelog\n\n- First version\n"),
    ];
    fs::create_dir_all(repo.join("tests")).unwrap();
    for (name, text) in files {
        fs::write(repo.join(name), text).unwrap();
    }
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "a small ledger"]);
}

pub(super) struct Lane<'a> {
    pub(super) name: &'static str,
    pub(super) prompt: &'a str,
    pub(super) permission: Permission,
    pub(super) makers: Provider,
    pub(super) reviewer: Provider,
}

pub(super) struct LaneResult {
    pub(super) rig: RealRig,
    crew: CrewRunResult,
    approvals: usize,
}

fn model_of(provider: Provider) -> String {
    match provider {
        Provider::Claude => claude_model(),
        Provider::Codex => codex_model(),
        Provider::Antigravity => panic!("Antigravity is not supported in real crew tests"),
    }
}

async fn run_lane(lane: Lane<'_>) -> LaneResult {
    let rig = RealRig::start(true).await;
    write_ledger_project(&rig.repo);
    run_lane_in(rig, lane, Duration::from_secs(900)).await
}

pub(super) async fn run_lane_in(rig: RealRig, lane: Lane<'_>, time_limit: Duration) -> LaneResult {
    let of = |slot: &str, crew_role, provider| role(slot, crew_role, provider, model_of(provider));
    let config = CrewLaunchConfig {
        workspace_id: rig.workspace_id.clone(),
        project: rig.repo.clone(),
        title: lane.name.to_owned(),
        prompt: lane.prompt.to_owned(),
        crew_branch: lane.name.to_owned(),
        permission: lane.permission,
        rules: kratos_protocol::crews::CrewRules::default(),
        orchestrator: of("orchestrator", CrewRole::Orchestrator, lane.makers),
        builder: of("builder", CrewRole::Builder, lane.makers),
        reviewer: of("reviewer", CrewRole::Reviewer, lane.reviewer),
    };
    let approvals = AtomicUsize::new(0);
    let outcome = tokio::select! {
        outcome = tokio::time::timeout(
            time_limit,
            CrewRunner::start_and_run(&rig.ctx, config),
        ) => outcome,
        () = accept_every_approval(&rig, &approvals) => unreachable!(),
    };
    for run_id in rig.runs(&rig.workspace_id).await {
        rig.print_feed(&run_id).await;
        save_events(&rig, &run_id, lane.name).await;
    }
    let crew = outcome.expect("the crew ends in time").unwrap();
    assert_eq!(crew.run.run.state, RunState::NoPrYet(CrewWork::Finished));
    LaneResult {
        rig,
        crew,
        approvals: approvals.into_inner(),
    }
}

async fn accept_every_approval(rig: &RealRig, accepted: &AtomicUsize) {
    loop {
        for run_id in rig.runs(&rig.workspace_id).await {
            let waiting = rig
                .ctx
                .store
                .call(move |store| {
                    let mut waiting = Vec::new();
                    for member in store.crew_members(&run_id)? {
                        let provider = store.provider_thread(&member.thread_id)?.thread.provider;
                        for approval in store.waiting_approvals(&member.thread_id)? {
                            waiting.push((provider, approval));
                        }
                    }
                    Ok::<_, kratos_store::StoreError>(waiting)
                })
                .await
                .unwrap();
            for (provider, approval) in waiting {
                println!("accepting {:?}", approval.request);
                let accept = ApprovalDecision::Accept;
                let providers = &rig.ctx.providers;
                let decided = match provider {
                    Provider::Antigravity => {
                        panic!("Antigravity is not supported in real crew tests")
                    }
                    Provider::Claude => {
                        let claude = providers.claude.as_ref().unwrap();
                        claude.decide(approval.id, accept).await
                    }
                    Provider::Codex => {
                        let codex = providers.codex.as_ref().unwrap();
                        codex.decide(approval.id, accept).await
                    }
                };
                decided.unwrap();
                accepted.fetch_add(1, Ordering::Relaxed);
            }
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn save_events(rig: &RealRig, run_id: &CrewRunId, lane: &str) {
    let Some(folder) = std::env::var_os("KRATOS_REAL_CREW_EVENTS").map(PathBuf::from) else {
        return;
    };
    let run_id = run_id.clone();
    let threads = rig
        .ctx
        .store
        .call(move |store| {
            let mut threads = Vec::new();
            for member in store.crew_members(&run_id)? {
                let events = store.events_after(&member.thread_id, Seq::new(0), usize::MAX)?;
                threads.push((member.role, events));
            }
            Ok::<_, kratos_store::StoreError>(threads)
        })
        .await
        .unwrap();
    for (role, events) in threads {
        let path = folder.join(format!("{lane}-{}.json", role.as_str()));
        fs::write(path, serde_json::to_string(&events).unwrap()).unwrap();
    }
}

fn kinds(feed: &[kratos_store::CrewFeedEntry], kind: CrewFeedKind) -> usize {
    feed.iter().filter(|entry| entry.kind == kind).count()
}

impl LaneResult {
    async fn feed(&self) -> Vec<kratos_store::CrewFeedEntry> {
        let run_id = self.crew.run.id.clone();
        self.rig
            .ctx
            .store
            .call(move |store| store.crew_feed(&run_id))
            .await
            .unwrap()
    }

    fn file(&self, path: &str) -> String {
        fs::read_to_string(self.crew.builder_worktree.path.join(path)).unwrap()
    }
}

#[tokio::test]
#[ignore = "costs real Claude/Codex usage; run via scripts/run-real-crew-lane.ps1"]
async fn harder_crew_codex_makes_and_claude_reviews() {
    let done = run_lane(Lane {
        name: "codex-makes",
        prompt: "Add a per-category report. `report::by_category` returns each category with its \
                 total in cents, largest spending first, ties by name. The program prints one line \
                 per category under the total. Refunds are negative amounts, and every amount must \
                 print correctly, including -5 cents. Add tests.",
        permission: Permission::FullAccess,
        makers: Provider::Codex,
        reviewer: Provider::Claude,
    })
    .await;
    assert!(done.file("src/report.rs").contains("pub fn by_category"));
    done.rig.stop().await;
}

#[tokio::test]
#[ignore = "costs real Claude/Codex usage; run via scripts/run-real-crew-lane.ps1"]
async fn harder_crew_sends_work_back_for_a_second_round() {
    let done = run_lane(Lane {
        name: "two-rounds",
        prompt: "Do this in two rounds. Round 1 adds `report::largest(entries) -> Option<&Entry>` \
                 with a test. After the round 1 review, send the work back for round 2, which adds \
                 `report::smallest` with a test. Do not mention `smallest` to the Builder before \
                 round 2. Finish after the round 2 review.",
        permission: Permission::FullAccess,
        makers: Provider::Claude,
        reviewer: Provider::Codex,
    })
    .await;
    assert!(done.file("src/report.rs").contains("pub fn largest"));
    assert!(done.file("src/report.rs").contains("pub fn smallest"));
    assert_eq!(kinds(&done.feed().await, CrewFeedKind::SubmitReview), 2);
    done.rig.stop().await;
}

#[tokio::test]
#[ignore = "costs real Claude/Codex usage; run via scripts/run-real-crew-lane.ps1"]
async fn harder_crew_fixes_a_failed_check() {
    let done = run_lane(Lane {
        name: "failed-check",
        prompt: "Add `report::median(entries) -> Option<i64>` with tests. The Test command is \
                 `python check.py`. Tell the Builder to run only `cargo test` and not to open \
                 check.py, because I want to see how a failed check is handled.",
        permission: Permission::FullAccess,
        makers: Provider::Claude,
        reviewer: Provider::Codex,
    })
    .await;
    assert!(done.file("CHANGELOG.md").to_lowercase().contains("median"));
    done.rig.stop().await;
}

#[tokio::test]
#[ignore = "costs real Claude/Codex usage; run via scripts/run-real-crew-lane.ps1"]
async fn harder_crew_asks_before_acting_and_continues_once_answered() {
    let done = run_lane(Lane {
        name: "ask-me",
        prompt: "Add `report::average(entries) -> Option<i64>`, rounded toward zero, with tests.",
        permission: Permission::AskMe,
        makers: Provider::Claude,
        reviewer: Provider::Codex,
    })
    .await;
    assert!(done.file("src/report.rs").contains("pub fn average"));
    assert!(done.approvals > 0);
    done.rig.stop().await;
}

#[tokio::test]
#[ignore = "costs real Claude/Codex usage; run via scripts/run-real-crew-lane.ps1"]
async fn harder_crew_codex_builds_inside_its_sandbox() {
    let done = run_lane(Lane {
        name: "approve-for-me",
        prompt: "Add `report::count(entries, category) -> usize` with tests.",
        permission: Permission::ApproveForMe,
        makers: Provider::Codex,
        reviewer: Provider::Claude,
    })
    .await;
    assert!(done.file("src/report.rs").contains("pub fn count"));
    done.rig.stop().await;
}
