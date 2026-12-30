use std::fs::OpenOptions;
use std::io::{BufRead, Write};

use serde_json::{Value, json};

const SESSION: &str = "session-1";
const PERMISSION_ID: &str = "permission-1";
const UNKNOWN_MODEL: &str = "missing";

fn main() {
    if std::env::args().any(|argument| argument == "usage") {
        println!("{}", usage());
        return;
    }
    if std::env::args().any(|argument| argument == "models") {
        println!("claude-sonnet-5-5-low\tClaude Sonnet 5.5 (Low)");
        println!("claude-sonnet-5-5-high\tClaude Sonnet 5.5 (High)");
        if std::env::var_os("FAKE_ACP_CLAUDE_REMAINING").is_some() {
            println!("claude-sonnet-4-6-thinking-high\tClaude Sonnet 4.6 (High)");
        }
        return;
    }
    let mut running_prompt = Value::Null;
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        log(&line);
        let message: Value = serde_json::from_str(&line).expect("the client sends JSON lines");
        answer(&message, &mut running_prompt);
    }
}

fn answer(message: &Value, running_prompt: &mut Value) {
    match message["method"].as_str() {
        Some("initialize") => reply(&message["id"], &initialized()),
        Some("session/new") => {
            delay_open();
            reply(&message["id"], &json!({ "sessionId": SESSION }));
        }
        Some("session/prompt") => take_prompt(message, running_prompt),
        Some("session/cancel") => end_turn(running_prompt, "cancelled"),
        Some("session/set_config_option") if message["params"]["value"] == UNKNOWN_MODEL => {
            delay_open();
            refuse(&message["id"]);
        }
        Some(_) => reply(&message["id"], &json!({})),
        None => {
            say(&message.to_string());
            if message["id"] == PERMISSION_ID {
                end_turn(running_prompt, "end_turn");
            }
        }
    }
}

fn take_prompt(message: &Value, running_prompt: &mut Value) {
    let text = last_text(&message["params"]["prompt"]);
    if text.starts_with("You have made 200 model requests")
        && std::env::args().any(|arg| arg == "--refuse-warning")
    {
        refuse(&message["id"]);
        return end_turn(running_prompt, "end_turn");
    }
    let is_refused_mid_task = text == "steer refused";
    if is_refused_mid_task && !running_prompt.is_null() {
        return refuse(&message["id"]);
    }
    let mut earlier = std::mem::replace(running_prompt, message["id"].clone());
    if !earlier.is_null() {
        end_turn(&mut earlier, "end_turn");
    }
    answer_prompt(&message["params"]["prompt"], running_prompt);
}

fn answer_prompt(parts: &Value, running_prompt: &mut Value) {
    let text = last_text(parts);
    if text == "runaway" {
        step(
            &json!({"sessionUpdate":"agent_thought_chunk", "content":{"type":"text","text":"thinking"}}),
        );
        say("First");
        say(" reply");
        tool("one");
        step(&json!({"sessionUpdate":"usage_update", "used":1200, "size":10000}));
    } else if text.starts_with("You have made 200 model requests") {
        tool("two");
        say("Third");
        tool("three");
        say("Fourth");
    } else if text == "rate limited" {
        send(
            &json!({"jsonrpc":"2.0", "id":running_prompt.take(), "error":{"code":-32000, "message":"RESOURCE_EXHAUSTED"}}),
        );
    } else if text.starts_with("[You are the reviewer.") {
        say(&scripted_review(text));
        end_turn(running_prompt, "end_turn");
    } else if ["[You are the advisor.", "[The agent "]
        .iter()
        .any(|start| text.starts_with(start))
    {
        if text.contains("ADVISOR FAILS") {
            refuse(&running_prompt.take());
        } else {
            say(&scripted_advice(text));
            end_turn(running_prompt, "end_turn");
        }
    } else {
        prompt(text.lines().last().unwrap_or_default(), running_prompt);
    }
}

fn last_text(prompt: &Value) -> &str {
    prompt
        .as_array()
        .and_then(|parts| parts.last())
        .and_then(|part| part["text"].as_str())
        .unwrap_or_default()
}

fn usage() -> Value {
    let groups = std::env::var_os("FAKE_ACP_USAGE_GROUPS")
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map_or_else(usual_groups, |groups| {
            serde_json::from_str(&groups).expect("the usage groups are JSON")
        });
    json!({ "status":"SUCCESS", "command": { "name":"usage", "data": { "groups":groups } } })
}

fn usual_groups() -> Value {
    let mut groups = vec![json!({
        "name": "Gemini Models",
        "buckets": [{
            "window": "5h", "remaining_fraction": 0.75, "reset_time": "2035-01-15T14:00:00Z",
        }],
    })];
    if let Ok(remaining) = std::env::var("FAKE_ACP_CLAUDE_REMAINING") {
        groups.push(json!({
            "name":"Claude Models",
            "buckets":[{"window":"5h", "remaining_fraction":remaining.parse::<f64>().expect("fraction")}]
        }));
    }
    groups.into()
}

fn log(line: &str) {
    let Some(path) = std::env::var_os("FAKE_ACP_LOG") else {
        return;
    };
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("the log opens");
    writeln!(file, "{line}").expect("the log takes a line");
}

