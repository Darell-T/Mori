use super::*;
use crate::handoff::{claude_sessions, turns_completed, value_after, wait_until};
use crate::side_chats::opened;
use kratos_protocol::{CodeWriter, HelperModels, SetCodeWriter};

fn set_writer(client: &Client, code_writer: CodeWriter) -> HelperModels {
    let reply = client
        .put(routes::HELPER_CODE_WRITER, &SetCodeWriter { code_writer })
        .unwrap();
    assert_eq!(reply.status, 200, "{}", reply.body);
    let models: HelperModels = reply.parse().unwrap();
    assert_eq!(models.code_writer, code_writer);
    models
}

#[test]
fn code_writer_api_validates_and_persists_without_changing_the_models() {
    let root = TempDir::new().unwrap();
    let engine = RunningEngine::start(root.path());
    let client = engine.client();
    let get = |client: &Client| {
        let reply = client.get("/api/helper-models").unwrap();
        assert_eq!(reply.status, 200);
        reply.parse::<HelperModels>().unwrap()
    };
    assert_eq!(routes::HELPER_CODE_WRITER, "/api/helper-models/code-writer");
    assert_eq!(get(&client), HelperModels::default());
    let mut expected: HelperModels = client
        .put(
            routes::HELPER_MODELS,
            &json!({
                "kind": "builder", "model": {"use": "chosen", "provider": "claude"}
            }),
        )
        .unwrap()
        .parse()
        .unwrap();
    expected.code_writer = CodeWriter::Builders;
    assert_eq!(set_writer(&client, CodeWriter::Builders), expected);
    for bad in [
        json!({"codeWriter":"unknown"}),
        json!({"codeWriter":"leadDecides","extra":1}),
        json!({}),
    ] {
        assert_eq!(
            client.put(routes::HELPER_CODE_WRITER, &bad).unwrap().status,
            400
        );
    }
    assert_eq!(get(&client), expected);
    drop(engine);
    let reopened = RunningEngine::start(root.path());
    assert_eq!(get(&reopened.client()), expected);
}

fn complete_claude(engine: &RunningEngine, thread: &Thread) -> Vec<String> {
    let log = engine.fake_claude_log();
    let frames = first_process_received(&log);
    let user = frames.iter().find(|frame| frame["type"] == "user").unwrap();
    let uuid = &user["uuid"];
    let args = claude_sessions(engine).remove(0);
    let session = value_after(&args, "--session-id").unwrap().parse().unwrap();
    let path = kratos_claude_client::transcript_path(engine.home(), engine.home(), session);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("{user}\n")).unwrap();
    claude_control(
        &log,
        "test/emit",
        json!({"message": {"type":"user","isReplay":true,"uuid":uuid}}),
    );
    claude_control(
        &log,
        "test/emit",
        json!({"message": {
            "type":"result","subtype":"success","is_error":false,"result":"Done","user_message_uuids":[uuid]
        }}),
    );
    wait_until("finished Claude turn", || {
        turns_completed(&engine.client(), thread) == 1
    });
    args
}

fn check_claude_reopened(engine: &RunningEngine, first: &[String], writer: CodeWriter) {
    wait_until("reopened Claude", || claude_sessions(engine).len() == 2);
    let second = &claude_sessions(engine)[1];
    assert_eq!(
        value_after(second, "--resume"),
        value_after(first, "--session-id")
    );
    assert!(
        value_after(second, "--append-system-prompt")
            .unwrap()
            .contains(writer.lead_line())
    );
}

#[test]
fn claude_reopens_the_cached_lead_with_the_new_writer() {
    let root = TempDir::new().unwrap();
    let engine = RunningEngine::start_with_answering_claude(root.path());
    let client = engine.client();
    let lead = engine.create_thread_of(Provider::Claude);
    post(&client, &lead, "first");
    let args = complete_claude(&engine, &lead);
    assert!(
        value_after(&args, "--append-system-prompt")
            .unwrap()
            .contains(CodeWriter::LeadDecides.lead_line())
    );
    set_writer(&client, CodeWriter::Builders);
    post(&client, &lead, "second");
    check_claude_reopened(&engine, &args, CodeWriter::Builders);
}

