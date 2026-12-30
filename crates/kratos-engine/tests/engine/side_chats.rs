use fake_agents::codex_control;
use kratos_api_client::{ApiReply, Client};
use kratos_engine::hub::Hub;
use kratos_engine::store_thread;
use kratos_protocol::{
    AgentItem, CreateThread, CreateWorkspace, Message, MessageId, MessageInput, MessageOrigin,
    MessageStatus, PlaceRequest, Provider, RequiredText, Thread, ThreadDetails, ThreadEvent,
    ThreadEventBody, ThreadId, ThreadSettings, TurnId, routes,
};
use kratos_store::{NewPlace, NewThread, QueuePlace, Store, ThreadWrite};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::claude_threads::{claude_control, first_process_received, process, received_by};
use super::handoff::{turns_completed, wait_until};
use super::mcp::Mcp;
use super::running_engine::{RunningEngine, post, thread_details, wait_for_turn};
use super::thread_places::{create, new_repository, place_of, workspace_at};

const TASK: &str = "Fix the parser. Keep the public API.";
const ASIDE: &str = "Why does it keep the old API?";
const REPLY: &str = "Two callers still use it.";
const CLOSING: &str = "Treat the preceding history as context only. While this is a side chat, \
    stay read-only. Change no files, run no mutating commands, start no helpers, present no plan \
    and use no question tools. Answer the user's next message directly in plain text.";

fn ask_aside(client: &Client, parent: &Thread) -> ApiReply {
    client
        .post(
            &routes::thread_side_chats(&parent.id),
            &json!({ "title": "Old API", "input": [{ "type": "text", "text": ASIDE }] }),
        )
        .unwrap()
}

pub(super) fn opened(client: &Client, parent: &Thread) -> ThreadDetails {
    let reply = ask_aside(client, parent);
    assert_eq!(reply.status, 200, "{}", reply.body);
    reply.parse().unwrap()
}

fn events(client: &Client, id: &ThreadId) -> Vec<ThreadEventBody> {
    client
        .get(&format!("/api/threads/{id}/events"))
        .unwrap()
        .parse::<Vec<ThreadEvent>>()
        .unwrap()
        .into_iter()
        .map(|event| event.event)
        .collect()
}

fn fork_frame(parent: &Thread) -> String {
    format!(
        "[Mori side chat forked from thread {}. Treat parent history as context only. While this \
         is a side chat, stay read-only. Change no files, run no mutating commands, start no \
         helpers, present no plan and use no question tools. Answer the user's next message \
         directly in plain text.]",
        parent.id
    )
}

fn opened_with_a_file(client: &Client, parent: &Thread) -> ThreadDetails {
    let input = json!([
        { "type": "text", "text": ASIDE },
        { "type": "file", "path": "C:/notes/api.md" },
    ]);
    let reply = client
        .post(
            &routes::thread_side_chats(&parent.id),
            &json!({ "title": "Old API", "input": input }),
        )
        .unwrap();
    assert_eq!(reply.status, 200, "{}", reply.body);
    reply.parse().unwrap()
}

fn first_input(client: &Client, id: &ThreadId) -> Vec<MessageInput> {
    events(client, id)
        .into_iter()
        .find_map(|event| match event {
            ThreadEventBody::MessageQueued { input, .. } => Some(input),
            _ => None,
        })
        .expect("a message was queued")
}

fn context_of_a_file_question(client: &Client, side_chat: &ThreadDetails) -> String {
    let input = first_input(client, &side_chat.thread.id);
    let [
        MessageInput::Text { text: context },
        MessageInput::Text { text: asked },
        MessageInput::File { path },
    ] = input.as_slice()
    else {
        panic!("one hidden part, then the user's own parts, not {input:?}");
    };
    assert_eq!(asked.as_str(), ASIDE);
    assert_eq!(path.as_str(), "C:/notes/api.md");
    context.as_str().to_owned()
}

