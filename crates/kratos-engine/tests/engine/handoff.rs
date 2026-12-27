use std::time::Instant;

use fake_agents::codex_control;
use kratos_api_client::{ApiReply, Client};
use kratos_protocol::{
    ContextLimit, Effort, PlaceRequest, Provider, RequiredText, Thread, ThreadDetails, ThreadEvent,
    ThreadEventBody, routes,
};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::claude_threads::{claude_control, first_process_received};
use super::running_engine::{RunningEngine, WAIT, fake_codex_at, post};
use super::thread_places::{create, git, new_repository, workspace_at};

fn hand_off(client: &Client, thread: &Thread, provider: &str) -> ApiReply {
    client
        .post(
            &routes::thread_handoff(&thread.id),
            &json!({ "provider": provider }),
        )
        .unwrap()
}

fn details(client: &Client, thread: &Thread) -> ThreadDetails {
    client
        .get(&routes::thread(&thread.id))
        .unwrap()
        .parse()
        .unwrap()
}

fn events(client: &Client, thread: &Thread) -> Vec<ThreadEventBody> {
    client
        .get(&format!("/api/threads/{}/events", thread.id))
        .unwrap()
        .parse::<Vec<ThreadEvent>>()
        .unwrap()
        .into_iter()
        .map(|event| event.event)
        .collect()
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "never {what}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn turns_completed(client: &Client, thread: &Thread) -> usize {
    events(client, thread)
        .iter()
        .filter(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .count()
}

fn sent_text(frames: &[Value]) -> String {
    let user = frames
        .iter()
        .find(|frame| frame["type"] == "user")
        .expect("the CLI got a message");
    user["message"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn a_codex_thread_moves_to_claude_which_gets_the_task_and_the_changes_from_kratos() {
    let root = TempDir::new().unwrap();
    let repository = new_repository(&root);
    std::fs::create_dir(repository.join("src")).unwrap();
    std::fs::write(
        repository.join("src/parse.rs"),
        "#[test]\nfn parses_numbers() {}\n",
    )
    .unwrap();
    git(&repository, &["add", "src/parse.rs"]);
    git(&repository, &["commit", "--quiet", "--message", "tests"]);
    let engine = RunningEngine::start_with_answering_claude(&root.path().join("kratos"));
    let workspace = workspace_at(&engine, &repository);
    let client = engine.client();
    let thread = create(&client, &workspace, "parser", PlaceRequest::default());
    post(&client, &thread, "Fix the parser. Keep the public API.");
    engine.start_turn();
    wait_until("ran the turn", || {
        details(&client, &thread).running_turn.is_some()
    });

    let refused = hand_off(&client, &thread, "claude");
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(
        refused.body["error"]
            .as_str()
            .unwrap()
            .contains("a turn runs"),
        "{}",
        refused.body
    );
    std::fs::remove_file(repository.join("src/parse.rs")).unwrap();
    let deleted = json!({ "type": "fileChange", "id": "patch-1", "status": "completed",
        "changes": [{ "path": repository.join("src").join("parse.rs"),
                      "kind": { "type": "delete" }, "diff": "" }] });
    engine.fake_codex_request(codex_control::emit(
        "item/completed",
        json!({ "threadId": "thread-A", "turnId": "turn-1", "completedAtMs": 0, "item": deleted }),
    ));
    std::fs::write(repository.join("src/generated.rs"), "pub fn made() {}\n").unwrap();
    let port = codex_control::read_port(&engine.fake_codex_control_file()).unwrap();
    engine.fake_codex_request(codex_control::complete("thread-A", "turn-1", "completed"));
    wait_until("ended the turn", || {
        details(&client, &thread).running_turn.is_none()
    });
    std::fs::write(repository.join("README.md"), "the user's own edit\n").unwrap();

    let moved = hand_off(&client, &thread, "claude");
    assert_eq!(moved.status, 200, "{}", moved.body);
    let moved: ThreadDetails = moved.parse().unwrap();
    assert_eq!(moved.thread.provider, Provider::Claude);
    assert_eq!(moved.settings.model, None);
    let text = sent_text(&first_process_received(&engine.fake_claude_log()));
    assert!(text.contains("moves to you from codex"), "{text}");
    assert!(
        text.contains("word for word:\nFix the parser. Keep the public API.\n"),
        "{text}"
    );
    assert!(
        text.contains("Tests removed:\n- parses_numbers\n"),
        "{text}"
    );
    assert!(text.contains("- src/parse.rs +0 -2\n"), "{text}");
    assert!(text.contains("- src/generated.rs +1 -0\n"), "{text}");
    assert!(!text.contains("README.md"), "{text}");
    assert!(
        text.contains("git status shows everything uncommitted"),
        "{text}"
    );
    assert!(
        events(&client, &thread).contains(&ThreadEventBody::HandedOff {
            from: Provider::Codex,
            to: Provider::Claude,
            from_model: None,
            to_model: None,
        })
    );
    assert!(
        fake_codex_at(port, "test/answers", json!({})).is_none(),
        "the thread's Codex still runs"
    );
    let again = hand_off(&client, &thread, "claude");
    assert_eq!(again.status, 409, "{}", again.body);
    assert!(
        again.body["error"]
            .as_str()
            .unwrap()
            .contains("already runs"),
        "{}",
        again.body
    );
}

#[test]
fn a_message_sent_with_a_handoff_reaches_the_new_agent_behind_the_summary() {
    let home = tempfile::tempdir().unwrap();
    let engine = RunningEngine::start_with_answering_claude(home.path());
    let client = engine.client();
    let thread = engine.create_thread_of(Provider::Codex);
    let chosen = client
        .put(
            &routes::thread_settings(&thread.id),
            &json!({ "model": "gpt-6-luna", "permission": "askMe", "planMode": false,
                     "contextLimitTokens": null, "effort": "low" }),
        )
        .unwrap();
    assert_eq!(chosen.status, 200, "{}", chosen.body);
    post(&client, &thread, "Fix the parser.");
    engine.start_turn();
    engine.fake_codex_request(codex_control::complete("thread-A", "turn-1", "completed"));
    wait_until("ended the turn", || turns_completed(&client, &thread) == 1);

    let asked = "Look for a case it missed.";
    let moved = client
        .post(
            &routes::thread_handoff(&thread.id),
            &json!({ "provider": "claude", "model": "opus", "effort": "high",
                     "input": [{ "type": "text", "text": asked }] }),
        )
        .unwrap();

    assert_eq!(moved.status, 200, "{}", moved.body);
    let moved: ThreadDetails = moved.parse().unwrap();
    assert_eq!(moved.settings.effort, Some(Effort::High));
    let frames = first_process_received(&engine.fake_claude_log());
    let user = frames.iter().find(|frame| frame["type"] == "user").unwrap();
    let content = user["message"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 2, "{content:?}");
    assert!(sent_text(&frames).contains("Fix the parser."));
    assert_eq!(content[1]["text"], asked);
    assert!(
        events(&client, &thread).contains(&ThreadEventBody::HandedOff {
            from: Provider::Codex,
            to: Provider::Claude,
            from_model: RequiredText::new("gpt-6-luna"),
            to_model: RequiredText::new("opus"),
        })
    );
}

fn claude_sessions(engine: &RunningEngine) -> Vec<Vec<String>> {
    std::fs::read_to_string(engine.fake_claude_log())
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|start| serde_json::from_value(start["arguments"].clone()).ok())
        .collect()
}

fn value_after<'a>(arguments: &'a [String], flag: &str) -> Option<&'a str> {
    arguments
        .iter()
        .find_map(|argument| argument.strip_prefix(flag)?.strip_prefix('='))
}

