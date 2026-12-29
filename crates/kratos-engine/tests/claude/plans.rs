use kratos_protocol::{
    AccessLimit, AgentItem, MessageOrigin, MessageStatus, Permission, ThreadEventBody,
    ThreadSettings,
};
use serde_json::json;

use crate::common::{message_id, text_input};
use crate::harness::{A, B, Harness, Launch, Options};
use crate::requests::{response, send};

const PLAN: &str = "# Smaller panes\n\n1. Split the pane\n2. Move the header";

async fn planning(permission: Permission) -> Harness {
    Harness::start(Options {
        settings: ThreadSettings {
            permission,
            plan_mode: true,
            ..ThreadSettings::default()
        },
        ..Options::default()
    })
    .await
}

async fn finish_with_a_plan(harness: &mut Harness, launch: &Launch) -> AgentItem {
    send(
        harness,
        launch,
        "plan-1",
        "ExitPlanMode",
        json!({ "plan": PLAN }),
    )
    .await;
    let answer = response(harness, launch, "plan-1").await;
    assert_eq!(answer["behavior"], "deny");
    assert!(
        answer["message"]
            .as_str()
            .unwrap()
            .contains("End your turn"),
        "{answer}"
    );
    let ThreadEventBody::ItemCompleted { item, .. } = harness
        .wait_for(|event| matches!(event, ThreadEventBody::ItemCompleted { .. }))
        .await
    else {
        unreachable!()
    };
    harness.finish(launch, &[A], json!({})).await;
    harness
        .wait_for(|event| matches!(event, ThreadEventBody::TurnCompleted { .. }))
        .await;
    item
}

async fn origins_after_a(harness: &Harness) -> Vec<MessageOrigin> {
    harness
        .log()
        .await
        .into_iter()
        .filter_map(|event| match event {
            ThreadEventBody::MessageQueued { origin, .. } => Some(origin),
            _ => None,
        })
        .skip(1)
        .collect()
}

#[tokio::test]
async fn a_finished_plan_arrives_as_a_plan_request() {
    let mut harness = planning(Permission::AskMe).await;
    let launch = harness.begin(A, 1).await;

    let item = finish_with_a_plan(&mut harness, &launch).await;

    assert_eq!(
        item,
        AgentItem::Plan {
            id: "plan-1".into(),
            text: PLAN.into()
        }
    );
}

#[tokio::test]
async fn only_ask_me_makes_the_plan_card_wait() {
    for permission in [Permission::ApproveForMe, Permission::FullAccess] {
        let mut harness = planning(permission).await;
        let launch = harness.begin(A, 1).await;
        finish_with_a_plan(&mut harness, &launch).await;

        harness
            .wait_for(|event| {
                matches!(
                    event,
                    ThreadEventBody::MessageQueued {
                        origin: MessageOrigin::FinishedPlan,
                        ..
                    }
                )
            })
            .await;

        let settings = harness.details().await.settings;
        assert_eq!(
            (settings.permission, settings.plan_mode),
            (permission, false)
        );
    }

    let mut waiting = planning(Permission::AskMe).await;
    let launch = waiting.begin(A, 1).await;
    finish_with_a_plan(&mut waiting, &launch).await;
    waiting.send(B, "a note").await;
    assert_eq!(origins_after_a(&waiting).await, [MessageOrigin::User]);
    assert!(waiting.details().await.settings.plan_mode);
}

#[tokio::test]
async fn a_plan_another_thread_asked_for_never_starts_by_itself() {
    let mut harness = planning(Permission::FullAccess).await;
    let sender = harness.another_thread("sender").await;
    harness
        .provider
        .send(
            harness.thread_id.clone(),
            message_id(A),
            text_input("plan this"),
            MessageOrigin::Thread {
                thread_id: sender,
                limit: AccessLimit {
                    permission: Permission::FullAccess,
                    plan_mode: true,
                },
            },
        )
        .await
        .unwrap();
    let launch = harness.launch(1).await;
    harness.init(&launch).await;
    harness.accept(&launch, A).await;
    harness
        .message_becomes(A, |status| matches!(status, MessageStatus::Accepted { .. }))
        .await;

    finish_with_a_plan(&mut harness, &launch).await;
    harness.send(B, "a note").await;

    assert_eq!(origins_after_a(&harness).await, [MessageOrigin::User]);
    assert!(harness.details().await.settings.plan_mode);
}