fn bring_back(client: &Client, side_chat: &Thread) -> ApiReply {
    client
        .post(&routes::thread_bring_into_main(&side_chat.id), &json!({}))
        .unwrap()
}

fn is_archived(client: &Client, thread: &Thread) -> bool {
    thread_details(client, thread).archived_at.is_some()
}

fn text_of(message: &Message) -> String {
    let [MessageInput::Text { text }] = message.input.as_slice() else {
        panic!("one text, not {:?}", message.input);
    };
    text.as_str().to_owned()
}

fn allow_changes(client: &Client, side_chat: &ThreadDetails) -> ApiReply {
    let settings = ThreadSettings {
        plan_mode: false,
        ..side_chat.settings.clone()
    };
    client
        .put(&routes::thread_settings(&side_chat.thread.id), &settings)
        .unwrap()
}

fn working_parent(root: &TempDir, place: PlaceRequest) -> (RunningEngine, Client, Thread) {
    let repository = new_repository(root);
    let engine = RunningEngine::start(&root.path().join("kratos"));
    let workspace = workspace_at(&engine, &repository);
    let client = engine.client();
    let parent = create(&client, &workspace, "parser", place);
    post(&client, &parent, TASK);
    engine.start_turn();
    wait_for_turn(&client, &parent, true);
    (engine, client, parent)
}

#[test]
fn a_side_chat_starts_with_the_parents_handoff_packet() {
    let root = TempDir::new().unwrap();
    let (_engine, client, parent) = working_parent(&root, PlaceRequest::NewWorktree);
    let side_chat = opened(&client, &parent);

    assert_eq!(side_chat.side_chat_of.as_ref(), Some(&parent.id));
    assert_eq!(side_chat.thread.provider, parent.provider);
    assert_eq!(side_chat.place, place_of(&client, &parent));
    let first = events(&client, &side_chat.thread.id)
        .into_iter()
        .find_map(|event| match event {
            ThreadEventBody::MessageQueued { input, origin, .. } => Some((input, origin)),
            _ => None,
        })
        .expect("the side chat got a message");
    assert_eq!(
        first.1,
        MessageOrigin::SideChat {
            parent: parent.id.clone()
        }
    );
    let [
        MessageInput::Text { text: packet },
        MessageInput::Text { text: asked },
    ] = first.0.as_slice()
    else {
        panic!("a packet and a question, not {:?}", first.0);
    };
    assert!(packet.as_str().contains(TASK), "{packet:?}");
    assert!(packet.as_str().contains(parent.id.as_str()), "{packet:?}");
    assert!(packet.as_str().contains("change nothing"), "{packet:?}");
    assert_eq!(asked.as_str(), ASIDE);
}

#[test]
fn a_side_chat_never_interrupts_the_parent() {
    let root = TempDir::new().unwrap();
    let (_engine, client, parent) = working_parent(&root, PlaceRequest::default());
    let before = (
        thread_details(&client, &parent),
        events(&client, &parent.id),
    );
    opened(&client, &parent);
    let after = (
        thread_details(&client, &parent),
        events(&client, &parent.id),
    );
    assert_eq!(after, before);
    assert!(after.0.running_turn.is_some());
}

#[test]
fn a_side_chat_starts_in_plan_mode() {
    let root = TempDir::new().unwrap();
    let (_engine, client, parent) = working_parent(&root, PlaceRequest::default());
    assert!(!thread_details(&client, &parent).settings.plan_mode);
    let side_chat = opened(&client, &parent);
    assert!(side_chat.settings.plan_mode);

    let refused = allow_changes(&client, &side_chat);
    assert_eq!(refused.status, 409, "{}", refused.body);
    let still = thread_details(&client, &side_chat.thread);
    assert!(still.settings.plan_mode, "it never leaves Plan mode");
}