#[test]
fn a_thread_handed_back_to_claude_starts_a_new_session_instead_of_resuming_the_old_one() {
    let home = tempfile::tempdir().unwrap();
    let engine = RunningEngine::start_with_answering_claude(home.path());
    let client = engine.client();
    let thread = engine.create_thread_of(Provider::Claude);
    let uuid = "00000000-0000-4000-8000-00000000000a";
    let sent = client
        .post(
            &routes::thread_messages(&thread.id),
            &json!({ "text": "Remember the word cobalt.", "messageId": uuid }),
        )
        .unwrap();
    assert_eq!(sent.status, 201, "{}", sent.body);
    let log = engine.fake_claude_log();
    first_process_received(&log);
    claude_control(
        &log,
        "test/emit",
        json!({ "message": { "type": "user", "isReplay": true, "uuid": uuid } }),
    );
    claude_control(
        &log,
        "test/emit",
        json!({ "message": { "type": "result", "subtype": "success", "is_error": false,
                             "result": "Done", "user_message_uuids": [uuid] } }),
    );
    wait_until("finished the Claude turn", || {
        turns_completed(&client, &thread) == 1
    });

    let to_codex = hand_off(&client, &thread, "codex");
    assert_eq!(to_codex.status, 200, "{}", to_codex.body);
    let started = engine.fake_codex_held("turn/start", 1);
    let input = started[0]["params"]["input"].to_string();
    assert!(input.contains("Remember the word cobalt."), "{input}");
    assert!(input.contains("moves to you from claude"), "{input}");
    engine.start_turn();
    engine.fake_codex_request(codex_control::complete("thread-A", "turn-1", "completed"));
    wait_until("finished the Codex turn", || {
        turns_completed(&client, &thread) == 2
    });

    let to_claude = hand_off(&client, &thread, "claude");
    assert_eq!(to_claude.status, 200, "{}", to_claude.body);
    wait_until("started Claude again", || {
        claude_sessions(&engine).len() == 2
    });
    let sessions = claude_sessions(&engine);
    let first = value_after(&sessions[0], "--session-id").expect("a new first session");
    let second = value_after(&sessions[1], "--session-id").expect("a new second session");
    assert_ne!(first, second);
    assert_eq!(value_after(&sessions[1], "--resume"), None);
}

