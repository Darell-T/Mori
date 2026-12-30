#![expect(
    clippy::unreachable,
    reason = "test code may stop with unreachable! on a variant it already ruled out"
)]

#[path = "../common/mod.rs"]
mod common;

use std::time::Duration;

use common::{
    EventFeed, HOUR, ManualClock, RESET, SchedulerState, TestEnv, WAIT, another_thread, at,
    message_id, poll_until, stored_message, text_input, thread_details,
};
use kratos_engine::providers::antigravity::{self, AntigravityProvider, AntigravitySettings};
use kratos_engine::providers::{ProviderError, Providers};
use kratos_engine::usage::UsageTracker;
use kratos_protocol::{
    AgentItem, Approval, ApprovalDecision, ApprovalRequest, CodeWriter, CompactStart,
    CompactedSize, ContinuationState, LiveUpdate, Message, MessageOrigin, MessageStatus,
    PauseReason, Permission, Provider, RequiredText, Seq, SetToolRule, ThreadEventBody,
    ThreadSettings, ToolRule, TurnOutcome,
};
use serde_json::{Value, json};
use tempfile::TempDir;

const USAGE_GROUPS: &str = "usage-groups.json";

struct Chat {
    env: TestEnv,
    provider: AntigravityProvider,
    usage: UsageTracker,
    events: EventFeed,
    stops: tokio::sync::mpsc::UnboundedReceiver<kratos_engine::usage::LimitStop>,
}

fn permission(permission: Permission) -> ThreadSettings {
    ThreadSettings {
        permission,
        ..ThreadSettings::default()
    }
}

async fn open(settings: ThreadSettings) -> Chat {
    let root = tempfile::tempdir().unwrap();
    start(TestEnv::open(root, None, "antigravity", settings)).await
}

async fn start(env: TestEnv) -> Chat {
    start_with(env, Duration::ZERO, Duration::from_millis(500)).await
}

async fn start_opening_slowly(env: TestEnv, delay: Duration) -> Chat {
    start_with(env, delay, Duration::from_millis(500)).await
}

async fn start_with(env: TestEnv, delay: Duration, stop_timeout: Duration) -> Chat {
    let usage = UsageTracker::default();
    start_configured(
        env,
        usage,
        delay,
        stop_timeout,
        Default::default(),
        Vec::new(),
    )
    .await
}

async fn start_configured(
    env: TestEnv,
    usage: UsageTracker,
    delay: Duration,
    stop_timeout: Duration,
    runaway: kratos_engine::providers::runaway::RunawayLimits,
    args: Vec<std::ffi::OsString>,
) -> Chat {
    let settings = AntigravitySettings {
        runaway: runaway.into(),
        program: fake_agents::executable("fake-acp"),
        args,
        usage_args: vec!["usage".into()],
        models_args: vec!["models".into()],
        env_set: vec![
            ("FAKE_ACP_LOG".into(), env.root.path().join("log").into()),
            (
                "FAKE_ACP_USAGE_GROUPS".into(),
                env.root.path().join(USAGE_GROUPS).into(),
            ),
            (
                "FAKE_ACP_OPEN_DELAY_MS".into(),
                delay.as_millis().to_string().into(),
            ),
        ],
        request_timeout: Duration::from_secs(10),
        stop_timeout,
        idle_close: Duration::from_secs(1800),
        mcp: None,
    };
    let (sender, stops) = tokio::sync::mpsc::unbounded_channel();
    let provider = antigravity::start(
        settings,
        env.hub.clone(),
        env.store.clone(),
        usage.clone(),
        sender,
    )
    .await
    .unwrap();
    let pages = env
        .hub
        .follow(env.thread_id.clone(), Seq::BEFORE_FIRST)
        .await
        .unwrap();
    Chat {
        env,
        provider,
        usage,
        events: EventFeed::new(pages),
        stops,
    }
}

impl Chat {
    async fn send(&self, id: &str, text: &str) {
        self.provider
            .send(
                self.env.thread_id.clone(),
                message_id(id),
                text_input(text),
                MessageOrigin::User,
            )
            .await
            .unwrap();
    }

    async fn steer(&self, id: &str) -> Result<Message, ProviderError> {
        self.provider
            .steer(self.env.thread_id.clone(), message_id(id))
            .await
    }

    async fn message(&self, id: &str) -> Message {
        stored_message(&self.env.store, &self.env.thread_id, id).await
    }

    async fn turn_end(&mut self) -> (TurnOutcome, Vec<String>, Option<i64>) {
        let ended = self
            .events
            .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
            .await;
        let ThreadEventBody::TurnCompleted {
            outcome,
            changes,
            context,
            ..
        } = ended
        else {
            unreachable!("wait_for picked the end of a turn");
        };
        (
            outcome,
            changes.files,
            context.map(|usage| usage.total_tokens),
        )
    }

    async fn turn_started(&mut self) {
        self.events
            .wait_for(|event| matches!(event, ThreadEventBody::TurnStarted { .. }))
            .await;
    }

