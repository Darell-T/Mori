use std::collections::HashMap;
use std::ops::ControlFlow;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kratos_process::OwnedChild;
use kratos_protocol::{
    LiveUpdate, MessageId, MessageInput, RequiredText, RunningTests, TestProof, TestReport,
    TestRun, TestRunEnd, TestRunId, TestRunner, ThreadEventBody, ThreadId, Timestamp, TurnId,
    UnclearResult, VanishedTests, WorkProof,
};
use kratos_store::{ProviderThread, Store, StoreError};
use kratos_test_runs::{read_chosen_command, read_report};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::{Notify, mpsc};
use uuid::Uuid;

use crate::hub::Hub;
use crate::shell::shell_command;
use crate::store_thread::StoreThread;
use crate::work_proof::judge::{
    Freshness, JudgedRun, ObservedRun, RunResult, proof_of, result_of, shown_output,
};
use crate::work_proof::project_tests;
use crate::worktrees::{Snapshot, Worktrees};

const LONGEST_RUN: Duration = Duration::from_secs(30 * 60);
const LOOK_AGAIN: Duration = Duration::from_millis(300);
const LAST_LINES_WAIT: Duration = Duration::from_secs(2);
const LIVE_OUTPUT_BYTES: usize = 64 * 1024;
const WHOLE_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
const NEWS_START: &str = "[Kratos ran `";
const NAMES_FOR_AGENT: usize = 20;
const OUTPUT_FOR_AGENT: usize = 3_000;

#[derive(Clone)]
pub struct TestRuns {
    hub: Hub,
    store: StoreThread,
    worktrees: Arc<Worktrees>,
    active: Arc<Mutex<HashMap<ThreadId, ActiveRun>>>,
}

struct ActiveRun {
    shown: RunningTests,
    stop: Arc<Notify>,
    ended: Arc<Notify>,
}

#[derive(Debug, thiserror::Error)]
pub enum StartTestsError {
    #[error("Tests are already running in this chat.")]
    AlreadyRunning,
    #[error("This project has no test command yet. Set one in Settings.")]
    NoCommand,
    #[error("There is no finished work in this chat to test yet.")]
    NoWorkYet,
    #[error(transparent)]
    Store(#[from] StoreError),
}

enum Executed {
    Exited {
        exit_code: Option<i32>,
        output: String,
    },
    Stopped,
    TimedOut,
    CouldNotRun {
        error: String,
    },
}

struct Work {
    turn_id: TurnId,
    files: Vec<String>,
    vanished: VanishedTests,
}

impl TestRuns {
    pub fn new(hub: Hub, store: StoreThread, worktrees: Arc<Worktrees>) -> TestRuns {
        TestRuns {
            hub,
            store,
            worktrees,
            active: Arc::default(),
        }
    }

    pub(crate) fn running(&self, thread_id: &ThreadId) -> Option<RunningTests> {
        self.lock().get(thread_id).map(|run| run.shown.clone())
    }

    pub(crate) async fn stop(&self, thread_id: &ThreadId) {
        let ended = self.lock().get(thread_id).map(|run| {
            run.stop.notify_one();
            run.ended.clone()
        });
        if let Some(ended) = ended {
            let ended = ended.notified();
            if self.running(thread_id).is_some() {
                let _ = tokio::time::timeout(LAST_LINES_WAIT, ended).await;
            }
        }
    }

    pub(crate) async fn wait_until_none_runs(&self, thread_id: &ThreadId) {
        while self.lock().contains_key(thread_id) {
            tokio::time::sleep(LOOK_AGAIN).await;
        }
    }

    pub(crate) async fn stop_all(&self) {
        let running: Vec<ThreadId> = self.lock().keys().cloned().collect();
        for thread_id in running {
            self.stop(&thread_id).await;
        }
    }

