use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use fake_agents::codex_control;
use kratos_api_client::{Client, ClientError, EventSocket, Incoming};
use kratos_protocol::{Seq, ServerMessage, ThreadEventBody, ThreadId, routes};
use serde::Serialize;
use serde_json::{Value, json};

use crate::BenchError;
use crate::bench_turns::{Control, started_fake, started_thread};

const SENTENCE: &str = "I moved the **resize handler** into `panes.rs`, so the sidebar and the \
terminal now share one state.\n\n";
const CODE: &str = "```rust\nfn resize_pane(&mut self, width: f32) {\n    \
self.width = width.clamp(MIN_WIDTH, MAX_WIDTH);\n}\n```\n\n";
const SENTENCES_PER_CODE_BLOCK: usize = 4;
const LETTERS_PER_DELTA: usize = 12;
const LONGEST_WAIT: Duration = Duration::from_secs(10);
const LETTERS_PER_REPLY: usize = 4_000;

#[derive(Clone, Copy, Debug)]
pub struct StreamPlan {
    pub lasts: Duration,
    pub deltas_per_second: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamReport {
    pub agents: usize,
    pub deltas: usize,
    pub deltas_per_second_per_agent: f64,
    pub seconds: f64,
    pub longest_stall_ms: f64,
    pub stalled_at_seconds: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Stall {
    lasted: Duration,
    began_after: Duration,
}

struct Streaming {
    fake: Control,
    native_id: String,
    turn_id: String,
}

impl Streaming {
    fn start(
        client: &Client,
        control_file: &Path,
        thread: &ThreadId,
        number: usize,
    ) -> Result<Self, BenchError> {
        let run = format!("{}-{number}", std::process::id());
        let message_id = format!("stream-{run}");
        client
            .post(
                &routes::thread_messages(thread),
                &json!({ "messageId": message_id, "text": message_id }),
            )?
            .parse::<Value>()?;
        let (mut fake, request) = started_fake(control_file, &[], &message_id)?;
        let native_id = started_thread(&request, &message_id)?.to_owned();
        let turn_id = format!("stream-turn-{run}");
        fake.call(codex_control::settle_start(
            &turn_id,
            "inProgress",
            Some(&native_id),
        ))?;
        Ok(Self {
            fake,
            native_id,
            turn_id,
        })
    }

    fn say(&mut self, reply: usize, words: &str) -> Result<(), BenchError> {
        self.emit(
            "item/agentMessage/delta",
            json!({ "threadId": self.native_id, "turnId": self.turn_id,
                    "itemId": format!("{}-reply-{reply}", self.turn_id), "delta": words }),
        )
    }

    fn fill_context(&mut self) -> Result<(), BenchError> {
        let tokens = json!({ "inputTokens": 90_000, "cachedInputTokens": 0, "outputTokens": 0,
                             "reasoningOutputTokens": 0, "totalTokens": 90_000 });
        self.emit(
            "thread/tokenUsage/updated",
            json!({ "threadId": self.native_id, "turnId": self.turn_id,
                    "tokenUsage": { "last": tokens, "total": tokens, "modelContextWindow": 272_000 } }),
        )
    }

    fn finish_reply(&mut self, reply: usize, text: &str) -> Result<(), BenchError> {
        self.emit(
            "item/completed",
            json!({ "threadId": self.native_id, "turnId": self.turn_id, "completedAtMs": 0,
                    "item": { "type": "agentMessage", "id": format!("{}-reply-{reply}", self.turn_id), "text": text } }),
        )
    }

    fn emit(&mut self, method: &str, params: Value) -> Result<(), BenchError> {
        self.fake
            .call(codex_control::emit(method, params))
            .map(drop)
    }
}

pub fn bench_stream(
    client: &Client,
    control_file: &Path,
    threads: &[ThreadId],
    plan: StreamPlan,
    began: impl FnOnce(),
) -> Result<StreamReport, BenchError> {
    let mut agents = threads
        .iter()
        .enumerate()
        .map(|(number, thread)| Streaming::start(client, control_file, thread, number))
        .collect::<Result<Vec<_>, _>>()?;
    for agent in &mut agents {
        agent.fill_context()?;
    }
    began();
    let started = Instant::now();
    let (deltas, stall) = stream_until_over(&mut agents, plan, started)?;
    let seconds = started.elapsed().as_secs_f64();
    finish_turns(client, threads, &mut agents)?;
    Ok(StreamReport {
        agents: agents.len(),
        deltas,
        deltas_per_second_per_agent: deltas as f64 / seconds / agents.len() as f64,
        seconds,
        longest_stall_ms: stall.lasted.as_secs_f64() * 1_000.,
        stalled_at_seconds: stall.began_after.as_secs_f64(),
    })
}

fn stream_until_over(
    agents: &mut [Streaming],
    plan: StreamPlan,
    started: Instant,
) -> Result<(usize, Stall), BenchError> {
    let mut stall = Stall::default();
    let script = script();
    let every = Duration::from_secs(1) / plan.deltas_per_second.max(1);
    let mut said = String::new();
    let (mut round, mut reply, mut at) = (0, 0, 0);
    while started.elapsed() < plan.lasts {
        let began_after = started.elapsed();
        let words = &script[at..(at + LETTERS_PER_DELTA).min(script.len())];
        for agent in &mut *agents {
            agent.say(reply, words)?;
        }
        said.push_str(words);
        at = (at + LETTERS_PER_DELTA) % script.len().next_multiple_of(LETTERS_PER_DELTA);
        round += 1;
        if said.len() >= LETTERS_PER_REPLY {
            for agent in &mut *agents {
                agent.finish_reply(reply, &said)?;
            }
            said.clear();
            reply += 1;
        }
        stall = stall.max(Stall {
            lasted: started.elapsed() - began_after,
            began_after,
        });
        let next = started + every * round;
        thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    for agent in agents.iter_mut() {
        agent.finish_reply(reply, &said)?;
    }
    Ok((round as usize * agents.len(), stall))
}

fn finish_turns(
    client: &Client,
    threads: &[ThreadId],
    agents: &mut [Streaming],
) -> Result<(), BenchError> {
    for (agent, thread) in agents.iter_mut().zip(threads) {
        let mut socket = client.connect_events(&[])?;
        socket.subscribe(thread, Seq::BEFORE_FIRST)?;
        let done = codex_control::complete(&agent.native_id, &agent.turn_id, "completed");
        agent.fake.call(done)?;
        await_end(&mut socket, &agent.turn_id)?;
    }
    Ok(())
}

fn await_end(socket: &mut EventSocket, turn_id: &str) -> Result<(), BenchError> {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match socket.next_incoming(remaining)? {
            Some(Incoming::Text(text)) if ends_turn(&text, turn_id)? => return Ok(()),
            Some(Incoming::Text(_)) => {}
            Some(Incoming::Closed(_)) | None => {
                return Err(BenchError::Failed(format!("turn {turn_id} never ended")));
            }
        }
    }
}

fn ends_turn(text: &str, turn_id: &str) -> Result<bool, BenchError> {
    let message = serde_json::from_str(text).map_err(|source| ClientError::Json {
        what: "socket message",
        source,
    })?;
    Ok(matches!(
        message,
        ServerMessage::Event { event }
            if matches!(&event.event, ThreadEventBody::TurnCompleted { turn_id: ended, .. } if ended.as_str() == turn_id)
    ))
}

fn script() -> String {
    let mut script = SENTENCE.repeat(SENTENCES_PER_CODE_BLOCK);
    script.push_str(CODE);
    script
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_can_be_cut_anywhere_and_holds_code() {
        let script = script();
        assert!(script.is_ascii(), "a delta never splits a letter");
        assert!(script.contains("```rust"));
        assert!(script.len() < LETTERS_PER_REPLY);
    }
}