    async fn next_item(&mut self) -> AgentItem {
        let done = self
            .events
            .wait_for(|event| matches!(event, ThreadEventBody::ItemCompleted { .. }))
            .await;
        let ThreadEventBody::ItemCompleted { item, .. } = done else {
            unreachable!("wait_for picked an item");
        };
        item
    }

    async fn next_approval(&mut self) -> Approval {
        let asked = self
            .events
            .wait_for(|event| matches!(event, ThreadEventBody::ApprovalRequested { .. }))
            .await;
        let ThreadEventBody::ApprovalRequested { approval } = asked else {
            unreachable!("wait_for picked an approval");
        };
        approval
    }

    async fn next_reply(&mut self) -> String {
        loop {
            if let AgentItem::Message { text, .. } = self.next_item().await {
                return text;
            }
        }
    }

    fn requests(&self, method: &str) -> Vec<Value> {
        std::fs::read_to_string(self.env.root.path().join("log"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|request| request["method"] == method)
            .collect()
    }

    fn prompt(&self, index: usize) -> Vec<String> {
        self.requests("session/prompt")[index]["params"]["prompt"]
            .as_array()
            .unwrap()
            .iter()
            .map(|part| part["text"].as_str().unwrap().to_owned())
            .collect()
    }

    async fn use_builders(&self) {
        self.env
            .store
            .call(|store| store.set_code_writer(CodeWriter::Builders))
            .await
            .unwrap();
    }

    fn chosen(&self, option: &str) -> Vec<String> {
        self.requests("session/set_config_option")
            .iter()
            .filter(|request| request["params"]["configId"] == option)
            .map(|request| request["params"]["value"].as_str().unwrap().to_owned())
            .collect()
    }

    async fn restart(self) -> Chat {
        self.provider.shutdown().await;
        let TestEnv {
            root,
            store,
            hub,
            thread_id,
            store_runner,
        } = self.env;
        drop((self.provider, self.events, store, hub));
        tokio::task::spawn_blocking(move || store_runner.join().unwrap())
            .await
            .unwrap();
        reopen(root, thread_id).await
    }
}

async fn reopen(root: TempDir, thread_id: kratos_protocol::ThreadId) -> Chat {
    let env = TestEnv::open(
        root,
        Some(thread_id),
        "antigravity",
        ThreadSettings::default(),
    );
    start(env).await
}

#[tokio::test]
async fn a_turn_saves_the_reply_the_edit_and_how_full_the_context_is() {
    let mut chat = open(ThreadSettings::default()).await;
    chat.send("m1", "work").await;

    assert!(matches!(
        chat.next_item().await,
        AgentItem::Message { text, .. } if text == "Editing now."
    ));
    assert!(matches!(
        chat.next_item().await,
        AgentItem::FileChanges { changes, .. } if changes[0].path == "a.rs"
    ));
    assert_eq!(chat.next_reply().await, "Done.");
    assert_eq!(
        chat.turn_end().await,
        (TurnOutcome::Completed, vec!["a.rs".to_owned()], Some(1200))
    );
}

#[tokio::test]
async fn lead_prompt_is_sent_once_and_writer_changes_skip_steers_and_compaction() {
    let mut chat = open(ThreadSettings::default()).await;
    chat.send("m1", "1").await;
    chat.turn_end().await;
    let first = chat.prompt(0);
    assert_eq!(first.len(), 2);
    assert!(first[0].starts_with("[Mori instructions]\nYou lead"));
    assert!(first[0].contains(CodeWriter::LeadDecides.lead_line()));
    assert_eq!(first[1], "1");
    assert_eq!(chat.message("m1").await.input, text_input("1"));

    chat.send("m2", "wait").await;
    chat.turn_started().await;
    chat.use_builders().await;
    chat.send("m3", "2").await;
    chat.steer("m3").await.unwrap();
    chat.turn_end().await;
    assert_eq!(chat.prompt(1), ["wait"]);
    assert_eq!(chat.prompt(2), ["2"]);
    chat.provider
        .compact(chat.env.thread_id.clone())
        .await
        .unwrap();
    chat.turn_end().await;
    assert_eq!(chat.prompt(3), ["/compact"]);

    chat.send("m4", "3").await;
    chat.turn_end().await;
    assert_eq!(
        chat.prompt(4),
        [
            format!(
                "[Mori setting changed] {}",
                CodeWriter::Builders.lead_line()
            ),
            "3".into()
        ]
    );
    chat.send("m5", "4").await;
    chat.turn_end().await;
    assert_eq!(chat.prompt(5), ["4"]);
}

async fn fail_send_then_retry(chat: &mut Chat, pid: u32) {
    let gate = chat.env.root.path().join("open");
    let exit_during_submission = chat.env.store.call(move |_| {
        std::fs::write(gate, "").unwrap();
        let deadline = std::time::Instant::now() + WAIT;
        while fake_agents::process_is_running(pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "fake agent did not exit"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    tokio::join!(biased; chat.send("m2", "2"), exit_during_submission);
    poll_until(async || {
        let status = chat.message("m2").await.status;
        match &status {
            MessageStatus::Failed { error } if error.contains("was not sent") => Ok(()),
            _ => Err(format!("expected a send failure, got {status:?}")),
        }
    })
    .await;
    chat.provider
        .retry(chat.env.thread_id.clone(), message_id("m2"))
        .await
        .unwrap();
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Completed);
    assert_eq!(chat.requests("session/resume").len(), 1);
}

#[tokio::test]
async fn a_failed_first_lead_send_after_promotion_retries_the_full_prompt() {
    let mut env = TestEnv::open(
        tempfile::tempdir().unwrap(),
        None,
        "antigravity",
        ThreadSettings::default(),
    );
    let parent = env.thread_id.clone();
    env.thread_id =
        env.store
            .call(move |store| {
                let lead = store.provider_thread(&parent).unwrap();
                let request = serde_json::from_value(json!({
            "workspaceId":lead.thread.workspace_id, "title":"aside", "provider":"antigravity"
        })).unwrap();
                let place = kratos_store::NewPlace::ProjectFolder {
                    folder: lead.folder,
                };
                store
                    .insert_thread(
                        &kratos_store::NewThread::SideChatOf(&parent),
                        &request,
                        &place,
                    )
                    .unwrap()
                    .id
            })
            .await;
    let mut chat = start(env).await;
    chat.send("m1", "exit on signal").await;
    let pid = chat.next_reply().await.parse().unwrap();
    chat.turn_end().await;
    assert_eq!(chat.prompt(0), ["exit on signal"]);
    let id = chat.env.thread_id.clone();
    chat.env
        .store
        .call(move |store| store.promote_side_chat(&id))
        .await
        .unwrap();
    fail_send_then_retry(&mut chat, pid).await;
    let retry = chat.prompt(1);
    assert!(retry[0].starts_with("[Mori instructions]\nYou lead"));
    assert!(retry[0].contains(CodeWriter::LeadDecides.lead_line()));
    assert_eq!(retry[1], "2");
}

#[tokio::test]
async fn a_failed_send_leaves_the_writer_change_pending_for_retry() {
    let mut chat = open(ThreadSettings::default()).await;
    chat.send("m1", "exit on signal").await;
    let pid = chat.next_reply().await.parse().unwrap();
    chat.turn_end().await;
    chat.use_builders().await;

    fail_send_then_retry(&mut chat, pid).await;
    assert_eq!(
        chat.prompt(1),
        [
            format!(
                "[Mori setting changed] {}",
                CodeWriter::Builders.lead_line()
            ),
            "2".into()
        ]
    );
}

#[tokio::test]
async fn a_restart_reopens_the_same_conversation() {
    let mut chat = open(ThreadSettings::default()).await;
    chat.send("m1", "1").await;
    chat.turn_end().await;

    let mut chat = chat.restart().await;
    chat.turn_end().await;
    chat.send("m2", "1").await;
    chat.turn_end().await;

    assert_eq!(chat.requests("session/new").len(), 1);
    let resumed = chat.requests("session/resume");
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0]["params"]["sessionId"], "session-1");
    assert!(chat.prompt(1)[0].starts_with("[Mori instructions]\n"));
    assert_eq!(chat.prompt(1), chat.prompt(0));
    chat.send("m3", "2").await;
    chat.turn_end().await;
    assert_eq!(chat.prompt(2), ["2"]);
}

#[tokio::test]
async fn a_second_message_waits_for_the_first_turn_and_a_new_model_applies_to_it() {
    let mut chat = open(ThreadSettings::default()).await;
    chat.send("m1", "ask").await;
    let approval = chat.next_approval().await;
    chat.send("m2", "1").await;
    let faster: ThreadSettings = serde_json::from_value(json!({
        "model": "gemini-helium", "permission": "askMe", "planMode": false,
        "contextLimitTokens": null, "effort": "max",
    }))
    .unwrap();
    chat.provider
        .set_settings(chat.env.thread_id.clone(), faster)
        .await
        .unwrap();
    assert_eq!(chat.requests("session/prompt").len(), 1);

    chat.provider
        .decide(approval.id, ApprovalDecision::Accept)
        .await
        .unwrap();
    chat.turn_end().await;
    chat.turn_end().await;

    assert_eq!(chat.requests("session/prompt").len(), 2);
    assert_eq!(chat.chosen("model"), ["gemini-helium"]);
    assert_eq!(chat.chosen("thought_level"), ["xhigh"]);
    assert_eq!(chat.chosen("mode"), ["default", "default"]);
}

#[tokio::test]
async fn ask_me_shows_the_command_and_sends_agy_the_answer() {
    for (decision, answer) in [
        (ApprovalDecision::Accept, "yes"),
        (ApprovalDecision::Decline, "no"),
    ] {
        let mut chat = open(permission(Permission::AskMe)).await;
        chat.send("m1", "ask").await;
        let approval = chat.next_approval().await;
        assert!(matches!(
            &approval.request,
            ApprovalRequest::Command { command, .. } if command == "cargo test"
        ));

        chat.provider.decide(approval.id, decision).await.unwrap();

        assert!(
            chat.next_reply()
                .await
                .contains(&format!("\"optionId\":\"{answer}\""))
        );
        assert_eq!(chat.turn_end().await.0, TurnOutcome::Completed);
    }
}

#[tokio::test]
async fn yolo_answers_agy_without_asking_but_still_blocks_what_the_user_blocked() {
    let mut chat = open(permission(Permission::FullAccess)).await;
    chat.send("m1", "ask").await;
    assert!(chat.next_reply().await.contains("\"optionId\":\"yes\""));
    chat.turn_end().await;

    let blocked: SetToolRule =
        serde_json::from_value(json!({ "tool": "commands", "rule": ToolRule::Block })).unwrap();
    chat.env
        .store
        .call(move |store| store.set_tool_rule(&blocked))
        .await
        .unwrap();
    chat.send("m2", "ask").await;
    assert!(chat.next_reply().await.contains("\"optionId\":\"no\""));
}

#[tokio::test]
async fn stopping_ends_the_turn_and_closes_a_waiting_question() {
    let mut chat = open(ThreadSettings::default()).await;
    chat.send("m1", "ask").await;
    chat.next_approval().await;

    chat.provider
        .stop(chat.env.thread_id.clone())
        .await
        .unwrap();

    chat.events
        .wait_for(|event| matches!(event, ThreadEventBody::ApprovalClosed { .. }))
        .await;
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Interrupted);
}