#[test]
fn claude_helpers_never_receive_a_lead_prompt() {
    for kind in HelperKind::STARTED_BY_AGENTS {
        let chat = chat(yolo(), PlaceRequest::ProjectFolder);
        chat.start(kind, FINISHES);
        first_process_received(&chat.engine.fake_claude_log());
        let args = &claude_sessions(&chat.engine)[0];
        assert_eq!(
            value_after(args, "--append-system-prompt"),
            None,
            "{kind:?}"
        );
    }
}

fn promote(client: &Client, side: &Thread) {
    let reply = client
        .post(&routes::thread_promote(&side.id), &json!({}))
        .unwrap();
    assert_eq!(reply.status, 200, "{}", reply.body);
}

#[test]
fn claude_side_chat_only_gets_lead_instructions_after_promotion() {
    let root = TempDir::new().unwrap();
    let engine = RunningEngine::start_with_answering_claude(root.path());
    let client = engine.client();
    let parent = engine.create_thread_of(Provider::Claude);
    let side = opened(&client, &parent).thread;
    let args = complete_claude(&engine, &side);
    assert_eq!(value_after(&args, "--append-system-prompt"), None);
    promote(&client, &side);
    post(&client, &side, "continue");
    check_claude_reopened(&engine, &args, CodeWriter::LeadDecides);
}

#[test]
fn codex_sends_the_current_writer_on_start_resume_and_access_fork() {
    let root = TempDir::new().unwrap();
    let engine = RunningEngine::start(root.path());
    let client = engine.client();
    let lead = engine.create_thread_of(Provider::Codex);
    let run = |turn: &str, count| {
        post(&client, &lead, turn);
        engine.start_turn_named(turn);
        wait_for_turn(&client, &lead, true);
        engine.fake_codex_request(codex_control::complete("thread-A", turn, "completed"));
        wait_until("finished Codex turn", || {
            turns_completed(&client, &lead) == count
        });
    };
    run("turn-1", 1);
    set_writer(&client, CodeWriter::Builders);
    run("turn-2", 2);
    set_writer(&client, CodeWriter::LeadDecides);
    let settings = ThreadSettings {
        plan_mode: true,
        ..ThreadSettings::default()
    };
    assert_eq!(
        client
            .put(&routes::thread_settings(&lead.id), &settings)
            .unwrap()
            .status,
        200
    );
    post(&client, &lead, "third");
    engine.fake_codex_held("turn/start", 3);
    let requests = engine.fake_codex_thread_requests();
    let opens: Vec<_> = requests
        .iter()
        .filter(|req| req["method"] != "thread/unsubscribe")
        .collect();
    assert_eq!(opens.len(), 3, "{requests:?}");
    for (request, (method, writer)) in opens.iter().zip([
        ("thread/start", CodeWriter::LeadDecides),
        ("thread/resume", CodeWriter::Builders),
        ("thread/fork", CodeWriter::LeadDecides),
    ]) {
        assert_eq!(request["method"], method);
        assert!(
            request["params"]["developerInstructions"]
                .as_str()
                .unwrap()
                .contains(writer.lead_line())
        );
    }
}

#[test]
fn codex_finishes_a_busy_turn_then_reloads_for_queued_work() {
    let root = TempDir::new().unwrap();
    let engine = RunningEngine::start(root.path());
    let client = engine.client();
    let lead = engine.create_thread_of(Provider::Codex);
    post(&client, &lead, "busy");
    engine.start_turn();
    wait_for_turn(&client, &lead, true);
    set_writer(&client, CodeWriter::Builders);
    post(&client, &lead, "queued");
    assert_eq!(engine.fake_codex_thread_requests().len(), 1);
    engine.fake_codex_request(codex_control::complete("thread-A", "turn-1", "completed"));
    engine.fake_codex_held("turn/start", 2);
    let requests = engine.fake_codex_thread_requests();
    assert_eq!(requests[1]["method"], "thread/unsubscribe");
    assert_eq!(requests[2]["method"], "thread/resume");
    assert!(
        requests[2]["params"]["developerInstructions"]
            .as_str()
            .unwrap()
            .contains(CodeWriter::Builders.lead_line())
    );
}