#[test]
fn a_context_limit_stays_behind_when_another_agent_takes_the_thread() {
    let home = tempfile::tempdir().unwrap();
    let engine = RunningEngine::start_with_answering_claude(home.path());
    let client = engine.client();
    let thread = engine.create_thread_of(Provider::Codex);
    post(&client, &thread, "Look around.");
    engine.start_turn();
    let usage = json!({ "cachedInputTokens": 0, "inputTokens": 10, "outputTokens": 1,
                        "reasoningOutputTokens": 0, "totalTokens": 11 });
    engine.fake_codex_request(codex_control::emit(
        "thread/tokenUsage/updated",
        json!({ "threadId": "thread-A", "turnId": "turn-1",
                "tokenUsage": { "last": usage, "total": usage, "modelContextWindow": 200_000 } }),
    ));
    engine.fake_codex_request(codex_control::complete("thread-A", "turn-1", "completed"));
    wait_until("ended the turn", || turns_completed(&client, &thread) == 1);
    let limited = client
        .put(
            &routes::thread_settings(&thread.id),
            &json!({ "model": null, "permission": "askMe", "planMode": false,
                     "contextLimitTokens": 100_000 }),
        )
        .unwrap();
    assert_eq!(limited.status, 200, "{}", limited.body);

    let moved = hand_off(&client, &thread, "claude");

    assert_eq!(moved.status, 200, "{}", moved.body);
    let moved = details(&client, &thread);
    assert_eq!(moved.thread.provider, Provider::Claude);
    assert_eq!(moved.settings.context_limit_tokens, None);
    let moved_with: Vec<_> = events(&client, &thread)
        .into_iter()
        .filter_map(|event| match event {
            ThreadEventBody::SettingsChanged { settings } => Some(settings.context_limit_tokens),
            _ => None,
        })
        .collect();
    assert_eq!(moved_with, [ContextLimit::new(100_000), None]);
}

fn restart_with_saved(home: &std::path::Path, thread: &Thread, column: &str) -> RunningEngine {
    let db = rusqlite::Connection::open(home.join("kratos.db")).unwrap();
    let changed = db
        .execute(
            &format!("UPDATE threads SET {column} WHERE id = ?1"),
            [thread.id.as_str()],
        )
        .unwrap();
    assert_eq!(changed, 1);
    drop(db);
    RunningEngine::start_with_answering_claude(home)
}