#[tokio::test]
async fn a_message_sent_mid_task_joins_the_running_turn() {
    let mut chat = open(ThreadSettings::default()).await;
    chat.send("m1", "wait").await;
    chat.turn_started().await;
    chat.send("m2", "2").await;

    chat.steer("m2").await.unwrap();

    assert_eq!(chat.next_reply().await, "waiting");
    assert_eq!(chat.next_reply().await, "word word ");
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Completed);
    let [first, second] = [chat.message("m1").await, chat.message("m2").await];
    assert!(matches!(first.status, MessageStatus::Accepted { .. }));
    assert_eq!(first.status, second.status);
}

#[tokio::test]
async fn a_refused_mid_task_message_waits_its_turn_and_the_work_goes_on() {
    let mut chat = open(ThreadSettings::default()).await;
    chat.send("m1", "wait").await;
    chat.turn_started().await;
    chat.send("m2", "steer refused").await;
    chat.steer("m2").await.unwrap();
    let (store, thread_id) = (&chat.env.store, &chat.env.thread_id);
    poll_until(async || {
        let status = stored_message(store, thread_id, "m2").await.status;
        (status == MessageStatus::Queued)
            .then_some(())
            .ok_or_else(|| format!("{status:?}"))
    })
    .await;

    chat.send("m3", "1").await;
    chat.steer("m3").await.unwrap();

    assert_eq!(chat.turn_end().await.0, TurnOutcome::Completed);
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Completed);
    let [joined, waited] = [chat.message("m3").await, chat.message("m2").await];
    assert!(matches!(waited.status, MessageStatus::Accepted { .. }));
    assert_ne!(joined.status, waited.status);
}

