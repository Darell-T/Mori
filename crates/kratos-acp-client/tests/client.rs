use std::time::Duration;

use kratos_acp_client::{
    Agent, ConnectError, Content, Incoming, Initialized, Launch, NewSession, PermissionAsk,
    PermissionOptionKind, PromptBlock, RequestError, SessionId, SessionSettings, SessionUpdate,
    StopReason, connect,
};
use serde_json::Value;
use tokio::sync::mpsc;

fn launch() -> Launch {
    #[cfg(windows)]
    kratos_process::contain_current_process().unwrap();
    Launch::new(
        "Fake",
        fake_agents::executable("fake-acp"),
        std::env::temp_dir(),
    )
}

async fn session() -> (Agent, mpsc::Receiver<Incoming>, SessionId) {
    let (agent, incoming, _) = connect(launch()).await.unwrap();
    let session = agent
        .new_session(&SessionSettings {
            cwd: std::env::temp_dir(),
            mcp_servers: Vec::new(),
        })
        .await
        .unwrap();
    (agent, incoming, session.session_id)
}

async fn next(incoming: &mut mpsc::Receiver<Incoming>) -> Incoming {
    tokio::time::timeout(Duration::from_secs(10), incoming.recv())
        .await
        .expect("the fake writes something")
        .expect("the stream stays open")
}

fn say(agent: &Agent, session_id: &SessionId, text: &str) {
    let text = text.to_owned();
    agent
        .prompt(session_id, &[PromptBlock::Text { text }])
        .unwrap();
}

fn text_of(incoming: Incoming) -> String {
    match incoming {
        Incoming::Update {
            update:
                SessionUpdate::AgentMessageChunk {
                    content: Content::Text { text },
                },
            ..
        } => text,
        other => panic!("expected text, got {other:?}"),
    }
}

async fn permission(incoming: &mut mpsc::Receiver<Incoming>) -> PermissionAsk {
    match next(incoming).await {
        Incoming::Permission(ask) => ask,
        other => panic!("expected a permission request, got {other:?}"),
    }
}

async fn outcome_sent(incoming: &mut mpsc::Receiver<Incoming>) -> Value {
    let answer: Value = serde_json::from_str(&text_of(next(incoming).await)).unwrap();
    answer["result"]["outcome"].clone()
}

#[tokio::test]
async fn a_turn_ends_only_after_every_update_before_it() {
    let (agent, mut incoming, session_id) = session().await;
    say(&agent, &session_id, "600");
    for _ in 0..600 {
        assert_eq!(text_of(next(&mut incoming).await), "word ");
    }
    assert!(matches!(
        next(&mut incoming).await,
        Incoming::PromptEnded { session_id: ended, outcome: Ok(StopReason::EndTurn), .. }
            if ended == session_id
    ));
    agent.close().await;
}

#[tokio::test]
async fn a_permission_answer_reaches_the_agent() {
    let (agent, mut incoming, session_id) = session().await;
    say(&agent, &session_id, "ask");
    let ask = permission(&mut incoming).await;
    assert_eq!(ask.request.tool_call.title.as_deref(), Some("cargo test"));
    assert_eq!(ask.request.options[0].kind, PermissionOptionKind::AllowOnce);
    assert!(ask.choose("yes"));
    let outcome = outcome_sent(&mut incoming).await;
    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "yes");
    agent.close().await;
}

#[tokio::test]
async fn a_dropped_permission_request_is_never_an_approval() {
    let (agent, mut incoming, session_id) = session().await;
    say(&agent, &session_id, "ask");
    drop(permission(&mut incoming).await);
    assert_eq!(
        outcome_sent(&mut incoming).await["outcome"],
        Value::from("cancelled")
    );
    agent.close().await;
}

#[tokio::test]
async fn an_option_the_agent_never_offered_is_not_an_approval() {
    let (agent, mut incoming, session_id) = session().await;
    say(&agent, &session_id, "ask");
    assert!(!permission(&mut incoming).await.choose("always"));
    assert_eq!(
        outcome_sent(&mut incoming).await["outcome"],
        Value::from("cancelled")
    );
    agent.close().await;
}

#[tokio::test]
async fn a_cancelled_turn_ends_as_cancelled() {
    let (agent, mut incoming, session_id) = session().await;
    say(&agent, &session_id, "wait");
    assert_eq!(text_of(next(&mut incoming).await), "waiting");
    assert!(agent.cancel(&session_id));
    assert!(matches!(
        next(&mut incoming).await,
        Incoming::PromptEnded {
            outcome: Ok(StopReason::Cancelled),
            ..
        }
    ));
    agent.close().await;
}

#[tokio::test]
async fn an_exit_during_a_turn_is_reported_and_later_requests_fail() {
    let (agent, mut incoming, session_id) = session().await;
    say(&agent, &session_id, "exit");
    match next(&mut incoming).await {
        Incoming::Exited(exit) => assert_eq!(exit.to_string(), "Fake exited (code 3)"),
        other => panic!("expected the exit, got {other:?}"),
    }
    assert!(matches!(
        agent.close_session(&session_id).await,
        Err(RequestError::Exited(_))
    ));
}

#[tokio::test]
async fn a_refused_setting_gives_the_agents_reason() {
    let (agent, _incoming, session_id) = session().await;
    let refused = agent
        .set_config_option(&session_id, "model", "missing")
        .await
        .unwrap_err();
    assert_eq!(refused.to_string(), "no such model");
    agent.close().await;
}

#[tokio::test]
async fn a_request_kratos_does_not_serve_is_refused() {
    let (agent, mut incoming, session_id) = session().await;
    say(&agent, &session_id, "read my files");
    let answer: Value = serde_json::from_str(&text_of(next(&mut incoming).await)).unwrap();
    assert_eq!(answer["id"], "file-1");
    assert_eq!(answer["error"]["code"], -32601);
    agent.close().await;
}

#[tokio::test]
async fn an_agent_with_another_protocol_version_is_refused() {
    let mut launch = launch();
    launch.child.args.push("--newer-version".into());
    let refused = connect(launch).await.unwrap_err();
    assert!(matches!(refused, ConnectError::Version { offered: 2, .. }));
}

#[test]
fn the_handshake_recorded_from_agy_reads_in_full() {
    let mut lines = include_str!("agy-1.6.3-handshake.jsonl")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap());
    let mut result = || lines.next().unwrap()["result"].take();
    let initialized: Initialized = serde_json::from_value(result()).unwrap();
    let sessions = &initialized.agent_capabilities.session_capabilities;
    assert!(sessions.can_resume() && sessions.can_close());
    let session: NewSession = serde_json::from_value(result()).unwrap();
    let options: Vec<(&str, usize)> = session
        .config_options
        .iter()
        .map(|option| (option.id.as_str(), option.options.len()))
        .collect();
    assert_eq!(options, [("model", 8), ("thought_level", 4), ("mode", 4)]);
    let mut update =
        || serde_json::from_value(lines.next().unwrap()["params"]["update"].take()).unwrap();
    assert!(matches!(
        update(),
        SessionUpdate::AvailableCommandsUpdate { available_commands }
            if available_commands.iter().any(|command| command.name == "compact")
    ));
    assert_eq!(
        update(),
        SessionUpdate::UsageUpdate {
            used: 0,
            size: 1_048_576
        }
    );
}