#[test]
fn a_context_limit_saved_for_claude_does_not_stop_a_move_to_codex() {
    let home = tempfile::tempdir().unwrap();
    let engine = RunningEngine::start_with_answering_claude(home.path());
    let thread = engine.create_thread_of(Provider::Claude);
    drop(engine);
    let engine = restart_with_saved(home.path(), &thread, "context_limit_tokens = 150000");
    let client = engine.client();
    assert_eq!(
        details(&client, &thread).settings.context_limit_tokens,
        ContextLimit::new(150_000)
    );

    let moved = hand_off(&client, &thread, "codex");

    assert_eq!(moved.status, 200, "{}", moved.body);
    let moved = details(&client, &thread);
    assert_eq!(moved.thread.provider, Provider::Codex);
    assert_eq!(moved.settings.context_limit_tokens, None);
}

#[test]
fn a_setting_the_new_provider_cannot_use_refuses_the_move_and_leaves_the_thread_alone() {
    let home = tempfile::tempdir().unwrap();
    let engine = RunningEngine::start_with_answering_claude(home.path());
    let thread = engine.create_thread_of(Provider::Codex);
    drop(engine);
    let engine = restart_with_saved(home.path(), &thread, "report_format = '{}'");
    let client = engine.client();

    let refused = hand_off(&client, &thread, "claude");

    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(
        refused.body["error"]
            .as_str()
            .unwrap()
            .contains("reportFormat"),
        "{}",
        refused.body
    );
    assert_eq!(details(&client, &thread).thread.provider, Provider::Codex);
    assert!(
        !events(&client, &thread)
            .iter()
            .any(|event| matches!(event, ThreadEventBody::HandedOff { .. }))
    );
}

#[test]
fn a_handoff_lists_hundreds_of_files_a_turn_made_without_its_edit_tools() {
    let root = TempDir::new().unwrap();
    let repository = new_repository(&root);
    let engine = RunningEngine::start_with_answering_claude(&root.path().join("kratos"));
    let workspace = workspace_at(&engine, &repository);
    let client = engine.client();
    let thread = create(&client, &workspace, "codegen", PlaceRequest::default());
    post(&client, &thread, "Generate the bindings.");
    engine.start_turn();
    wait_until("ran the turn", || {
        details(&client, &thread).running_turn.is_some()
    });
    let generated = repository.join("generated");
    std::fs::create_dir(&generated).unwrap();
    let long_name = "binding_for_a_type_with_a_long_descriptive_name".repeat(2);
    for index in 0..400 {
        std::fs::write(generated.join(format!("{long_name}_{index}.rs")), "x\n").unwrap();
    }
    engine.fake_codex_request(codex_control::complete("thread-A", "turn-1", "completed"));
    wait_until("ended the turn", || {
        details(&client, &thread).running_turn.is_none()
    });

    let moved = hand_off(&client, &thread, "claude");

    assert_eq!(moved.status, 200, "{}", moved.body);
    let text = sent_text(&first_process_received(&engine.fake_claude_log()));
    assert!(text.contains(&format!("{long_name}_0.rs +1 -0")), "{text}");
    assert!(text.contains("of 400 files the agents changed"), "{text}");
}