#[tokio::test]
async fn a_message_cannot_join_while_agy_waits_for_an_answer() {
    let mut chat = open(ThreadSettings::default()).await;
    chat.send("m1", "ask").await;
    chat.next_approval().await;
    chat.send("m2", "2").await;

    assert!(chat.steer("m2").await.is_err());
    assert_eq!(chat.message("m2").await.status, MessageStatus::Queued);
}

#[tokio::test]
async fn an_agent_that_ignores_stop_is_closed_and_the_next_message_still_runs() {
    let mut chat = open(ThreadSettings::default()).await;
    chat.send("m1", "ignore stop").await;
    chat.turn_started().await;

    tokio::time::timeout(WAIT, chat.provider.stop(chat.env.thread_id.clone()))
        .await
        .expect("stop always answers")
        .unwrap();
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Interrupted);

    chat.send("m2", "1").await;
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Completed);
}

fn shown(chat: &Chat) -> Vec<String> {
    match chat.env.hub.watch_live(&chat.env.thread_id).0 {
        Some(LiveUpdate::Snapshot { hooks, .. }) => {
            hooks.into_iter().map(|hook| hook.label).collect()
        }
        _ => Vec::new(),
    }
}

async fn shows(chat: &Chat, expected: &[&str]) {
    poll_until(async || {
        let shown = shown(chat);
        (shown == expected)
            .then_some(())
            .ok_or_else(|| format!("the chat shows {shown:?}, not {expected:?}"))
    })
    .await;
}

