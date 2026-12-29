use kratos_engine::usage::LimitStop;
use kratos_protocol::{Allowance, PauseReason, Provider, ThreadEventBody};
use serde_json::json;

use crate::harness::{Harness, Options, WAIT};

const THREAD: &str = "thread-A";

fn read(allowed: Option<bool>, used_percent: i64) -> serde_json::Value {
    json!({
        "accountId": "account-1", "ordinaryUsageAllowed": allowed,
        "rateLimits": { "limitId": "codex", "planType": "plus",
                        "primary": { "usedPercent": used_percent, "windowDurationMins": 300, "resetsAt": 4_102_444_800_i64 } },
    })
}

#[tokio::test]
async fn a_turn_stopped_at_the_usage_limit_pauses_and_goes_to_the_scheduler() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;

    harness
        .emit(
            "turn/completed",
            json!({ "threadId": THREAD, "turn": { "id": "turn-1", "items": [], "status": "failed",
                    "error": { "message": "You've hit your usage limit.", "codexErrorInfo": "usageLimitExceeded" } } }),
        )
        .await;

    harness
        .wait_for(|event| {
            matches!(
                event,
                ThreadEventBody::ThreadPaused {
                    reason: PauseReason::UsageLimit { .. }
                }
            )
        })
        .await;
    let stops = harness.scheduler.stops_mut().unwrap();
    let stop = tokio::time::timeout(WAIT, stops.recv())
        .await
        .expect("the scheduler hears of the stop")
        .unwrap();
    assert_eq!(
        stop,
        LimitStop {
            thread_id: harness.thread_id.clone(),
            turn_id: kratos_protocol::TurnId::new("turn-1".into()),
            provider: Provider::Codex,
        }
    );
}

#[tokio::test]
async fn a_full_read_sets_the_allowance_and_a_missing_answer_never_allows() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;

    harness
        .control("test/rateLimits", read(Some(false), 100))
        .await;
    harness.provider.refresh_usage().await.unwrap();
    let blocked = harness.usage.account(Provider::Codex).unwrap();
    assert_eq!(blocked.allowance, Allowance::Blocked);
    assert_eq!(
        blocked.buckets[0].primary.as_ref().unwrap().window_minutes,
        Some(300)
    );

    harness.control("test/rateLimits", read(None, 10)).await;
    harness.provider.refresh_usage().await.unwrap();
    assert!(matches!(
        harness.usage.account(Provider::Codex).unwrap().allowance,
        Allowance::Unavailable { .. }
    ));
}

#[tokio::test]
async fn a_failed_read_leaves_the_allowance_unavailable() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    harness
        .control("test/rateLimits", read(Some(true), 10))
        .await;
    harness.provider.refresh_usage().await.unwrap();

    harness
        .control(
            "test/rateLimits",
            json!({ "error": "not signed in", "code": -32600 }),
        )
        .await;
    let failed = harness.provider.refresh_usage().await;

    assert!(failed.is_err());
    assert!(matches!(
        harness.usage.account(Provider::Codex).unwrap().allowance,
        Allowance::Unavailable { .. }
    ));
}

#[tokio::test]
async fn a_rolling_update_merges_and_an_account_change_replaces_everything() {
    let mut harness = Harness::start(Options::default()).await;
    harness.running_turn("a", "turn-1").await;
    harness
        .control("test/rateLimits", read(Some(true), 10))
        .await;
    harness.provider.refresh_usage().await.unwrap();
    let mut changes = harness.usage.watch();
    changes.mark_unchanged();

    harness
        .emit(
            "account/rateLimits/updated",
            json!({ "rateLimits": { "limitId": "codex", "primary": { "usedPercent": 60 } } }),
        )
        .await;
    tokio::time::timeout(WAIT, changes.changed())
        .await
        .unwrap()
        .unwrap();
    let merged = harness.usage.account(Provider::Codex).unwrap();
    assert_eq!(merged.allowance, Allowance::Allowed);
    assert_eq!(merged.buckets[0].primary.as_ref().unwrap().used_percent, 60);

    let mut new_account = read(Some(true), 25);
    new_account["accountId"] = json!("new-account");
    harness.control("test/rateLimits", new_account).await;
    harness
        .emit("account/updated", json!({ "planType": "pro" }))
        .await;
    let shown = tokio::time::timeout(WAIT, async {
        loop {
            changes.changed().await.unwrap();
            if let Some(usage) = harness.usage.account(Provider::Codex) {
                return usage;
            }
        }
    })
    .await
    .expect("the new account's limits are read without a refresh");
    assert_eq!(shown.account.as_deref(), Some("new-account"));
    assert_eq!(shown.buckets[0].primary.as_ref().unwrap().used_percent, 25);
}
