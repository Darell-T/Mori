use fake_agents::codex_control::{ControlRequest, every_port};
use serde_json::json;

use super::common::poll_until_ctx;
use super::harness::{Harness, Options};

async fn processes(harness: &mut Harness, count: usize) -> Vec<u16> {
    poll_until_ctx(harness, async |harness| {
        let ports = every_port(&harness.control_file);
        if ports.len() == count {
            Ok(ports)
        } else {
            Err(format!("{} Codex processes, not {count}", ports.len()))
        }
    })
    .await
}

async fn loaded_threads(harness: &Harness, port: u16) -> usize {
    harness
        .control_at(
            port,
            ControlRequest {
                method: "test/threadRequests",
                params: json!({}),
            },
        )
        .await
        .as_array()
        .map_or(0, Vec::len)
}

#[tokio::test]
async fn a_new_chat_runs_on_the_codex_that_was_made_ready_for_it() {
    let mut harness = Harness::start(Options::default()).await;
    harness.provider.get_ready(None).await.unwrap();
    harness.provider.get_ready(None).await.unwrap();
    let ready = processes(&mut harness, 1).await;
    assert_eq!(loaded_threads(&harness, ready[0]).await, 0);

    harness.send("a", "work").await;

    assert_eq!(harness.fake_of("a").await, ready[0]);
    assert_eq!(every_port(&harness.control_file), ready);
}

#[tokio::test]
async fn an_open_chat_is_loaded_before_its_message_is_sent() {
    let mut harness = Harness::start(Options::default()).await;
    let chat = harness.thread_id.clone();
    harness.provider.get_ready(Some(chat)).await.unwrap();
    let ready = processes(&mut harness, 1).await;
    poll_until_ctx(&mut harness, async |harness| {
        match loaded_threads(harness, ready[0]).await {
            1 => Ok(()),
            loaded => Err(format!("{loaded} threads loaded")),
        }
    })
    .await;

    harness.send("a", "work").await;

    assert_eq!(harness.fake_of("a").await, ready[0]);
    assert_eq!(loaded_threads(&harness, ready[0]).await, 1);
}

#[tokio::test]
async fn a_message_still_runs_when_the_ready_codex_has_died() {
    let mut harness = Harness::start(Options::default()).await;
    harness.provider.get_ready(None).await.unwrap();
    let ready = processes(&mut harness, 1).await;
    harness.exit_fake(1).await;

    harness.send("a", "work").await;

    assert_ne!(harness.fake_of("a").await, ready[0]);
}

#[tokio::test]
async fn a_message_does_not_wait_for_a_ready_codex_that_stopped_answering() {
    let mut harness = Harness::start(Options::default()).await;
    harness.provider.get_ready(None).await.unwrap();
    let ready = processes(&mut harness, 1).await;
    let ignore = ControlRequest {
        method: "test/ignoreAccountReads",
        params: json!({}),
    };
    harness.control_at(ready[0], ignore).await;

    harness.send("a", "work").await;

    assert_ne!(harness.fake_of("a").await, ready[0]);
}

#[tokio::test]
async fn stopping_kratos_stops_a_ready_codex_that_no_chat_took() {
    let mut harness = Harness::start(Options::default()).await;
    harness.provider.get_ready(None).await.unwrap();
    let ready = processes(&mut harness, 1).await;

    harness.provider.shutdown().await;

    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", ready[0]))
            .await
            .is_err()
    );
    harness.stop().await;
}