#[tokio::test]
async fn a_quiet_turn_says_it_is_finishing_up_until_agy_speaks_again() {
    let mut chat = open(ThreadSettings::default()).await;
    chat.send("m1", "wait").await;
    chat.turn_started().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        shown(&chat),
        Vec::<String>::new(),
        "a short pause is normal"
    );
    shows(&chat, &["Finishing up…"]).await;

    chat.send("m2", "ask").await;
    chat.steer("m2").await.unwrap();
    chat.next_approval().await;
    shows(&chat, &[]).await;
}

#[tokio::test]
async fn stop_ends_a_quiet_turn_in_about_two_seconds_and_never_before_agy_is_gone() {
    let root = tempfile::tempdir().unwrap();
    let env = TestEnv::open(root, None, "antigravity", ThreadSettings::default());
    let mut chat = start_with(env, Duration::ZERO, Duration::from_secs(60)).await;
    chat.send("m1", "linger").await;
    chat.turn_started().await;
    shows(&chat, &["Finishing up…"]).await;

    let asked = std::time::Instant::now();
    let stop = tokio::spawn({
        let (provider, thread_id) = (chat.provider.clone(), chat.env.thread_id.clone());
        async move { provider.stop(thread_id).await }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    chat.send("m2", "1").await;
    stop.await.unwrap().unwrap();
    let took = asked.elapsed();

    let agy: u32 = chat.next_reply().await.parse().unwrap();
    assert!(!fake_agents::process_is_running(agy));
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Interrupted);
    assert!(
        (Duration::from_millis(1_500)..Duration::from_secs(5)).contains(&took),
        "Stop took {took:?}"
    );
    assert_eq!(chat.next_reply().await, "word ");
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Completed);
}

#[tokio::test]
async fn a_crash_fails_the_turn_and_the_next_message_reopens_the_conversation() {
    let mut chat = open(ThreadSettings::default()).await;
    chat.send("m1", "exit").await;
    assert!(matches!(
        chat.turn_end().await.0,
        TurnOutcome::Failed { error } if error.contains("code 3")
    ));

    chat.send("m2", "1").await;
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Completed);
    assert_eq!(chat.requests("session/resume").len(), 1);
}

#[tokio::test]
async fn a_model_agy_does_not_know_pauses_the_chat_and_keeps_the_message() {
    let settings: ThreadSettings = serde_json::from_value(json!({
        "model": "missing", "permission": "askMe", "planMode": false, "contextLimitTokens": null,
    }))
    .unwrap();
    let mut chat = open(settings).await;
    chat.send("m1", "1").await;

    chat.events
        .wait_for(|event| {
            matches!(
                event,
                ThreadEventBody::ThreadPaused { reason: PauseReason::Unavailable { error } }
                    if error.contains("no such model")
            )
        })
        .await;
    let kept = stored_message(&chat.env.store, &chat.env.thread_id, "m1").await;
    assert_eq!(kept.status, MessageStatus::Queued);
}

#[tokio::test]
async fn archiving_closes_the_agent() {
    let mut chat = open(ThreadSettings::default()).await;
    chat.send("m1", "1").await;
    chat.turn_end().await;

    chat.provider
        .close_thread(chat.env.thread_id.clone())
        .await
        .unwrap();
    chat.send("m2", "1").await;
    chat.turn_end().await;

    poll_until(|| async {
        let started = chat.requests("initialize").len();
        (started == 2)
            .then_some(())
            .ok_or(format!("{started} agents were started"))
    })
    .await;
}

#[tokio::test]
async fn usage_is_read_without_opening_a_chat() {
    let chat = open(ThreadSettings::default()).await;

    chat.provider.refresh_usage().await.unwrap();

    let account = chat.usage.account(Provider::Antigravity).unwrap();
    assert_eq!(account.buckets[0].name.as_deref(), Some("Gemini Models"));
    assert!(chat.requests("initialize").is_empty());
}

#[tokio::test]
async fn a_plan_is_saved_for_the_user_and_agy_never_starts_building_it() {
    let mut chat = open(ThreadSettings {
        plan_mode: true,
        ..permission(Permission::FullAccess)
    })
    .await;
    chat.send("m1", "plan").await;

    assert!(matches!(
        chat.next_item().await,
        AgentItem::Plan { text, .. } if text == "1. Fix it"
    ));
    assert!(chat.next_reply().await.contains("\"optionId\":\"no\""));
    assert_eq!(chat.chosen("mode"), ["plan"]);
}