fn initialized() -> Value {
    let version: u16 = if std::env::args().any(|argument| argument == "--newer-version") {
        2
    } else {
        1
    };
    json!({
        "protocolVersion": version,
        "agentCapabilities": { "sessionCapabilities": { "resume": {} } },
        "agentInfo": { "name": "Fake", "version": "1.0.0" },
    })
}

fn prompt(text: &str, running_prompt: &mut Value) {
    match text {
        "ask" => send(&json!({
            "jsonrpc": "2.0",
            "id": PERMISSION_ID,
            "method": "session/request_permission",
            "params": {
                "sessionId": SESSION,
                "toolCall": { "toolCallId": "tool-1", "title": "cargo test", "kind": "execute" },
                "options": [
                    { "optionId": "yes", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "no", "name": "Reject", "kind": "reject_once" },
                ],
            },
        })),
        "plan" | "plan_no_text" => ask_to_build(text),
        "wait" => say("waiting"),
        "/compact" => {
            step(&json!({ "sessionUpdate": "usage_update", "used": 1900, "size": 1_000_000 }));
            end_turn(running_prompt, "end_turn");
        }
        "linger" | "ignore stop" => hang(text),
        "work" => {
            say("Editing now.");
            step(&json!({
                "sessionUpdate": "tool_call", "toolCallId": "edit-1", "kind": "edit",
                "title": "Edit a.rs", "status": "in_progress",
            }));
            step(&json!({
                "sessionUpdate": "tool_call_update", "toolCallId": "edit-1", "status": "completed",
                "content": [
                    { "type": "diff", "path": "a.rs", "oldText": "one\n", "newText": "two\n" },
                ],
            }));
            step(&json!({ "sessionUpdate": "usage_update", "used": 1200, "size": 1_000_000 }));
            say("Done.");
            end_turn(running_prompt, "end_turn");
        }
        "read my files" => send(&json!({
            "jsonrpc": "2.0", "id": "file-1", "method": "fs/read_text_file", "params": {},
        })),
        "exit on signal" | "exit" => exit_agent(text, running_prompt),
        many => {
            for _ in 0..many.parse().unwrap_or(1) {
                say("word ");
            }
            end_turn(running_prompt, "end_turn");
        }
    }
}

fn exit_agent(text: &str, running_prompt: &mut Value) -> ! {
    if text == "exit on signal" {
        say(&std::process::id().to_string());
        end_turn(running_prompt, "end_turn");
        let log = std::env::var_os("FAKE_ACP_LOG").expect("test log");
        fake_agents::wait_until_open(std::path::Path::new(&log).parent().expect("log folder"));
    }
    std::process::exit(3)
}

fn hang(text: &str) {
    if text == "linger" {
        say(&std::process::id().to_string());
    }
    std::thread::sleep(std::time::Duration::from_secs(30));
}

fn scripted_advice(prompt: &str) -> String {
    let advice: Vec<&str> = prompt
        .lines()
        .filter_map(|line| line.strip_prefix("ADVISOR SAYS: "))
        .collect();
    if advice.is_empty() {
        "ON TRACK".to_owned()
    } else {
        advice.join("\n")
    }
}

fn scripted_review(prompt: &str) -> String {
    let mark = if prompt.contains("your last review") {
        "THEN REVIEWER SAYS: "
    } else {
        "REVIEWER SAYS: "
    };
    let answers: Vec<&str> = prompt
        .lines()
        .filter_map(|line| line.strip_prefix(mark))
        .collect();
    answers.join("\n")
}

fn ask_to_build(prompt: &str) {
    let plan = (prompt == "plan").then(
        || json!([{ "type": "content", "content": { "type": "text", "text": "1. Fix it" } }]),
    );
    send(&json!({
        "jsonrpc": "2.0",
        "id": PERMISSION_ID,
        "method": "session/request_permission",
        "params": {
            "sessionId": SESSION,
            "toolCall": {
                "toolCallId": "plan-1", "title": "Ready to build?", "kind": "switch_mode",
                "content": plan,
            },
            "options": [
                { "optionId": "yes", "name": "Build", "kind": "allow_once" },
                { "optionId": "no", "name": "Keep planning", "kind": "reject_once" },
            ],
        },
    }));
}

fn tool(id: &str) {
    step(
        &json!({"sessionUpdate":"tool_call", "toolCallId":id, "kind":"read", "title":"Read a.rs", "status":"completed"}),
    );
}

fn say(text: &str) {
    step(&json!({
        "sessionUpdate": "agent_message_chunk",
        "content": { "type": "text", "text": text },
    }));
}

fn step(update: &Value) {
    send(&json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": { "sessionId": SESSION, "update": update },
    }));
}

fn end_turn(running_prompt: &mut Value, reason: &str) {
    reply(&running_prompt.take(), &json!({ "stopReason": reason }));
}

fn refuse(id: &Value) {
    let error = json!({ "code": -32602, "message": "no such model" });
    send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
}

fn reply(id: &Value, result: &Value) {
    send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
}

fn delay_open() {
    let Some(ms) = std::env::var("FAKE_ACP_OPEN_DELAY_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    else {
        return;
    };
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

fn send(message: &Value) {
    println!("{message}");
}
