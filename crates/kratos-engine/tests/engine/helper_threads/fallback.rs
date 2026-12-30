use kratos_protocol::{HelperEnd, PauseReason, Provider, ThreadEventBody, routes};
use serde_json::{Value, json};

use super::*;
use crate::handoff::wait_until;

fn start_claude_builder(chat: &Chat, model: &str) -> ThreadDetails {
    let reply = chat.ask_as(
        &chat.parent.id,
        &json!({
            "kind": "builder",
            "name": "Fix parser",
            "task": FINISHES,
            "provider": "claude",
            "model": model,
            "effort": "high",
        }),
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    reply.parse().unwrap()
}

fn reject_claude_at_limit(chat: &Chat) {
    let log = chat.engine.fake_claude_log();
    let frames = first_process_received(&log);
    let user = frames
        .iter()
        .find(|frame| frame["type"] == "user")
        .expect("helper prompt reached Claude");
    let uuid = &user["uuid"];
    claude_control(
        &log,
        "test/emit",
        json!({
            "message": { "type": "user", "isReplay": true, "uuid": uuid }
        }),
    );
    claude_control(
        &log,
        "test/emit",
        json!({
            "message": {
                "type": "rate_limit_event",
                "uuid": "00000000-0000-4000-8000-0000000000e1",
                "session_id": "00000000-0000-4000-8000-0000000000e2",
                "rate_limit_info": {
                    "status": "rejected",
                    "rateLimitType": "five_hour",
                    "resetsAt": 1_893_474_000_u64,
                }
            }
        }),
    );
    claude_control(
        &log,
        "test/emit",
        json!({
            "message": {
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": true,
                "errors": ["Claude usage limit reached"],
                "user_message_uuids": [uuid],
            }
        }),
    );
}

fn acp_prompt_texts(engine: &RunningEngine) -> Vec<String> {
    fs::read_to_string(engine.fake_acp_log())
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|frame| frame["method"] == "session/prompt")
        .flat_map(|frame| {
            frame["params"]["prompt"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|part| part["text"].as_str().map(str::to_owned))
        })
        .collect()
}

#[test]
fn verified_same_model_fallback_continues_helper_and_reports_once() {
    let chat = chat_with(yolo(), PlaceRequest::ProjectFolder, |home| {
        RunningEngine::start_with_claude_fallback(home, "0.5")
    });
    let helper = start_claude_builder(&chat, "claude-sonnet-4-6");
    reject_claude_at_limit(&chat);

    assert_eq!(chat.wait_for_ends(1), [HelperEnd::Done]);
    let reports = chat.wait_for_reports(1);
    assert_eq!(reports.len(), 1);
    let helper_events = chat.events_of(&helper.thread.id);
    assert!(helper_events.iter().any(|event| matches!(
        event,
        ThreadEventBody::HandedOff {
            from: Provider::Claude,
            to: Provider::Antigravity,
            ..
        }
    )));
    let prompts = acp_prompt_texts(&chat.engine);
    assert!(!prompts.is_empty());
    assert!(
        prompts
            .iter()
            .any(|text| text.contains("Continue the assignment in progress"))
    );
    assert!(
        prompts
            .iter()
            .all(|text| !text.contains("reply in two lines"))
    );
    assert!(chat.parent_events().iter().any(|event| matches!(
        event,
        ThreadEventBody::HelperModelKnown { model, .. }
            if model.as_str() == "claude-sonnet-4-6-thinking"
    )));
}

#[test]
fn exhausted_antigravity_claude_bucket_blocks_fallback_even_when_gemini_is_open() {
    let chat = chat_with(yolo(), PlaceRequest::ProjectFolder, |home| {
        RunningEngine::start_with_claude_fallback(home, "0.0")
    });
    let helper = start_claude_builder(&chat, "claude-sonnet-4-6");
    reject_claude_at_limit(&chat);

    let ends = chat.wait_for_ends(1);
    assert!(matches!(ends[0], HelperEnd::Failed { .. }));
    wait_until("helper paused at usage limit", || {
        matches!(
            thread_details(&chat.client, &helper.thread).paused,
            Some(PauseReason::UsageLimit { .. })
        )
    });
    assert!(acp_prompt_texts(&chat.engine).is_empty());
}

#[test]
fn unmapped_model_never_silently_swaps_and_manual_handoff_uses_helper_continuation() {
    let chat = chat_with(yolo(), PlaceRequest::ProjectFolder, |home| {
        RunningEngine::start_with_claude_fallback(home, "0.5")
    });
    let helper = start_claude_builder(&chat, "claude-sonnet-3-7");
    reject_claude_at_limit(&chat);

    let ends = chat.wait_for_ends(1);
    assert!(matches!(ends[0], HelperEnd::Failed { .. }));
    assert_eq!(chat.wait_for_reports(1).len(), 1);
    wait_until("helper paused at usage limit", || {
        matches!(
            thread_details(&chat.client, &helper.thread).paused,
            Some(PauseReason::UsageLimit { .. })
        )
    });
    assert!(acp_prompt_texts(&chat.engine).is_empty());

    let handed = chat
        .client
        .post(
            &routes::thread_handoff(&helper.thread.id),
            &json!({
                "provider": "antigravity",
                "model": "claude-sonnet-5-5",
                "effort": "low",
                "input": [],
            }),
        )
        .unwrap();
    assert_eq!(handed.status, 200, "{}", handed.body);

    assert_eq!(chat.wait_for_ends(2)[1], HelperEnd::Done);
    assert_eq!(chat.wait_for_reports(2).len(), 2);
    let prompts = acp_prompt_texts(&chat.engine);
    assert!(
        prompts
            .iter()
            .any(|text| text.contains("Continue the assignment in progress"))
    );
    assert!(
        prompts
            .iter()
            .all(|text| !text.contains("reply in two lines"))
    );
}