#[tokio::test]
async fn stopping_while_opening_cancels_the_old_open_so_a_fixed_message_runs() {
    let root = tempfile::tempdir().unwrap();
    let bad: ThreadSettings = serde_json::from_value(json!({
        "model": "missing", "permission": "askMe", "planMode": false, "contextLimitTokens": null,
    }))
    .unwrap();
    let env = TestEnv::open(root, None, "antigravity", bad);
    let mut chat = start_opening_slowly(env, Duration::from_millis(400)).await;

    chat.send("m1", "1").await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    chat.provider
        .stop(chat.env.thread_id.clone())
        .await
        .unwrap();
    let drafted = stored_message(&chat.env.store, &chat.env.thread_id, "m1").await;
    assert_eq!(drafted.status, MessageStatus::Draft);

    chat.provider
        .set_settings(chat.env.thread_id.clone(), ThreadSettings::default())
        .await
        .unwrap();
    chat.send("m2", "1").await;

    let outcome = tokio::time::timeout(Duration::from_secs(3), chat.turn_end()).await;
    assert!(
        outcome.is_ok(),
        "m2 never ran because the stopped open paused the thread: {:?}",
        thread_details(&chat.env.store, &chat.env.thread_id)
            .await
            .paused
    );
}

#[tokio::test]
async fn clearing_model_and_effort_back_to_default_resets_agy_instead_of_keeping_the_old_one() {
    let chosen: ThreadSettings = serde_json::from_value(json!({
        "model": "gemini-helium", "permission": "askMe", "planMode": false,
        "contextLimitTokens": null, "effort": "high",
    }))
    .unwrap();
    let mut chat = open(chosen).await;
    chat.send("m1", "1").await;
    chat.turn_end().await;
    assert_eq!(chat.chosen("model"), ["gemini-helium"]);
    assert_eq!(chat.chosen("thought_level"), ["high"]);

    chat.provider
        .set_settings(chat.env.thread_id.clone(), ThreadSettings::default())
        .await
        .unwrap();
    chat.send("m2", "1").await;
    chat.turn_end().await;

    let restarted = chat.requests("initialize").len() > 1;
    let cleared_model = chat.chosen("model").len() > 1;
    let cleared_effort = chat.chosen("thought_level").len() > 1;
    assert!(
        restarted || (cleared_model && cleared_effort),
        "agy kept the old model/effort on the open session: initialize={}, model={:?}, thought_level={:?}",
        chat.requests("initialize").len(),
        chat.chosen("model"),
        chat.chosen("thought_level"),
    );
}

#[tokio::test]
async fn plan_mode_rejects_switch_mode_even_without_inline_plan_text() {
    let mut chat = open(ThreadSettings {
        plan_mode: true,
        ..permission(Permission::AskMe)
    })
    .await;
    chat.send("m1", "plan_no_text").await;

    let reply = tokio::time::timeout(Duration::from_secs(10), chat.next_reply()).await;
    assert!(
        reply.is_ok(),
        "plan mode asked the user to approve switch_mode instead of rejecting it"
    );
    assert!(
        reply.unwrap().contains("\"optionId\":\"no\""),
        "switch_mode in plan mode must be rejected"
    );
}

#[tokio::test]
async fn two_chats_run_at_once_without_interfering() {
    let mut chat = open(permission(Permission::AskMe)).await;
    let second_id = another_thread(
        &chat.env.store,
        chat.env.root.path(),
        "antigravity",
        "second",
    )
    .await;
    let second_pages = chat
        .env
        .hub
        .follow(second_id.clone(), Seq::BEFORE_FIRST)
        .await
        .unwrap();
    let mut second_events = EventFeed::new(second_pages);

    chat.send("m1", "ask").await;
    chat.provider
        .send(
            second_id.clone(),
            message_id("m2"),
            text_input("ask"),
            MessageOrigin::User,
        )
        .await
        .unwrap();

    let _first_approval = chat.next_approval().await;
    let ThreadEventBody::ApprovalRequested {
        approval: second_approval,
    } = second_events
        .wait_for(|event| matches!(event, ThreadEventBody::ApprovalRequested { .. }))
        .await
    else {
        unreachable!();
    };

    chat.provider
        .stop(chat.env.thread_id.clone())
        .await
        .unwrap();
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Interrupted);

    chat.provider
        .decide(second_approval.id, ApprovalDecision::Accept)
        .await
        .unwrap();
    let ended = second_events
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    assert!(matches!(
        ended,
        ThreadEventBody::TurnCompleted {
            outcome: TurnOutcome::Completed,
            ..
        }
    ));
}

#[tokio::test]
async fn compacting_says_how_big_the_chat_was_and_never_reports_its_own_cost_as_the_new_size() {
    let mut chat = open(permission(Permission::AskMe)).await;
    chat.send("m1", "work").await;
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Completed);

    chat.provider
        .compact(chat.env.thread_id.clone())
        .await
        .unwrap();
    let compacted = chat
        .events
        .wait_for(|event| matches!(event, ThreadEventBody::ContextCompacted { .. }))
        .await;
    let ThreadEventBody::ContextCompacted { compaction } = compacted else {
        unreachable!();
    };
    assert_eq!(compaction.started, CompactStart::Asked);
    assert_eq!(
        compaction.size,
        CompactedSize::Before {
            before_tokens: 1200
        }
    );
    let ended = chat
        .events
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    assert!(matches!(
        ended,
        ThreadEventBody::TurnCompleted { context: None, .. }
    ));
}