#[test]
fn promote_turns_a_side_chat_into_a_normal_thread() {
    let root = TempDir::new().unwrap();
    let (_engine, client, parent) = working_parent(&root, PlaceRequest::default());
    let side_chat = opened(&client, &parent);
    let promoted = client
        .post(&routes::thread_promote(&side_chat.thread.id), &json!({}))
        .unwrap();
    assert_eq!(promoted.status, 200, "{}", promoted.body);
    let promoted: ThreadDetails = promoted.parse().unwrap();
    assert_eq!(promoted.side_chat_of, None);
    assert!(!promoted.settings.plan_mode);
    let allowed = allow_changes(&client, &promoted);
    assert_eq!(allowed.status, 200, "{}", allowed.body);
}

#[test]
fn a_side_chat_needs_a_question() {
    let root = TempDir::new().unwrap();
    let (_engine, client, parent) = working_parent(&root, PlaceRequest::default());
    let refused = client
        .post(
            &routes::thread_side_chats(&parent.id),
            &json!({ "title": "Nothing", "input": [] }),
        )
        .unwrap();
    assert_eq!(refused.status, 400, "{}", refused.body);
}

#[test]
fn promoting_a_normal_thread_is_refused_and_leaves_its_plan_mode_alone() {
    let root = TempDir::new().unwrap();
    let (_engine, client, parent) = working_parent(&root, PlaceRequest::default());
    let planning = ThreadSettings {
        plan_mode: true,
        ..thread_details(&client, &parent).settings
    };
    let set = client
        .put(&routes::thread_settings(&parent.id), &planning)
        .unwrap();
    assert_eq!(set.status, 200, "{}", set.body);

    let refused = client
        .post(&routes::thread_promote(&parent.id), &json!({}))
        .unwrap();
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(thread_details(&client, &parent).settings.plan_mode);
}

#[test]
fn a_codex_side_chat_forks_the_parents_native_history() {
    let root = TempDir::new().unwrap();
    let repository = new_repository(&root);
    let state = root.path().join("codex-threads.json");
    let saved = json!({ "threads": [{ "id": "thread-A", "cwd": repository, "model": "fake-model",
        "status": { "type": "idle" }, "turns": [], "ephemeral": false, "cliVersion": "0.0.0-fake",
        "createdAt": 0, "updatedAt": 0, "modelProvider": "fake", "preview": "", "projectId": null, "sessionId": "thread-A", "source": "appServer" }] });
    std::fs::write(&state, saved.to_string()).unwrap();
    let home = root.path().join("kratos");
    let engine = RunningEngine::start_with_saved_codex_threads(&home, &state);
    let workspace = workspace_at(&engine, &repository);
    let client = engine.client();
    let parent = create(&client, &workspace, "parser", PlaceRequest::default());
    post(&client, &parent, TASK);
    engine.start_turn();
    wait_for_turn(&client, &parent, true);
    let before = events(&client, &parent.id);

    let side_chat = opened_with_a_file(&client, &parent);

    assert_eq!(
        context_of_a_file_question(&client, &side_chat),
        fork_frame(&parent)
    );
    let turns = engine.fake_codex_held("turn/start", 2);
    let aside = turns
        .iter()
        .map(|turn| &turn["params"])
        .find(|params| params["threadId"] == "thread-B")
        .expect("the first turn runs in the forked thread");
    let sent: Vec<&str> = aside["input"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part["text"].as_str().unwrap())
        .collect();
    assert_eq!(
        sent,
        [
            fork_frame(&parent).as_str(),
            ASIDE,
            "Attached file: C:/notes/api.md"
        ]
    );
    let requests = engine.fake_codex_thread_requests();
    let forks: Vec<&Value> = requests
        .iter()
        .filter(|request| request["method"] == "thread/fork")
        .map(|request| &request["params"])
        .collect();
    let [fork] = forks.as_slice() else {
        panic!("one fork, not {forks:?}");
    };
    assert_eq!(fork["threadId"], "thread-A");
    assert_eq!(fork["excludeTurns"], false);
    assert_eq!(fork["ephemeral"], false);
    assert_eq!(fork["developerInstructions"], Value::Null);
    let resumed = requests
        .iter()
        .find(|request| request["method"] == "thread/resume")
        .expect("the side chat resumes its fork");
    assert_eq!(resumed["params"]["threadId"], "thread-B");
    assert_eq!(fork["permissions"], resumed["params"]["permissions"]);
    let started = requests
        .iter()
        .find(|request| request["method"] == "thread/start")
        .expect("the parent started");
    assert_ne!(fork["permissions"], started["params"]["permissions"]);
    assert_eq!(events(&client, &parent.id), before);
    assert!(thread_details(&client, &parent).running_turn.is_some());
}