#[test]
fn a_chat_moves_to_antigravity_with_its_summary_and_kratos_tools_and_back_to_claude() {
    let home = tempfile::tempdir().unwrap();
    let engine = RunningEngine::start_with_answering_claude(home.path());
    let client = engine.client();
    let thread = engine.create_thread_of(Provider::Codex);
    post(&client, &thread, "Fix the parser.");
    engine.start_turn();
    engine.fake_codex_request(codex_control::complete("thread-A", "turn-1", "completed"));
    wait_until("ended Codex's turn", || {
        turns_completed(&client, &thread) == 1
    });

    let moved = client
        .post(
            &routes::thread_handoff(&thread.id),
            &json!({ "provider": "antigravity", "model": "gemini-4-neon", "effort": "high",
                     "input": [{ "type": "text", "text": "Look again." }] }),
        )
        .unwrap();
    assert_eq!(moved.status, 200, "{}", moved.body);
    wait_until("ended Antigravity's turn", || {
        turns_completed(&client, &thread) == 2
    });

    let log = std::fs::read_to_string(engine.fake_acp_log()).unwrap();
    let sent = |method: &str| {
        log.lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .find(|request| request["method"] == method)
            .unwrap()
    };
    let server = &sent("session/new")["params"]["mcpServers"][0];
    assert_eq!(server["name"], "kratos");
    assert!(
        server["env"]
            .as_array()
            .unwrap()
            .iter()
            .any(|variable| { variable["value"].as_str() == Some(thread.id.as_str()) })
    );
    let prompt = sent("session/prompt")["params"]["prompt"].to_string();
    assert!(prompt.contains("Fix the parser."), "{prompt}");
    assert!(prompt.contains("Look again."), "{prompt}");

    let back = hand_off(&client, &thread, "claude");
    assert_eq!(back.status, 200, "{}", back.body);
    assert_eq!(details(&client, &thread).thread.provider, Provider::Claude);
}

#[test]
fn a_crew_role_cannot_be_handed_off_to_antigravity() {
    let home = TempDir::new().unwrap();
    let (workspace_id, thread_id) = {
        let mut store = kratos_store::Store::open(home.path()).unwrap();
        let workspace = store
            .create_workspace(&kratos_protocol::CreateWorkspace {
                name: RequiredText::new("kratos").unwrap(),
                path: RequiredText::new(&home.path().to_string_lossy()).unwrap(),
            })
            .unwrap();
        let thread = store
            .create_thread(
                &kratos_protocol::CreateThread {
                    workspace_id: workspace.id.clone(),
                    title: RequiredText::new("Crew handoff (builder)").unwrap(),
                    provider: Provider::Claude,
                    settings: None,
                    place: None,
                },
                &kratos_store::NewPlace::ProjectFolder {
                    folder: home.path().to_string_lossy().into_owned(),
                },
            )
            .unwrap();
        let run_id = kratos_protocol::crews::CrewRunId::new("run-1".into());
        store
            .create_crew_run(&kratos_store::NewCrewRun {
                id: run_id.clone(),
                workspace_id: workspace.id.clone(),
                title: "Crew handoff".into(),
                prompt: "Do work".into(),
                crew_branch: "crew/run-1".into(),
                base_commit: "0000000000000000000000000000000000000000".into(),
                run_dir: home.path().to_string_lossy().into_owned(),
                run: kratos_protocol::crews::CrewRun::start(
                    kratos_protocol::crews::CrewMembers::OrchestratorBuilderAndReviewer,
                    std::num::NonZeroU8::MIN,
                ),
            })
            .unwrap();
        store
            .add_crew_member(
                &run_id,
                &kratos_store::NewCrewMember {
                    slot_id: kratos_protocol::crews::RosterSlotId::new("builder-1".into()),
                    role: kratos_protocol::crews::CrewRole::Builder,
                    thread_id: thread.id.clone(),
                },
            )
            .unwrap();
        (workspace.id, thread.id)
    };
    let _ = workspace_id;
    let engine = RunningEngine::start_with_answering_claude(home.path());
    let client = engine.client();
    let thread: Thread = client
        .get(&routes::thread(&thread_id))
        .unwrap()
        .parse::<ThreadDetails>()
        .unwrap()
        .thread;

    let moved = client
        .post(
            &routes::thread_handoff(&thread.id),
            &json!({ "provider": "antigravity", "model": "gemini-4-neon" }),
        )
        .unwrap();
    let next_turn = client
        .post(
            &routes::thread_messages(&thread.id),
            &json!({ "input": [{ "type": "text", "text": "Continue" }] }),
        )
        .unwrap();
    assert_ne!(
        moved.status,
        200,
        "crew handoff to antigravity succeeded with {} (provider now {:?}), then next turn failed with {} {}",
        moved.status,
        details(&client, &thread).thread.provider,
        next_turn.status,
        next_turn.body,
    );
}
