use std::{
    collections::HashMap,
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
};

use kratos_api_client::Client;
use kratos_protocol::{
    ChangedFile, ChangedFileStatus, ChangesBaseline, ThreadChanges, ThreadSettings, ThreadStatus,
};

use super::Engine;
pub(crate) use super::fake_socket::FakeSockets;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Received {
    method: String,
    path: String,
    body: String,
}

struct Answer {
    status: u16,
    body: String,
}

type Answers = Arc<Mutex<HashMap<String, Answer>>>;

pub(crate) struct FakeEngine {
    address: String,
    answers: Answers,
    received: Arc<Mutex<Vec<Received>>>,
    sockets: Option<FakeSockets>,
}

impl FakeEngine {
    pub(crate) fn start() -> Self {
        Self::serving(None)
    }

    pub(crate) fn with_sockets() -> Self {
        Self::serving(Some(FakeSockets::default()))
    }

    pub(crate) fn sockets(&self) -> &FakeSockets {
        self.sockets.as_ref().expect("it was started with sockets")
    }

    fn serving(sockets: Option<FakeSockets>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
        let address = format!("http://{}", listener.local_addr().expect("an address"));
        let received = Arc::<Mutex<Vec<Received>>>::default();
        let answers = Answers::default();
        thread::spawn({
            let received = received.clone();
            let answers = answers.clone();
            let sockets = sockets.clone();
            move || {
                for stream in listener.incoming().flatten() {
                    let received = received.clone();
                    let answers = answers.clone();
                    let sockets = sockets.clone();
                    thread::spawn(move || {
                        let mut reader = BufReader::new(&stream);
                        let Some((request, key)) = read_request(&mut reader) else {
                            return;
                        };
                        match (key, sockets) {
                            (Some(key), Some(sockets)) => sockets.serve(&stream, &key),
                            _ => serve(&stream, request, &received, &answers),
                        }
                    });
                }
            }
        });
        Self {
            address,
            answers,
            received,
            sockets,
        }
    }

    pub(crate) fn answer(&self, path: &str, status: u16, body: &serde_json::Value) {
        let body = body.to_string();
        self.answers
            .lock()
            .expect("the answers")
            .insert(path.to_owned(), Answer { status, body });
    }

    pub(crate) fn engine(&self) -> Engine {
        Engine {
            client: Client::new(&self.address).expect("a local address"),
            home: PathBuf::new(),
            link: super::Link::default(),
        }
    }

    pub(crate) fn heard(&self, method: &str, path: &str) -> usize {
        let received = self.received.lock().expect("the requests");
        let same = |request: &&Received| request.method == method && request.path == path;
        received.iter().filter(same).count()
    }

    pub(crate) fn sent_to(&self, path: &str) -> Vec<String> {
        self.received
            .lock()
            .expect("the requests")
            .iter()
            .filter(|request| request.path == path)
            .map(|request| request.body.clone())
            .collect()
    }
}

fn serve(
    stream: &TcpStream,
    request: Received,
    received: &Mutex<Vec<Received>>,
    answers: &Answers,
) {
    let (status, reply) = match answers.lock().expect("the answers").get(&request.path) {
        Some(answer) => (answer.status, answer.body.clone()),
        None => (200, reply_to(&request.path)),
    };
    received.lock().expect("the requests").push(request);
    let mut stream = stream;
    let answer = format!(
        "HTTP/1.1 {status} Answer\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{reply}",
        reply.len()
    );
    stream.write_all(answer.as_bytes()).ok();
}

fn read_request(reader: &mut BufReader<&TcpStream>) -> Option<(Received, Option<String>)> {
    let mut first = String::new();
    reader.read_line(&mut first).ok()?;
    let mut words = first.split(' ').map(str::to_owned);
    let (method, path) = (words.next()?, words.next()?);
    let headers = read_headers(reader)?;
    let length = headers
        .get("content-length")
        .map_or(Some(0), |length| length.parse().ok())?;
    let key = headers.get("sec-websocket-key").cloned();
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    let body = String::from_utf8(body).ok()?;
    let request = Received { method, path, body };
    Some((request, key))
}

