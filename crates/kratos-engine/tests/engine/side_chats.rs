use kratos_api_client::{ApiReply, Client};
use kratos_protocol::{
    MessageInput, MessageOrigin, PlaceRequest, Thread, ThreadDetails, ThreadEvent, ThreadEventBody,
    ThreadId, ThreadSettings, routes,
};
use serde_json::json;
use tempfile::TempDir;

use super::running_engine::{RunningEngine, post, thread_details, wait_for_turn};
use super::thread_places::{create, new_repository, place_of, workspace_at};

const TASK: &str = "Fix the parser. Keep the public API.";
const ASIDE: &str = "Why does it keep the old API?";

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