    pub(crate) async fn run_after_work(&self, thread: &ProviderThread) {
        match self.start(thread, None).await {
            Ok(_) | Err(StartTestsError::AlreadyRunning | StartTestsError::NoCommand) => {}
            Err(error) => eprintln!(
                "Kratos could not run the tests of thread {}: {error}",
                thread.thread.id
            ),
        }
    }

    pub(crate) async fn start(
        &self,
        thread: &ProviderThread,
        command: Option<RequiredText>,
    ) -> Result<RunningTests, StartTestsError> {
        let command = match command {
            Some(command) => command.as_str().to_owned(),
            None => self.command_of(thread).await?,
        };
        let thread_id = thread.thread.id.clone();
        let work = self.latest_work(&thread_id).await?;
        let shown = RunningTests {
            id: TestRunId::new(Uuid::new_v4().to_string()),
            thread_id: thread_id.clone(),
            command,
            started_at: Timestamp::now().expect("the clock is past 1970"),
            output: String::new(),
        };
        let stop = Arc::new(Notify::new());
        {
            let mut active = self.lock();
            if active.contains_key(&thread_id) {
                return Err(StartTestsError::AlreadyRunning);
            }
            let run = ActiveRun {
                shown: shown.clone(),
                stop: stop.clone(),
                ended: Arc::new(Notify::new()),
            };
            active.insert(thread_id.clone(), run);
        }
        self.hub
            .publish(&thread_id, LiveUpdate::TestsStarted { run: shown.clone() });
        let (runs, run, folder) = (self.clone(), shown.clone(), thread.folder.clone());
        tokio::spawn(async move { runs.run(&run, Path::new(&folder), work, &stop).await });
        Ok(shown)
    }

    async fn command_of(&self, thread: &ProviderThread) -> Result<String, StartTestsError> {
        let workspace_id = &thread.thread.workspace_id;
        let project = project_tests(&self.store, workspace_id, Path::new(&thread.folder)).await?;
        project
            .test_command
            .command()
            .map(str::to_owned)
            .ok_or(StartTestsError::NoCommand)
    }

    async fn latest_work(&self, thread_id: &ThreadId) -> Result<Work, StartTestsError> {
        let lookup = thread_id.clone();
        self.store
            .call(move |store| latest_work(store, &lookup))
            .await?
            .ok_or(StartTestsError::NoWorkYet)
    }

    async fn run(&self, run: &RunningTests, folder: &Path, work: Work, stop: &Notify) {
        let before = self.worktrees.snapshot(folder).await.ok();
        let end = match self.execute(run, folder, stop).await {
            Executed::Exited { exit_code, output } => {
                let freshness = Freshness::new(self.changed_since(folder, before).await);
                let proof = proof_from(run, exit_code, &output, work, freshness);
                match self
                    .hub
                    .append(run.thread_id.clone(), ThreadEventBody::WorkProven { proof })
                    .await
                {
                    Ok(_) => TestRunEnd::Finished,
                    Err(error) => TestRunEnd::CouldNotRun {
                        error: error.to_string(),
                    },
                }
            }
            Executed::Stopped => TestRunEnd::Stopped,
            Executed::TimedOut => TestRunEnd::TimedOut,
            Executed::CouldNotRun { error } => TestRunEnd::CouldNotRun { error },
        };
        let ended = self.lock().remove(&run.thread_id);
        self.hub.publish(
            &run.thread_id,
            LiveUpdate::TestsEnded {
                run_id: run.id.clone(),
                end,
            },
        );
        if let Some(ended) = ended {
            ended.ended.notify_waiters();
        }
    }

    async fn changed_since(&self, folder: &Path, before: Option<Snapshot>) -> Option<Vec<String>> {
        let before = before?;
        let now = self.worktrees.snapshot(folder).await.ok()?;
        self.worktrees
            .files_between(folder, &before, &now)
            .await
            .ok()
    }

