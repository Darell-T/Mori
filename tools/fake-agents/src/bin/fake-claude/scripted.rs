use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::{Value, json};

use crate::{fail, initialize_response, reply, send, usage_answer};

#[derive(Clone, Copy, PartialEq)]
enum Interrupts {
    Acknowledge,
    EndTurn,
    Hang,
    Reject,
}

enum Usage {
    Answer(Value),
    Unsupported,
}

enum UsageMode {
    Immediate(Usage),
    Holding { reply: Usage, held: Vec<Value> },
}

impl Interrupts {
    fn named(mode: Option<&str>) -> Self {
        match mode {
            Some("endTurn") => Self::EndTurn,
            Some("hang") => Self::Hang,
            Some("reject") => Self::Reject,
            _ => Self::Acknowledge,
        }
    }
}

impl UsageMode {
    fn set_policy(&mut self, next: Usage) {
        match self {
            Self::Immediate(usage) => *usage = next,
            Self::Holding { reply, .. } => *reply = next,
        }
    }
}

struct Script {
    initializing: Option<Value>,
    received: Vec<Value>,
    received_at: Vec<u128>,
    interrupts: Interrupts,
    usage: UsageMode,
    context: Value,
}

type Shared = Arc<Mutex<Script>>;

fn lock(script: &Shared) -> MutexGuard<'_, Script> {
    script.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn run(log: &Path) {
    if let Some(code) = failing_start() {
        eprintln!("Not logged in");
        std::process::exit(code);
    }
    let script: Shared = Arc::new(Mutex::new(Script {
        initializing: None,
        received: Vec::new(),
        received_at: Vec::new(),
        interrupts: Interrupts::named(std::env::var("FAKE_CLAUDE_INTERRUPTS").ok().as_deref()),
        usage: UsageMode::Immediate(Usage::Answer(json!({}))),
        context: Value::Null,
    }));
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a localhost port is free");
    let port = listener.local_addr().expect("a bound port").port();
    let shared = script.clone();
    std::thread::spawn(move || serve_controls(&listener, &shared));
    log_start(log, port);
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = line.expect("stdin remains readable");
        let message: Value = serde_json::from_str(&line).expect("the engine sends JSON");
        handle(&script, message);
    }
    if let Some(delay) = std::env::var("FAKE_CLAUDE_EXIT_DELAY_MS")
        .ok()
        .and_then(|delay| delay.parse().ok())
    {
        std::thread::sleep(std::time::Duration::from_millis(delay));
    }
}

fn failing_start() -> Option<i32> {
    let flag = std::env::var_os("FAKE_CLAUDE_FAIL_START")?;
    std::fs::read_to_string(flag).ok()?.trim().parse().ok()
}

fn log_start(log: &Path, port: u16) {
    let line = json!({
        "pid": std::process::id(),
        "port": port,
        "arguments": std::env::args().skip(1).collect::<Vec<_>>(),
        "cwd": std::env::current_dir().expect("a working folder").display().to_string(),
    });
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .expect("the start log is writable");
    file.write_all(format!("{line}\n").as_bytes())
        .expect("the start log is writable");
}

fn handle(script: &Shared, message: Value) {
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("the clock is after 1970")
        .as_micros();
    let mut locked = lock(script);
    locked.received.push(message.clone());
    locked.received_at.push(at);
    drop(locked);
    if message["type"] == "control_response"
        && message["response"]["request_id"] == "fake-sdk-initialize"
    {
        let initialize = lock(script)
            .initializing
            .take()
            .expect("an SDK initialization is pending");
        let result = &message["response"]["response"]["mcp_response"]["result"];
        if result["serverInfo"]["name"] != "kratos" || result["protocolVersion"] != "2025-11-25" {
            fail(&initialize, "invalid Kratos SDK initialization response");
        } else {
            send(
                &json!({ "type": "control_request", "request_id": "fake-sdk-initialized", "request": {
                    "subtype": "mcp_message", "server_name": "kratos", "message": { "jsonrpc": "2.0", "method": "notifications/initialized" }
                }}),
            );
            reply(&initialize, initialize_response());
        }
        return;
    }
    if message["type"] == "control_request" && std::env::var_os("FAKE_CLAUDE_SILENT").is_none() {
        answer(script, message);
    }
}

fn answer(script: &Shared, message: Value) {
    match message["request"]["subtype"].as_str() {
        Some("initialize") if message["request"]["sdkMcpServers"] == json!(["kratos"]) => {
            lock(script).initializing = Some(message);
            send(
                &json!({ "type": "control_request", "request_id": "fake-sdk-initialize", "request": {
                    "subtype": "mcp_message", "server_name": "kratos", "message": { "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2025-11-25" } }
                }}),
            );
        }
        Some("initialize") => reply(&message, initialize_response()),
        Some("interrupt") => interrupt(script, &message),
        Some("get_usage") => handle_usage(script, &message),
        Some("get_context_usage") => answer_context(script, &message),
        _ => fail(&message, "unsupported fake control"),
    }
}