fn read_headers(reader: &mut BufReader<&TcpStream>) -> Option<HashMap<String, String>> {
    let mut headers = HashMap::new();
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).ok()?;
        let Some((name, value)) = header.split_once(':') else {
            return Some(headers);
        };
        headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
    }
}

fn reply_to(path: &str) -> String {
    if path.ends_with("/context") {
        return serde_json::json!({
            "kind": "reported",
            "usedTokens": 212_000,
            "windowTokens": 1_000_000,
            "compactsAtTokens": 400_000,
            "parts": [
                { "name": "Messages", "tokens": 168_000, "items": [] },
                { "name": "System tools", "tokens": 17_000, "items": [] },
                { "name": "MCP tools", "tokens": 11_000, "items": [] },
                {
                    "name": "Memory files",
                    "tokens": 8_600,
                    "items": [
                        { "name": "AGENTS.md", "tokens": 5_200 },
                        { "name": "Rust rules", "tokens": 3_400 }
                    ]
                },
                { "name": "System prompt", "tokens": 4_200, "items": [] },
                { "name": "Skills", "tokens": 3_100, "items": [] }
            ]
        })
        .to_string();
    }
    if path.ends_with("/changes") {
        return serde_json::json!({
            "baseline": { "kind": "noTurnYet" },
            "files": [],
            "truncated": false
        })
        .to_string();
    }
    if path.ends_with("/messages") || path.ends_with("/bring-into-main") {
        return serde_json::json!({
            "id": "m-1",
            "input": [{ "type": "text", "text": "sent" }],
            "by": "user",
            "status": "queued",
            "queuedAt": "2026-12-23T00:00:00.000Z"
        })
        .to_string();
    }
    if path == "/api/threads/t"
        || path == "/api/threads/t/compact"
        || path == "/api/threads/t/handoff"
    {
        return thread_details("t").to_string();
    }
    if path == "/api/threads/t/side-chats" {
        let mut side_chat = thread_details("side");
        side_chat["sideChatOf"] = "t".into();
        return side_chat.to_string();
    }
    "{}".to_owned()
}

pub(crate) const CHANGES: &str = "/api/threads/t/changes";

pub(crate) fn changes_to(files: Vec<ChangedFile>) -> serde_json::Value {
    let baseline = ChangesBaseline::Tree {
        tree: "first".into(),
    };
    let changes = ThreadChanges {
        files,
        ..ThreadChanges::none_since(baseline)
    };
    serde_json::to_value(changes).expect("json")
}

pub(crate) fn changed_file(path: &str, status: ChangedFileStatus, hunk: &str) -> ChangedFile {
    let starting = |sign: char| hunk.lines().filter(|line| line.starts_with(sign)).count() as u64;
    ChangedFile {
        path: path.to_owned(),
        status,
        added: starting('+'),
        removed: starting('-'),
        diff: format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n{hunk}"),
        shared: false,
    }
}

pub(crate) const SUMMARIES: &str = "/api/threads?workspaceId=w&summary=true";

pub(crate) fn workspace() -> serde_json::Value {
    serde_json::json!({
        "id": "w",
        "name": "kratos",
        "path": "/kratos",
        "createdAt": "2026-12-20T10:00:00.000Z"
    })
}

pub(crate) fn thread_summary(id: &str, status: ThreadStatus) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "workspaceId": "w",
        "title": "A thread",
        "provider": "claude",
        "createdAt": "2026-12-23T00:00:00.000Z",
        "updatedAt": "2026-12-23T00:00:00.000Z",
        "model": null,
        "status": status,
        "relation": "standalone"
    })
}

pub(crate) fn thread_details(id: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "workspaceId": "w",
        "title": "A thread",
        "provider": "claude",
        "createdAt": "2026-12-23T00:00:00.000Z",
        "updatedAt": "2026-12-23T00:00:00.000Z",
        "place": { "kind": "projectFolder" },
        "settings": ThreadSettings::default(),
        "queue": [],
        "drafts": [],
        "approvals": [],
        "questions": [],
        "lastSeq": 0
    })
}