    async fn execute(&self, run: &RunningTests, folder: &Path, stop: &Notify) -> Executed {
        let mut command = shell_command(&run.command);
        command
            .current_dir(folder)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = match OwnedChild::spawn(command) {
            Ok(child) => child,
            Err(error) => {
                return Executed::CouldNotRun {
                    error: error.to_string(),
                };
            }
        };
        let (sender, mut lines) = mpsc::channel(256);
        read_lines(child.take_stdout(), sender.clone());
        read_lines(child.take_stderr(), sender);
        let mut output = String::new();
        let exited = tokio::select! {
            exited = self.read_until_exit(run, &mut child, &mut lines, &mut output) => exited,
            () = stop.notified() => {
                let _ = child.end_tree();
                return Executed::Stopped;
            }
            () = tokio::time::sleep(LONGEST_RUN) => {
                let _ = child.end_tree();
                return Executed::TimedOut;
            }
        };
        match exited {
            Ok(exit_code) => Executed::Exited { exit_code, output },
            Err(error) => Executed::CouldNotRun {
                error: error.to_string(),
            },
        }
    }

    async fn read_until_exit(
        &self,
        run: &RunningTests,
        child: &mut OwnedChild,
        lines: &mut mpsc::Receiver<String>,
        output: &mut String,
    ) -> std::io::Result<Option<i32>> {
        let status = loop {
            let line = {
                let exit = child.wait();
                tokio::select! {
                    Some(line) = lines.recv() => ControlFlow::Continue(line),
                    status = exit => ControlFlow::Break(status?),
                }
            };
            match line {
                ControlFlow::Continue(line) => self.show(run, line, output),
                ControlFlow::Break(status) => break status,
            }
        };
        let rest = async {
            while let Some(line) = lines.recv().await {
                self.show(run, line, output);
            }
        };
        let _ = tokio::time::timeout(LAST_LINES_WAIT, rest).await;
        Ok(status.code())
    }

