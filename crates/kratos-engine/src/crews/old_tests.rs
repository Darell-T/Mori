use std::path::{Path, PathBuf};

use kratos_crews::contract::{Contract, TestReportFormat};
use kratos_crews::paths::RepoPath;
use kratos_crews::test_reports::read_report;
use kratos_crews::test_results::{LockBreak, TestResults, lock_breaks, locked_files};
use kratos_protocol::crews::{CrewFeedKind, CrewRole, CrewRunId, NonEmpty};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::fs;

use crate::crews::checks::{AUTO_CHECK_TIMEOUT, Printed, run_check};
use crate::crews::folders::CheckFolder;
use crate::crews::prompts::{CheckOutcome, CheckReceipt};
use crate::crews::runner::{
    CrewLaunchConfig, CrewRunContext, CrewRunnerError, CrewSetup, append_feed_entry,
};
use crate::crews::tools::latest_contract;

const MAX_REPORT_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct BaseTests {
    test_command: String,
    test_report: TestReportFormat,
    test_report_path: Option<RepoPath>,
    results: NamedResults,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
enum NamedResults {
    Read(TestResults),
    Unreadable { why: String },
}

impl BaseTests {
    fn is_for(&self, contract: &Contract) -> bool {
        self.test_command == contract.test_command
            && self.test_report == contract.test_report
            && self.test_report_path == contract.test_report_path
    }

    fn note(&self) -> Option<String> {
        let reason = match &self.results {
            NamedResults::Read(results) if results.has_passing_test() => return None,
            NamedResults::Read(_) => {
                "no passing test had its name in the report. That is normal for a project without tests"
            }
            NamedResults::Unreadable { why } => why,
        };
        Some(format!(
            "Kratos ran the tests before building started, but {reason}. So it cannot tell if an old test disappears. Test files listed for this crew are still protected."
        ))
    }
}

pub(super) async fn current_contract(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
) -> Result<Contract, CrewRunnerError> {
    let run_id = run_id.clone();
    ctx.store
        .call(move |store| latest_contract(store, &run_id))
        .await?
        .ok_or_else(|| CrewRunnerError::Protocol("the crew's contract cannot be read".to_owned()))
}

pub(super) async fn save_results_before_building(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    contract: &Contract,
) -> Result<(), CrewRunnerError> {
    let saved = saved_base_tests(ctx, &setup.run_id).await?;
    if !contract.test_report.names_each_test() || saved.is_some_and(|base| base.is_for(contract)) {
        return Ok(());
    }
    let folder = setup.builder_worktree.check_folder();
    save_base_tests(ctx, config, setup, contract, &folder)
        .await
        .map(drop)
}

async fn base_tests_for(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    contract: &Contract,
) -> Result<BaseTests, CrewRunnerError> {
    if let Some(base) = saved_base_tests(ctx, &setup.run_id).await?
        && base.is_for(contract)
    {
        return Ok(base);
    }
    let copy = setup
        .folders
        .prepare_base_copy(&ctx.worktrees, &setup.base_commit)
        .await?;
    let base = save_base_tests(ctx, config, setup, contract, &copy).await;
    setup.folders.remove_base_copy(&ctx.worktrees, &copy).await;
    base
}

async fn saved_base_tests(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
) -> Result<Option<BaseTests>, CrewRunnerError> {
    let run_id = run_id.clone();
    let saved = ctx
        .store
        .call(move |store| store.crew_base_tests(&run_id))
        .await?;
    Ok(saved.and_then(|saved| serde_json::from_value(saved).ok()))
}

async fn save_base_tests(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    contract: &Contract,
    folder: &CheckFolder,
) -> Result<BaseTests, CrewRunnerError> {
    let run = run_tests(ctx, setup, folder, contract).await?;
    let results = match run.receipt.outcome {
        CheckOutcome::TimedOut => NamedResults::Unreadable {
            why: "they took too long to finish".to_owned(),
        },
        CheckOutcome::Passed
        | CheckOutcome::Failed { .. }
        | CheckOutcome::OldTestsBroken { .. } => run.results,
    };
    let base = BaseTests {
        test_command: contract.test_command.clone(),
        test_report: contract.test_report,
        test_report_path: contract.test_report_path.clone(),
        results,
    };
    let (run_id, saved) = (setup.run_id.clone(), json!(base));
    ctx.store
        .call(move |store| store.save_crew_base_tests(&run_id, &saved))
        .await?;
    if let Some(note) = base.note() {
        append_feed_entry(
            ctx,
            &setup.run_id,
            &config.orchestrator.slot_id,
            CrewRole::Orchestrator,
            CrewFeedKind::OldTestsNotCompared,
            note,
        )
        .await?;
    }
    Ok(base)
}

pub(super) async fn check_round(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    contract: &Contract,
    put_back: Vec<String>,
) -> Result<CheckReceipt, CrewRunnerError> {
    let run = run_tests(ctx, setup, &setup.builder_worktree.check_folder(), contract).await?;
    let mut receipt = CheckReceipt {
        put_back,
        ..run.receipt
    };
    if receipt.outcome == CheckOutcome::Passed && contract.test_report.names_each_test() {
        let base = base_tests_for(ctx, config, setup, contract).await?;
        if let Some(breaks) = NonEmpty::from_vec(breaks_since(&base, &run.results, contract)) {
            receipt.outcome = CheckOutcome::OldTestsBroken { breaks };
        }
    }
    Ok(receipt)
}

fn breaks_since(base: &BaseTests, now: &NamedResults, contract: &Contract) -> Vec<LockBreak> {
    match (&base.results, now) {
        (NamedResults::Read(before), NamedResults::Read(now)) => {
            lock_breaks(before, now, &contract.tests_allowed_to_change)
        }
        (NamedResults::Read(before), NamedResults::Unreadable { why })
            if before.has_passing_test() =>
        {
            vec![LockBreak::ReportUnreadable { why: why.clone() }]
        }
        (NamedResults::Read(_) | NamedResults::Unreadable { .. }, _) => Vec::new(),
    }
}

pub(super) async fn put_back_locked_files(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    contract: &Contract,
) -> Result<Vec<String>, CrewRunnerError> {
    let worktree = &setup.builder_worktree.path;
    let changed = ctx
        .worktrees
        .files_changed_since(worktree, &setup.base_commit)
        .await?;
    let base = if contract.test_report.names_each_test() {
        Some(base_tests_for(ctx, config, setup, contract).await?)
    } else {
        saved_base_tests(ctx, &setup.run_id).await?
    };
    let base = match base {
        Some(BaseTests {
            results: NamedResults::Read(results),
            ..
        }) => results,
        Some(_) | None => TestResults::default(),
    };
    let locked = locked_files(&changed, &base, contract);
    if locked.is_empty() {
        return Ok(Vec::new());
    }
    ctx.worktrees
        .put_back_files(worktree, &setup.base_commit, &locked)
        .await?;
    append_feed_entry(
        ctx,
        &setup.run_id,
        &config.builder.slot_id,
        CrewRole::Builder,
        CrewFeedKind::TestFilesPutBack,
        format!(
            "The Builder edited old test files, so Kratos put them back: {}.",
            locked.join(", ")
        ),
    )
    .await?;
    Ok(locked.into_iter().map(str::to_owned).collect())
}

struct TestRun {
    receipt: CheckReceipt,
    results: NamedResults,
}

async fn run_tests(
    ctx: &CrewRunContext,
    setup: &CrewSetup,
    folder: &CheckFolder,
    contract: &Contract,
) -> Result<TestRun, CrewRunnerError> {
    let cleared = clear_reports(ctx, setup, &folder.path, contract).await?;
    let run = run_check(folder, &contract.test_command, AUTO_CHECK_TIMEOUT).await?;
    let results = match cleared {
        Err(why) => Err(why),
        Ok(None) => read_printed(contract.test_report, &run.printed),
        Ok(Some(report)) => {
            let results = read_files(contract.test_report, &report).await;
            clear_reports(ctx, setup, &folder.path, contract)
                .await?
                .and(results)
        }
    };
    Ok(TestRun {
        receipt: run.receipt,
        results: match results {
            Ok(results) => NamedResults::Read(results),
            Err(why) => NamedResults::Unreadable { why },
        },
    })
}

fn read_printed(format: TestReportFormat, printed: &Printed) -> Result<TestResults, String> {
    let Printed::Whole { stdout, stderr } = printed else {
        return Err("the Test command printed too much to read".to_owned());
    };
    let text = match format {
        TestReportFormat::CargoOutput => &format!("{stdout}\n{stderr}"),
        TestReportFormat::PassOrFail
        | TestReportFormat::JunitXml
        | TestReportFormat::JestJson
        | TestReportFormat::GoTestJson
        | TestReportFormat::DotnetTrx => stdout,
    };
    read_report(format, text).map_err(|error| error.to_string())
}

pub(super) async fn clear_reports(
    ctx: &CrewRunContext,
    setup: &CrewSetup,
    folder: &Path,
    contract: &Contract,
) -> Result<Result<Option<PathBuf>, String>, CrewRunnerError> {
    let Some(place) = &contract.test_report_path else {
        return Ok(Ok(None));
    };
    let place = place.as_str();
    if ctx
        .worktrees
        .commit_has_path(folder, &setup.base_commit, place)
        .await?
    {
        return Ok(Err(format!(
            "`{place}`, where the report should go, already holds the project's own files"
        )));
    }
    let report = folder.join(place);
    Ok(delete_reports(folder, &report, contract.test_report)
        .await
        .map(|()| Some(report))
        .map_err(|error| format!("`{place}` could not be used for the report: {error}")))
}

async fn delete_reports(
    folder: &Path,
    report: &Path,
    format: TestReportFormat,
) -> std::io::Result<()> {
    let files = report_files(report, format)?;
    if files.is_empty() {
        return Ok(());
    }
    let folder = fs::canonicalize(folder).await?;
    for file in files {
        if !fs::canonicalize(&file).await?.starts_with(&folder) {
            return Err(std::io::Error::other("it leads outside the repository"));
        }
        fs::remove_file(&file).await?;
    }
    Ok(())
}

fn report_files(report: &Path, format: TestReportFormat) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut unvisited = Vec::from_iter(report.exists().then(|| report.to_path_buf()));
    while let Some(path) = unvisited.pop() {
        if std::fs::symlink_metadata(&path)?.is_dir() {
            for entry in std::fs::read_dir(&path)? {
                unvisited.push(entry?.path());
            }
        } else if path == report || has_extension(&path, format.file_extension()) {
            files.push(path);
        }
    }
    Ok(files)
}

fn has_extension(path: &Path, wanted: &str) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(wanted))
}

async fn read_files(format: TestReportFormat, report: &Path) -> Result<TestResults, String> {
    let files = report_files(report, format)
        .map_err(|error| format!("the report could not be read: {error}"))?;
    if files.is_empty() {
        return Err("the Test command did not write its report".to_owned());
    }
    let mut results = TestResults::default();
    for file in files {
        results.add(read_file(format, &file).await?);
    }
    Ok(results)
}

async fn read_file(format: TestReportFormat, file: &Path) -> Result<TestResults, String> {
    let unreadable = |error: std::io::Error| format!("the report could not be read: {error}");
    let size = fs::metadata(file).await.map_err(unreadable)?.len();
    if size > MAX_REPORT_BYTES {
        return Err("the report is too large to read".to_owned());
    }
    let bytes = fs::read(file).await.map_err(unreadable)?;
    read_report(format, &String::from_utf8_lossy(&bytes)).map_err(|error| error.to_string())
}