#[tokio::test]
async fn a_failed_open_while_compacting_reports_compact_failed_and_does_not_pause_or_keep_compact_queued()
 {
    let mut chat = open(permission(Permission::AskMe)).await;
    chat.send("m1", "work").await;
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Completed);

    let missing: ThreadSettings = serde_json::from_value(json!({
        "model": "missing", "permission": "askMe", "planMode": false, "contextLimitTokens": null,
    }))
    .unwrap();
    chat.provider
        .set_settings(chat.env.thread_id.clone(), missing)
        .await
        .unwrap();

    chat.provider
        .compact(chat.env.thread_id.clone())
        .await
        .unwrap();

    let failed = tokio::time::timeout(
        Duration::from_secs(10),
        chat.events
            .wait_for(|event| matches!(event, ThreadEventBody::CompactFailed { .. })),
    )
    .await;
    let details = thread_details(&chat.env.store, &chat.env.thread_id).await;
    assert!(
        failed.is_ok(),
        "expected CompactFailed, but thread paused={:?}, queue={:?}",
        details.paused,
        details.queue
    );
    assert_eq!(details.paused, None);
    assert!(
        details.queue.is_empty(),
        "compact stayed queued: {:?}",
        details.queue
    );
}

#[tokio::test]
async fn stopping_while_opening_for_compact_cancels_the_compact_instead_of_leaving_a_draft() {
    let root = tempfile::tempdir().unwrap();
    let env = TestEnv::open(root, None, "antigravity", permission(Permission::AskMe));
    let mut chat = start_opening_slowly(env, Duration::from_millis(300)).await;
    chat.send("m1", "work").await;
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Completed);

    chat.provider
        .close_thread(chat.env.thread_id.clone())
        .await
        .unwrap();

    chat.provider
        .compact(chat.env.thread_id.clone())
        .await
        .unwrap();
    chat.provider
        .stop(chat.env.thread_id.clone())
        .await
        .unwrap();

    let details = thread_details(&chat.env.store, &chat.env.thread_id).await;
    assert!(
        details.drafts.is_empty(),
        "stopping compact while opening left /compact as a draft: {:?}",
        details.drafts
    );
}

#[tokio::test]
async fn compacting_after_engine_restart_still_reports_size_before_compacting() {
    let mut chat = open(permission(Permission::AskMe)).await;
    chat.send("m1", "work").await;
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Completed);

    let mut chat = chat.restart().await;
    chat.turn_end().await;

    chat.provider
        .compact(chat.env.thread_id.clone())
        .await
        .unwrap();
    let compacted = chat
        .events
        .wait_for(|event| matches!(event, ThreadEventBody::ContextCompacted { .. }))
        .await;
    let ThreadEventBody::ContextCompacted { compaction } = compacted else {
        unreachable!();
    };
    assert_eq!(
        compaction.size,
        CompactedSize::Before {
            before_tokens: 1200
        }
    );
}

#[tokio::test]
async fn compacting_after_a_stopped_turn_without_usage_still_reports_size_before_compacting() {
    let mut chat = open(permission(Permission::AskMe)).await;
    chat.send("m1", "work").await;
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Completed);

    chat.send("m2", "ask").await;
    let _approval = chat.next_approval().await;
    chat.provider
        .stop(chat.env.thread_id.clone())
        .await
        .unwrap();
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Interrupted);

    chat.provider
        .compact(chat.env.thread_id.clone())
        .await
        .unwrap();
    let compacted = chat
        .events
        .wait_for(|event| matches!(event, ThreadEventBody::ContextCompacted { .. }))
        .await;
    let ThreadEventBody::ContextCompacted { compaction } = compacted else {
        unreachable!();
    };
    assert_eq!(
        compaction.size,
        CompactedSize::Before {
            before_tokens: 1200
        }
    );
}

async fn runaway_chat(args: Vec<std::ffi::OsString>) -> Chat {
    let env = TestEnv::open(
        tempfile::tempdir().unwrap(),
        None,
        "antigravity",
        ThreadSettings::default(),
    );
    start_configured(
        env,
        UsageTracker::default(),
        Duration::ZERO,
        Duration::from_secs(5),
        common::TEST_LIMITS,
        args,
    )
    .await
}

#[tokio::test]
async fn runaway_counts_response_cycles_including_usage_only_and_preserves_replies() {
    let mut chat = runaway_chat(vec![]).await;
    chat.send("m1", "runaway").await;
    assert_eq!(chat.next_reply().await, "First reply");
    let id = common::warning_id(chat.events.wait_for(common::is_warning).await);
    assert_eq!(chat.next_reply().await, "Third");
    assert_eq!(chat.next_reply().await, "Fourth");
    assert_eq!(
        chat.turn_end().await,
        (common::runaway_stop(), vec![], Some(1200))
    );
    assert_eq!(chat.prompt(1), [common::WARNING]);
    assert!(matches!(
        chat.message(id.as_str()).await.status,
        MessageStatus::Accepted { .. }
    ));
    assert_eq!(chat.requests("session/cancel").len(), 1);
    assert_eq!(chat.requests("session/prompt").len(), 2);
}