fn answer_context(script: &Shared, message: &Value) {
    match lock(script).context.clone() {
        Value::Null => fail(
            message,
            "Unsupported control request subtype: get_context_usage",
        ),
        context => reply(message, context),
    }
}

fn handle_usage(script: &Shared, message: &Value) {
    let mut locked = lock(script);
    match &mut locked.usage {
        UsageMode::Immediate(usage) => answer_usage(usage, message),
        UsageMode::Holding { held, .. } => held.push(message.clone()),
    }
}

fn answer_usage(usage: &Usage, message: &Value) {
    match usage {
        Usage::Answer(window) => reply(message, usage_answer(window)),
        Usage::Unsupported => fail(message, "Unsupported control request subtype: get_usage"),
    }
}

fn interrupt(script: &Shared, message: &Value) {
    let mode = lock(script).interrupts;
    match mode {
        Interrupts::Acknowledge => reply(message, json!({"still_queued": []})),
        Interrupts::EndTurn => {
            reply(message, json!({"still_queued": []}));
            end_interrupted_turn(script);
        }
        Interrupts::Hang => {}
        Interrupts::Reject => fail(message, "Interrupt rejected"),
    }
}

fn end_interrupted_turn(script: &Shared) {
    let sent: Vec<Value> = lock(script)
        .received
        .iter()
        .filter(|message| message["type"] == "user")
        .map(|message| message["uuid"].clone())
        .collect();
    send(&json!({
        "type": "result",
        "subtype": "error_during_execution",
        "is_error": true,
        "errors": ["Interrupted by user"],
        "terminal_reason": "aborted_streaming",
        "user_message_uuids": sent,
    }));
}

fn serve_controls(listener: &TcpListener, script: &Shared) {
    for stream in listener.incoming().flatten() {
        let script = script.clone();
        std::thread::spawn(move || control_connection(stream, &script));
    }
}

fn control_connection(stream: TcpStream, script: &Shared) {
    let mut writer = stream.try_clone().expect("the stream clones");
    for line in BufReader::new(stream).lines().map_while(Result::ok) {
        let request: Value = serde_json::from_str(&line).expect("a test sends JSON");
        let result = control(script, &request["method"], &request["params"]);
        let answer = json!({ "id": request["id"], "result": result });
        if writeln!(writer, "{answer}").is_err() {
            return;
        }
    }
}

fn control(script: &Shared, method: &Value, params: &Value) -> Value {
    match method.as_str() {
        Some("test/received") => json!(lock(script).received),
        Some("test/receivedAt") => json!(lock(script).received_at),
        Some("test/emit") => {
            send(&params["message"]);
            json!({})
        }
        Some("test/ask") => {
            send(
                &json!({"type": "control_request", "request_id": params["requestId"],
                "request": params["request"]}),
            );
            json!({})
        }
        Some("test/context") => {
            lock(script).context = params.clone();
            json!({})
        }
        Some("test/interrupts") => set_interrupts(script, params),
        Some(name) if name.starts_with("test/usage") => usage_control(script, name, params),
        Some("test/exit") => std::process::exit(params["code"].as_i64().unwrap_or(1) as i32),
        other => json!({ "error": format!("unknown control {other:?}") }),
    }
}

fn set_interrupts(script: &Shared, params: &Value) -> Value {
    lock(script).interrupts = Interrupts::named(params["mode"].as_str());
    json!({})
}

fn usage_control(script: &Shared, method: &str, params: &Value) -> Value {
    let mut script = lock(script);
    match method {
        "test/usage" => script.usage.set_policy(Usage::Answer(params.clone())),
        "test/usageUnsupported" => script.usage.set_policy(Usage::Unsupported),
        "test/usageHold" => {
            if let UsageMode::Immediate(usage) =
                std::mem::replace(&mut script.usage, UsageMode::Immediate(Usage::Unsupported))
            {
                script.usage = UsageMode::Holding {
                    reply: usage,
                    held: Vec::new(),
                };
            }
        }
        "test/usageRelease" => {
            if let UsageMode::Holding { reply, held } =
                std::mem::replace(&mut script.usage, UsageMode::Immediate(Usage::Unsupported))
            {
                for message in held {
                    answer_usage(&reply, &message);
                }
                script.usage = UsageMode::Immediate(reply);
            }
        }
        _ => return json!({ "error": format!("unknown control {method:?}") }),
    }
    json!({})
}
