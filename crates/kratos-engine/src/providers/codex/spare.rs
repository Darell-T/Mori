use std::time::{Duration, Instant};

use kratos_codex_client::{Codex, Incoming, Launch, methods, types};
use serde_json::json;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::connection::{StartError, connect_ready};

const LONGEST_ANSWER: Duration = Duration::from_secs(5);
const UNUSED_CLOSE: Duration = Duration::from_secs(5 * 60);

pub(super) type Started = Result<(Codex, mpsc::Receiver<Incoming>), StartError>;

pub(super) struct SpareServer {
    asked_for_at: Instant,
    starting: JoinHandle<Started>,
}

impl SpareServer {
    pub(super) fn start(launch: Launch) -> Self {
        Self {
            asked_for_at: Instant::now(),
            starting: tokio::spawn(start(launch)),
        }
    }

    pub(super) fn keep(&mut self) {
        self.asked_for_at = Instant::now();
    }

    pub(super) fn is_unused(&self, now: Instant) -> bool {
        now.duration_since(self.asked_for_at) >= UNUSED_CLOSE
    }

    pub(super) async fn started_or(self, launch: Launch) -> Started {
        match self.starting.await {
            Ok(Ok((codex, incoming))) => {
                if answers(&codex).await {
                    return Ok((codex, incoming));
                }
                codex.close().await;
                start(launch).await
            }
            _ => start(launch).await,
        }
    }

    pub(super) async fn close(self) {
        if let Ok(Ok((codex, _))) = self.starting.await {
            codex.close().await;
        }
    }
}

async fn answers(codex: &Codex) -> bool {
    let params = types::GetAccountParams::default();
    let account = codex.request::<methods::AccountRead>(&params);
    matches!(
        tokio::time::timeout(LONGEST_ANSWER, account).await,
        Ok(Ok(_))
    )
}

pub(super) async fn start(launch: Launch) -> Started {
    let capabilities = serde_json::from_value(json!({ "experimentalApi": true }))
        .expect("the capabilities match the generated type");
    connect_ready(launch, capabilities).await
}