#[tokio::test]
async fn a_rejected_runaway_warning_cannot_become_a_new_prompt() {
    let mut chat = runaway_chat(vec!["--refuse-warning".into()]).await;
    chat.send("m1", "runaway").await;
    let warning = common::warning_id(chat.events.wait_for(common::is_warning).await);
    chat.events
        .wait_for(|event| {
            matches!(event, ThreadEventBody::MessageStatusChanged {
        message_id, status: MessageStatus::Cancelled } if *message_id == warning)
        })
        .await;
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Completed);
    chat.send("m2", "next task").await;
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Completed);
    assert_eq!(
        chat.message(warning.as_str()).await.status,
        MessageStatus::Cancelled
    );
    assert_eq!(chat.prompt(2), ["next task"]);
    assert_eq!(chat.requests("session/prompt").len(), 3);
}

#[tokio::test]
async fn quota_exhaustion_pauses_the_turn_and_notifies_the_scheduler() {
    let mut chat = open(ThreadSettings::default()).await;
    chat.send("m1", "rate limited").await;
    assert!(matches!(
        chat.turn_end().await.0,
        TurnOutcome::Failed { .. }
    ));
    let stop = tokio::time::timeout(WAIT, chat.stops.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stop.thread_id, chat.env.thread_id);
    assert_eq!(stop.provider, Provider::Antigravity);
    let thread = thread_details(&chat.env.store, &chat.env.thread_id).await;
    assert_eq!(
        thread.paused,
        Some(PauseReason::UsageLimit {
            turn_id: stop.turn_id,
            resets_at: None
        })
    );
}

fn report_usage(root: &std::path::Path, claude_left: f64, claude_resets: &str) {
    let groups = json!([
        { "name": "Claude Models", "buckets": [
            { "window": "5h", "remaining_fraction": claude_left, "reset_time": claude_resets },
        ]},
        { "name": "Gemini Models", "buckets": [
            { "window": "weekly", "remaining_fraction": 0.0, "reset_time": "2100-01-06T00:00:00Z" },
        ]},
    ]);
    std::fs::write(root.join(USAGE_GROUPS), groups.to_string()).unwrap();
}

#[tokio::test]
async fn a_claude_chat_waits_only_for_the_claude_models_though_gemini_is_spent_for_longer() {
    let settings = ThreadSettings {
        model: RequiredText::new("claude-sonnet-5-5"),
        ..ThreadSettings::default()
    };
    let env = TestEnv::open(tempfile::tempdir().unwrap(), None, "antigravity", settings);
    let root = env.root.path().to_owned();
    report_usage(&root, 0.0, "2100-01-01T00:00:00Z");
    let clock = ManualClock::starting_at(at(RESET - 2 * HOUR));
    let mut chat = start_configured(
        env,
        UsageTracker::with_clock(clock.clone()),
        Duration::ZERO,
        Duration::from_secs(5),
        Default::default(),
        Vec::new(),
    )
    .await;
    let (_, no_stops) = tokio::sync::mpsc::unbounded_channel();
    let stops = std::mem::replace(&mut chat.stops, no_stops);
    let mut scheduler = SchedulerState::Stopped(stops);
    let absent = || "not running in this test".to_owned();
    let providers = Providers::new(Err(absent()), Err(absent()), Ok(chat.provider.clone()));
    scheduler
        .start(
            chat.env.hub.clone(),
            chat.env.store.clone(),
            chat.usage.clone(),
            providers,
        )
        .await;

    chat.send("m1", "rate limited").await;
    let scheduled = chat.events.next_continuation().await;
    assert_eq!(scheduled.state, ContinuationState::Scheduled);
    assert_eq!(scheduled.waits_on.limit_ids, ["Claude Models"]);
    clock.wait_for_wake_up_at(at(RESET)).await;

    report_usage(&root, 0.0, "2100-01-01T01:00:00Z");
    clock.advance_to(at(RESET));
    let again = chat.events.next_continuation().await;
    assert_eq!(again.state, ContinuationState::Scheduled);
    assert_eq!(again.waits_on.limit_ids, ["Claude Models"]);
    clock.wait_for_wake_up_at(at(RESET + HOUR)).await;

    report_usage(&root, 1.0, "2100-01-01T06:00:00Z");
    clock.advance_to(at(RESET + HOUR));
    let sent = chat.events.next_continuation().await;
    assert!(
        matches!(sent.state, ContinuationState::Sent { .. }),
        "{sent:?}"
    );
    assert_eq!(chat.turn_end().await.0, TurnOutcome::Completed);
}