#[test]
fn a_claude_side_chat_forks_the_parents_saved_session() {
    let home = TempDir::new().unwrap();
    let engine = RunningEngine::start_with_answering_claude(home.path());
    let client = engine.client();
    let log = engine.fake_claude_log();
    let parent = engine.create_thread_of(Provider::Claude);
    let sent = post(&client, &parent, TASK);
    first_process_received(&log);
    let session = process(&log, 0)["arguments"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|argument| {
            argument
                .as_str()?
                .strip_prefix("--session-id=")?
                .parse()
                .ok()
        })
        .expect("the parent starts a new session");
    let transcript = kratos_claude_client::transcript_path(home.path(), home.path(), session);
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    std::fs::write(&transcript, "{}\n").unwrap();
    claude_control(
        &log,
        "test/emit",
        json!({ "message": { "type": "user", "isReplay": true, "uuid": sent.id } }),
    );
    wait_for_turn(&client, &parent, true);

    let side_chat = opened_with_a_file(&client, &parent);

    let frame = fork_frame(&parent);
    assert_eq!(context_of_a_file_question(&client, &side_chat), frame);
    let forked = process(&log, 1);
    let arguments: Vec<&str> = forked["arguments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|argument| argument.as_str().unwrap())
        .collect();
    assert!(arguments.contains(&format!("--resume={session}").as_str()));
    assert!(arguments.contains(&"--fork-session"));
    let own_session = arguments
        .iter()
        .find_map(|argument| argument.strip_prefix("--session-id="))
        .expect("the fork has its own session");
    assert_ne!(own_session, session.to_string());
    assert!(
        !arguments
            .iter()
            .any(|argument| argument.starts_with("--append-system-prompt")),
        "{arguments:?}"
    );
    let received = received_by(&forked);
    let user = received
        .iter()
        .find(|message| message["type"] == "user")
        .expect("the side chat got its question");
    let sent: Vec<&str> = user["message"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part["text"].as_str().unwrap())
        .collect();
    assert_eq!(
        sent,
        [frame.as_str(), ASIDE, "Attached file: C:/notes/api.md"]
    );
    assert!(thread_details(&client, &parent).running_turn.is_some());
}

#[test]
fn a_parent_without_native_history_hands_its_side_chat_a_packet() {
    for provider in [Provider::Codex, Provider::Claude, Provider::Antigravity] {
        let home = TempDir::new().unwrap();
        let engine = RunningEngine::start(home.path());
        let client = engine.client();
        let parent = engine.create_thread_of(provider);
        let side_chat = opened_with_a_file(&client, &parent);
        let packet = context_of_a_file_question(&client, &side_chat);
        assert!(packet.contains(CLOSING), "{provider:?}: {packet}");
        assert!(
            packet.contains(parent.id.as_str()),
            "{provider:?}: {packet}"
        );
        assert!(!packet.contains("forked from"), "{provider:?}: {packet}");
    }
}

#[test]
fn an_antigravity_side_chat_gets_a_packet_even_after_the_parent_worked() {
    let home = TempDir::new().unwrap();
    let engine = RunningEngine::start(home.path());
    let client = engine.client();
    let parent = engine.create_thread_of(Provider::Antigravity);
    post(&client, &parent, "2");
    wait_until("ended the turn", || turns_completed(&client, &parent) == 1);

    let side_chat = opened_with_a_file(&client, &parent);

    let packet = context_of_a_file_question(&client, &side_chat);
    assert!(packet.contains("word word"), "{packet}");
    assert!(packet.contains(CLOSING), "{packet}");
}

#[test]
fn an_idle_main_chat_takes_the_side_chat_back_and_can_still_read_it() {
    let home = TempDir::new().unwrap();
    let engine = RunningEngine::start(home.path());
    let client = engine.client();
    let parent = engine.create_thread_of(Provider::Antigravity);
    let side_chat = opened(&client, &parent).thread;
    wait_until("answered", || turns_completed(&client, &side_chat) == 1);

    let brought = bring_back(&client, &side_chat);

    assert_eq!(brought.status, 200, "{}", brought.body);
    let message: Message = brought.parse().unwrap();
    assert_eq!(
        message.origin,
        MessageOrigin::FromSideChat {
            side_chat: side_chat.id.clone()
        }
    );
    assert_eq!(
        text_of(&message),
        format!(
            "Question: {ASIDE}\n\nAnswer: word \n\nFull side chat: read_thread({})",
            side_chat.id
        )
    );
    assert!(is_archived(&client, &side_chat));
    assert_eq!(first_input(&client, &parent.id), message.input);
    wait_until("ran the turn", || turns_completed(&client, &parent) == 1);
    let mut mcp = Mcp::start(&engine, &parent);
    let (read, failed) = mcp.tool("read_thread", json!({ "threadId": side_chat.id }));
    assert!(!failed, "{read}");
    assert!(read.to_string().contains(ASIDE), "{read}");

    let again = bring_back(&client, &side_chat);
    assert_eq!(again.status, 409, "{}", again.body);
}

#[test]
fn a_running_side_chat_is_stopped_before_it_goes_back_to_a_busy_main_chat() {
    let home = TempDir::new().unwrap();
    let engine = RunningEngine::start(home.path());
    let client = engine.client();
    let parent = engine.create_thread_of(Provider::Antigravity);
    post(&client, &parent, "wait");
    wait_for_turn(&client, &parent, true);
    let asked = json!({ "title": "Wait", "input": [{ "type": "text", "text": "wait" }] });
    let side_chat: ThreadDetails = client
        .post(&routes::thread_side_chats(&parent.id), &asked)
        .unwrap()
        .parse()
        .unwrap();
    wait_for_turn(&client, &side_chat.thread, true);

    let brought = bring_back(&client, &side_chat.thread);

    assert_eq!(brought.status, 200, "{}", brought.body);
    let text = text_of(&brought.parse().unwrap());
    assert!(text.starts_with("Question: wait"), "{text}");
    assert!(is_archived(&client, &side_chat.thread));
}

#[test]
fn a_main_chat_with_a_full_queue_still_takes_a_long_side_chat_back_cut_short() {
    let root = TempDir::new().unwrap();
    let (engine, client, parent) = working_parent(&root, PlaceRequest::default());
    let path = routes::thread_messages(&parent.id);
    let is_full = (0..20).any(|number| {
        let text = format!("later {number}");
        client.post(&path, &json!({ "text": text })).unwrap().status != 201
    });
    assert!(is_full, "the queue never filled");
    let side_chat = opened(&client, &parent).thread;
    engine.fake_codex_held("turn/start", 2);
    engine.start_turn_named("turn-2");
    wait_for_turn(&client, &side_chat, true);
    let long = format!("{REPLY}{}The end.", " More.".repeat(4_000));
    engine.fake_codex_request(codex_control::emit(
        "item/completed",
        json!({ "threadId": "thread-A", "turnId": "turn-2", "completedAtMs": 0,
                "item": { "type": "agentMessage", "id": "reply", "text": long } }),
    ));
    engine.fake_codex_request(codex_control::complete("thread-A", "turn-2", "completed"));
    wait_for_turn(&client, &side_chat, false);
    assert!(events(&client, &side_chat.id).iter().any(|event| matches!(
        event,
        ThreadEventBody::ItemCompleted { item: AgentItem::Message { text, .. }, .. } if *text == long
    )));

    let brought = bring_back(&client, &side_chat);

    assert_eq!(brought.status, 200, "{}", brought.body);
    let text = text_of(&brought.parse().unwrap());
    assert!(text.starts_with(&format!("Question: {ASIDE}\n\nAnswer: {REPLY}")));
    assert!(text.ends_with(&format!(
        "The end.\n\nFull side chat: read_thread({})",
        side_chat.id
    )));
    assert!(text.len() < 9 * 1024, "{} bytes", text.len());
    assert!(thread_details(&client, &parent).running_turn.is_some());
    assert!(is_archived(&client, &side_chat));
}

#[test]
fn only_a_side_chat_with_something_in_it_can_be_brought_back() {
    let home = TempDir::new().unwrap();
    let (parent, side_chats) = stored_side_chats(home.path(), 1, |_, _| {});
    let [empty] = side_chats.as_slice() else {
        panic!("one side chat, not {side_chats:?}");
    };
    let engine = RunningEngine::start(home.path());
    let client = engine.client();

    let normal = bring_back(&client, &parent);
    let nothing = bring_back(&client, empty);

    assert_eq!(normal.status, 409, "{}", normal.body);
    assert_eq!(normal.body["error"], "This thread is not a side chat.");
    assert_eq!(nothing.status, 409, "{}", nothing.body);
    assert_eq!(
        nothing.body["error"],
        "This side chat has nothing to bring back yet."
    );
    assert!(!is_archived(&client, empty));
    assert_eq!(events(&client, &parent.id), []);
}

fn stored_side_chats(
    home: &std::path::Path,
    count: usize,
    fill: impl Fn(&mut ThreadWrite<'_>, &ThreadId) + Clone + Send + 'static,
) -> (Thread, Vec<Thread>) {
    let mut store = Store::open(home).unwrap();
    let workspace = CreateWorkspace {
        name: RequiredText::new("repo").unwrap(),
        path: RequiredText::new(&home.to_string_lossy()).unwrap(),
    };
    let workspace = store.create_workspace(&workspace).unwrap();
    let request = CreateThread {
        workspace_id: workspace.id,
        title: RequiredText::new("chat").unwrap(),
        provider: Provider::Codex,
        settings: None,
        place: None,
    };
    let place = NewPlace::ProjectFolder {
        folder: workspace.path,
    };
    let parent = store.create_thread(&request, &place).unwrap();
    let side_chats: Vec<Thread> = (0..count)
        .map(|_| {
            store
                .insert_thread(&NewThread::SideChatOf(&parent.id), &request, &place)
                .unwrap()
        })
        .collect();
    let (store_thread, jobs) = store_thread::channel();
    let store_runner = std::thread::spawn(move || jobs.run(store));
    let hub = Hub::new(store_thread);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    for side_chat in &side_chats {
        let (fill, parent) = (fill.clone(), parent.id.clone());
        let filled = hub.write(side_chat.id.clone(), move |write| {
            fill(write, &parent);
            Ok(())
        });
        runtime.block_on(filled).unwrap();
    }
    drop((hub, runtime));
    store_runner.join().unwrap();
    (parent, side_chats)
}

fn asked(
    write: &mut ThreadWrite<'_>,
    texts: &[&str],
    origin: MessageOrigin,
    statuses: &[MessageStatus],
) {
    let id = MessageId::new(texts.join(" "));
    let input = texts
        .iter()
        .map(|text| MessageInput::Text {
            text: RequiredText::new(text).unwrap(),
        })
        .collect();
    write
        .enqueue_message(&id, input, origin, QueuePlace::Back, 10)
        .unwrap();
    for status in statuses {
        write.set_message_status(&id, status.clone()).unwrap();
    }
}

fn accepted() -> MessageStatus {
    MessageStatus::Accepted {
        turn_id: TurnId::new("turn".to_owned()),
    }
}

fn brought_messages(client: &Client, parent: &Thread) -> Vec<MessageId> {
    events(client, &parent.id)
        .into_iter()
        .filter_map(|event| match event {
            ThreadEventBody::MessageQueued {
                message_id,
                origin: MessageOrigin::FromSideChat { .. },
                ..
            } => Some(message_id),
            _ => None,
        })
        .collect()
}

#[test]
fn only_questions_the_side_chat_took_go_back() {
    let home = TempDir::new().unwrap();
    let failed = MessageStatus::Failed {
        error: "refused".to_owned(),
    };
    let sending = MessageStatus::Submitting;
    let (_, side_chats) = stored_side_chats(home.path(), 1, move |write, parent| {
        let parent = parent.clone();
        let opening = MessageOrigin::SideChat { parent };
        let took = [sending.clone(), accepted()];
        asked(
            write,
            &["hidden packet", "opening question"],
            opening,
            &took,
        );
        asked(write, &["plain question"], MessageOrigin::User, &took);
        let retried = [
            sending.clone(),
            failed.clone(),
            MessageStatus::Queued,
            sending.clone(),
            accepted(),
        ];
        asked(write, &["retried question"], MessageOrigin::User, &retried);
        let cancelled = [MessageStatus::Cancelled];
        asked(
            write,
            &["cancelled question"],
            MessageOrigin::User,
            &cancelled,
        );
        let drafted = [MessageStatus::Draft];
        asked(write, &["drafted question"], MessageOrigin::User, &drafted);
    });
    let engine = RunningEngine::start(home.path());

    let brought = bring_back(&engine.client(), &side_chats[0]);

    assert_eq!(brought.status, 200, "{}", brought.body);
    assert_eq!(
        text_of(&brought.parse().unwrap()),
        format!(
            "Question: opening question\n\nQuestion: plain question\n\n\
             Question: retried question\n\nFull side chat: read_thread({})",
            side_chats[0].id
        )
    );
}

#[test]
fn bringing_a_side_chat_back_twice_at_once_posts_it_once() {
    let home = TempDir::new().unwrap();
    let (parent, side_chats) = stored_side_chats(home.path(), 5, |write, _| {
        let took = [MessageStatus::Submitting, accepted()];
        asked(write, &["a question"], MessageOrigin::User, &took);
    });
    let engine = RunningEngine::start(home.path());
    let client = engine.client();

    for side_chat in &side_chats {
        let together = std::sync::Barrier::new(2);
        let bring = || {
            let client = engine.client();
            together.wait();
            bring_back(&client, side_chat).status
        };
        let mut statuses = std::thread::scope(|scope| {
            [scope.spawn(bring), scope.spawn(bring)].map(|bringing| bringing.join().unwrap())
        });
        statuses.sort_unstable();
        assert_eq!(statuses, [200, 409]);
        assert!(is_archived(&client, side_chat));
    }

    let expected: Vec<MessageId> = side_chats
        .iter()
        .map(|side_chat| MessageId::new(format!("from-side-chat:{}", side_chat.id)))
        .collect();
    assert_eq!(brought_messages(&client, &parent), expected);
}

#[test]
fn a_restored_side_chat_that_already_went_back_is_refused_and_stays_open() {
    let home = TempDir::new().unwrap();
    let (parent, side_chats) = stored_side_chats(home.path(), 1, |write, _| {
        let took = [MessageStatus::Submitting, accepted()];
        asked(write, &["a question"], MessageOrigin::User, &took);
    });
    let engine = RunningEngine::start(home.path());
    let client = engine.client();
    assert_eq!(bring_back(&client, &side_chats[0]).status, 200);
    let restored = client
        .post(&routes::thread_restore(&side_chats[0].id), &json!({}))
        .unwrap();
    assert_eq!(restored.status, 200, "{}", restored.body);

    let again = bring_back(&client, &side_chats[0]);

    assert_eq!(again.status, 409, "{}", again.body);
    assert_eq!(
        again.body["error"],
        "This side chat already went back to the main chat."
    );
    assert!(!is_archived(&client, &side_chats[0]));
    assert_eq!(brought_messages(&client, &parent).len(), 1);
}