    fn show(&self, run: &RunningTests, line: String, output: &mut String) {
        push_and_keep_end(output, &line, WHOLE_OUTPUT_BYTES);
        if let Some(active) = self.lock().get_mut(&run.thread_id) {
            push_and_keep_end(&mut active.shown.output, &line, LIVE_OUTPUT_BYTES);
        }
        self.hub.publish(
            &run.thread_id,
            LiveUpdate::TestOutput {
                run_id: run.id.clone(),
                delta: line,
            },
        );
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<ThreadId, ActiveRun>> {
        self.active.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn latest_work(store: &mut Store, thread_id: &ThreadId) -> Result<Option<Work>, StoreError> {
    let Some(turn_id) = store.latest_completed_turn(thread_id)? else {
        return Ok(None);
    };
    let proof = store.work_proof(thread_id, &turn_id)?;
    Ok(Some(match proof {
        Some((_, proof)) => Work {
            turn_id,
            files: proof.files,
            vanished: proof.vanished,
        },
        None => Work {
            turn_id,
            files: Vec::new(),
            vanished: VanishedTests::default(),
        },
    }))
}

fn proof_from(
    run: &RunningTests,
    exit_code: Option<i32>,
    output: &str,
    work: Work,
    freshness: Freshness,
) -> WorkProof {
    let report = read_report(output);
    let judged = JudgedRun {
        observed: ObservedRun {
            result: result_of(
                read_chosen_command(&run.command),
                exit_code,
                report.as_ref(),
            )
            .unwrap_or(RunResult::Unclear(UnclearResult::MayNotBeATest)),
            run: TestRun {
                command: run.command.clone(),
                runner: TestRunner::Kratos,
                exit_code,
                report,
                output: shown_output(output),
            },
        },
        freshness,
    };
    WorkProof {
        turn_id: work.turn_id,
        files: work.files,
        tests: proof_of(&judged),
        changed_since_test: judged.freshness.into_changed_files(),
        vanished: work.vanished,
    }
}

fn read_lines<R>(pipe: Option<R>, lines: mpsc::Sender<String>)
where
    R: AsyncRead + Unpin + Send + 'static,
{
    let Some(pipe) = pipe else { return };
    tokio::spawn(async move {
        let mut reader = BufReader::new(pipe);
        let mut line = Vec::new();
        while reader
            .read_until(b'\n', &mut line)
            .await
            .is_ok_and(|read| read > 0)
        {
            let text = String::from_utf8_lossy(&line).into_owned();
            line.clear();
            if lines.send(text).await.is_err() {
                return;
            }
        }
    });
}

fn push_and_keep_end(text: &mut String, more: &str, max_bytes: usize) {
    text.push_str(more);
    if text.len() > max_bytes {
        let mut cut = text.len() - max_bytes / 2;
        while !text.is_char_boundary(cut) {
            cut += 1;
        }
        text.drain(..cut);
    }
}

pub(crate) async fn with_test_news(
    store: &StoreThread,
    thread_id: &ThreadId,
    message_id: &MessageId,
    input: Vec<MessageInput>,
) -> Result<Vec<MessageInput>, StoreError> {
    let (thread_id, message_id) = (thread_id.clone(), message_id.clone());
    store
        .call(move |store| match store.message(&thread_id, &message_id)? {
            Some(sent) if without_news(&sent.input) == input => Ok(sent.input),
            Some(_) => Ok(input),
            None => {
                let news = untold_news(store, &thread_id)?;
                let news = news.map(|text| MessageInput::Text { text });
                Ok(news.into_iter().chain(input).collect())
            }
        })
        .await
}

fn without_news(input: &[MessageInput]) -> &[MessageInput] {
    match input {
        [MessageInput::Text { text }, rest @ ..] if text.as_str().starts_with(NEWS_START) => rest,
        _ => input,
    }
}

fn untold_news(
    store: &mut Store,
    thread_id: &ThreadId,
) -> Result<Option<RequiredText>, StoreError> {
    let Some(turn_id) = store.latest_completed_turn(thread_id)? else {
        return Ok(None);
    };
    let Some((proven_at, proof)) = store.work_proof(thread_id, &turn_id)? else {
        return Ok(None);
    };
    match proof.tests.run() {
        Some(run)
            if run.runner == TestRunner::Kratos
                && !store.user_wrote_after(thread_id, proven_at)? =>
        {
            Ok(RequiredText::new(&news(run, &proof.tests)))
        }
        _ => Ok(None),
    }
}

fn news(run: &TestRun, proof: &TestProof) -> String {
    let counts = run.report.as_ref().map(counted).unwrap_or_default();
    let ran = format!("{NEWS_START}{}` after your last work", run.command);
    match proof {
        TestProof::Passed { .. } => format!("{ran}. It passed{counts}.]"),
        TestProof::ChangedAfterwards { .. } => {
            format!("{ran}. It passed{counts}, but files changed while it ran.]")
        }
        TestProof::FoundNoTests { .. } => format!("{ran}. It found no tests.]"),
        TestProof::CannotTell { .. } => {
            format!("{ran}. It ended{counts}, but Kratos can't tell if it passed.]")
        }
        TestProof::Failed { .. } | TestProof::NotRun { .. } | TestProof::NoneInProject => format!(
            "{ran}. It failed{counts}.{}\n\nThe end of its output:\n{}]",
            failed_names(run.report.as_ref()),
            end_of(&run.output.text)
        ),
    }
}

fn counted(report: &TestReport) -> String {
    format!(": {} passed, {} failed", report.passed, report.failed)
}

fn failed_names(report: Option<&TestReport>) -> String {
    match report {
        Some(report) if !report.failed_tests.is_empty() => {
            let names: Vec<&str> = report
                .failed_tests
                .iter()
                .take(NAMES_FOR_AGENT)
                .map(String::as_str)
                .collect();
            format!(" These failed: {}.", names.join(", "))
        }
        _ => String::new(),
    }
}

fn end_of(output: &str) -> &str {
    let mut start = output.len().saturating_sub(OUTPUT_FOR_AGENT);
    while !output.is_char_boundary(start) {
        start += 1;
    }
    &output[start..]
}