#[test]
fn invalid_codex_config_pauses_before_attach_and_recovers_after_correction() {
    let root = TempDir::new().unwrap();
    let engine = RunningEngine::start(root.path());
    let client = engine.client();
    let lead = engine.create_thread_of(Provider::Codex);
    let home = root.path().join("codex-home");
    fs::create_dir_all(&home).unwrap();
    let config = home.join("config.toml");
    fs::write(&config, "developer_instructions = [").unwrap();
    post(&client, &lead, "first");
    wait_until("paused on invalid TOML", || {
        thread_details(&client, &lead).paused.is_some()
    });
    let paused = thread_details(&client, &lead).paused.unwrap();
    assert!(format!("{paused:?}").contains("config.toml"));
    assert!(engine.fake_codex_thread_requests().is_empty());
    assert_eq!(
        fs::read_to_string(&config).unwrap(),
        "developer_instructions = ["
    );
    fs::write(config, "developer_instructions = 'keep this'").unwrap();
    assert_eq!(
        client
            .post(&routes::thread_resume(&lead.id), &json!({}))
            .unwrap()
            .status,
        200
    );
    engine.fake_codex_held("turn/start", 1);
    let opened = &engine.fake_codex_thread_requests()[0];
    assert_eq!(opened["method"], "thread/start");
    assert!(
        opened["params"]["developerInstructions"]
            .as_str()
            .unwrap()
            .starts_with("keep this\n\nYou lead")
    );
}

#[test]
fn codex_helpers_and_side_chats_get_no_developer_instructions() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    let config = chat.engine.home().join("codex-home");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        "developer_instructions = 'private'",
    )
    .unwrap();
    start_on_codex(&chat);
    let lead = chat.engine.create_thread_of(Provider::Codex);
    opened(&chat.client, &lead);
    chat.engine.fake_codex_held("turn/start", 2);
    let requests = chat.engine.fake_codex_thread_requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    for request in requests {
        assert_eq!(request["method"], "thread/start");
        assert!(request["params"]["developerInstructions"].is_null());
    }
}

fn acp_prompts(engine: &RunningEngine) -> Vec<Value> {
    fs::read_to_string(engine.fake_acp_log())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|frame| frame["method"] == "session/prompt")
        .map(|frame| frame["params"]["prompt"].clone())
        .collect()
}

#[test]
fn antigravity_helpers_and_side_chats_only_get_lead_instructions_after_promotion() {
    let chat = chat(yolo(), PlaceRequest::ProjectFolder);
    chat.use_sonnet_low_for(HelperKind::Reader);
    chat.start(HelperKind::Reader, FINISHES);
    chat.wait_for_reports(1);
    let parent = chat.engine.create_thread_of(Provider::Antigravity);
    let side = opened(&chat.client, &parent).thread;
    wait_until("answered side chat", || {
        turns_completed(&chat.client, &side) == 1
    });
    promote(&chat.client, &side);
    post(&chat.client, &side, "continue");
    wait_until("answered promoted chat", || {
        turns_completed(&chat.client, &side) == 2
    });
    let prompts = acp_prompts(&chat.engine);
    assert_eq!(prompts.len(), 3);
    assert_eq!(prompts[0].as_array().unwrap().len(), 2);
    assert!(
        prompts[0][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("[Message from Kratos thread ")
    );
    assert!(
        prompts[0][1]["text"]
            .as_str()
            .unwrap()
            .starts_with("[You are a Mori reader.")
    );
    assert_eq!(prompts[1].as_array().unwrap().len(), 2);
    assert!(!prompts[1].to_string().contains("[Mori "));
    assert!(
        prompts[2][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("[Mori instructions]\nYou lead")
    );
}
