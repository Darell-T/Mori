mod tools;
mod transcript;
mod wait;

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
pub(crate) use transcript::line as transcript_line;

use kratos_api_client::Client;
use kratos_codex_client::RequestId;
use kratos_protocol::ThreadId;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::{AGENT_KEY_VAR, PORT_VAR, THREAD_ID_VAR};
use crate::server::ClientToken;

pub const MAX_WAIT_SECONDS: u64 = 1800;
pub const SUBCOMMAND: &str = "mcp";

pub(crate) fn is_kratos_tool(name: &str) -> bool {
    tools::is_known(name) || crate::crews::is_crew_tool(name)
}

const PROTOCOL_VERSION: &str = "2025-06-18";
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

const INSTRUCTIONS: &str = "Tools for working with the other threads in Mori, the app the user \
is talking to you in, which is also called Kratos: list and read threads, start new ones, send them messages, wait for their turns, and answer what they ask. The \
receiver of a message answers in its own thread, so read the answer with wait_for_turn or \
read_thread. To hand work to a subagent, use start_helper. A reader looks and reports. A builder \
changes files in its own copy of the project. The user has chosen the model of each kind, so name \
a provider, model or effort only when the user asked for one. You can start several at once. Each \
helper's result comes to you as a message when it finishes, so do not wait for it or check on it. \
End your turn when only their results are left.";

const CREW_INSTRUCTIONS: &str = "Tools for your role in the current Kratos crew run.";

#[derive(Clone, Debug)]
pub struct McpServer {
    pub program: PathBuf,
    pub port: u16,
    pub token: ClientToken,
}

impl McpServer {
    pub fn codex_config(&self, thread_id: &ThreadId) -> Value {
        self.launch(thread_id, &self.token.agent_key(thread_id))
    }

    pub(crate) fn acp_server(&self, thread_id: &ThreadId) -> kratos_acp_client::McpServer {
        let variable = |name: &str, value: String| kratos_acp_client::EnvVariable {
            name: name.to_owned(),
            value,
        };
        kratos_acp_client::McpServer::started_by_agent(
            "kratos",
            self.program.clone(),
            vec![SUBCOMMAND.to_owned()],
            vec![
                variable(PORT_VAR, self.port.to_string()),
                variable(THREAD_ID_VAR, thread_id.as_str().to_owned()),
                variable(AGENT_KEY_VAR, self.token.agent_key(thread_id)),
            ],
        )
    }

    pub fn claude_config(&self, thread_id: &ThreadId) -> String {
        json!({ "mcpServers": { "kratos": self.claude_launch(thread_id) } }).to_string()
    }

    pub fn claude_crew_config(&self, thread_id: &ThreadId) -> String {
        let mut server = self.claude_launch(thread_id);
        server["alwaysLoad"] = json!(true);
        json!({ "mcpServers": { "kratos": server } }).to_string()
    }

    pub fn claude_env(&self, thread_id: &ThreadId) -> (OsString, OsString) {
        (AGENT_KEY_VAR.into(), self.token.agent_key(thread_id).into())
    }

    fn claude_launch(&self, thread_id: &ThreadId) -> Value {
        let key_kept_off_the_command_line = format!("${{{AGENT_KEY_VAR}}}");
        self.launch(thread_id, &key_kept_off_the_command_line)
    }

    fn launch(&self, thread_id: &ThreadId, agent_key: &str) -> Value {
        json!({
            "command": self.program,
            "args": [SUBCOMMAND],
            "env": { (PORT_VAR): self.port.to_string(), (THREAD_ID_VAR): thread_id.as_str(),
                     (AGENT_KEY_VAR): agent_key },
        })
    }
}

pub struct Caller {
    client: Client,
    thread_id: ThreadId,
}

impl Caller {
    pub fn new(client: Client, thread_id: ThreadId) -> Caller {
        Caller { client, thread_id }
    }
}

struct Call<'a> {
    caller: &'a Caller,
    cancelled: &'a AtomicBool,
}

#[derive(Deserialize)]
struct RpcRequest {
    id: Option<RequestId>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cancelled {
    request_id: RequestId,
}

pub fn serve(caller: &Caller, input: impl BufRead, output: impl Write + Send) -> io::Result<()> {
    let output = Mutex::new(output);
    let running = Running::default();
    thread::scope(|scope| {
        for line in input.lines() {
            let line = line?;
            if let Some((id, request)) = dispatch_line(&line, &running, &output)? {
                spawn_request(scope, caller, &output, &running, id, request);
            }
        }
        Ok(())
    })
}

fn spawn_request<'scope, 'env, W: Write + Send>(
    scope: &'scope thread::Scope<'scope, 'env>,
    caller: &'env Caller,
    output: &'env Mutex<W>,
    running: &'env Running,
    id: RequestId,
    request: RpcRequest,
) {
    let (token, cancelled) = running.start(&id);
    scope.spawn(move || {
        let call = Call {
            caller,
            cancelled: &cancelled,
        };
        let answer = answer(&call, request);
        running.finish(&id, token);
        let _ = write(output, &answer);
    });
}

fn dispatch_line(
    line: &str,
    running: &Running,
    output: &Mutex<impl Write>,
) -> io::Result<Option<(RequestId, RpcRequest)>> {
    if line.trim().is_empty() {
        return Ok(None);
    }
    let request: RpcRequest = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(error) => {
            let code = if error.is_data() {
                INVALID_REQUEST
            } else {
                PARSE_ERROR
            };
            write(output, &failure(None, code, &error.to_string()))?;
            return Ok(None);
        }
    };
    if request.method == "notifications/cancelled" {
        if let Ok(Cancelled { request_id }) = serde_json::from_value(request.params) {
            running.cancel(&request_id);
        }
        return Ok(None);
    }
    Ok(request.id.clone().map(|id| (id, request)))
}

#[derive(Default)]
struct Running(Mutex<RunningState>);

#[derive(Default)]
struct RunningState {
    next_token: u64,
    active: HashMap<RequestId, Vec<(u64, Arc<AtomicBool>)>>,
}

impl Running {
    fn start(&self, id: &RequestId) -> (u64, Arc<AtomicBool>) {
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut state = self.lock();
        let token = state.next_token;
        state.next_token += 1;
        state
            .active
            .entry(id.clone())
            .or_default()
            .push((token, cancelled.clone()));
        (token, cancelled)
    }

    fn cancel(&self, id: &RequestId) {
        if let Some(entries) = self.lock().active.get(id) {
            for (_, cancelled) in entries {
                cancelled.store(true, Ordering::Relaxed);
            }
        }
    }

    fn finish(&self, id: &RequestId, token: u64) {
        let mut state = self.lock();
        let Some(entries) = state.active.get_mut(id) else {
            return;
        };
        entries.retain(|(active_token, _)| *active_token != token);
        if entries.is_empty() {
            state.active.remove(id);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RunningState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn write(output: &Mutex<impl Write>, message: &Value) -> io::Result<()> {
    let mut output = output.lock().unwrap_or_else(PoisonError::into_inner);
    writeln!(output, "{message}")?;
    output.flush()
}

fn answer(call: &Call, request: RpcRequest) -> Value {
    let RpcRequest { id, method, params } = request;
    let result = match method.as_str() {
        "initialize" => json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or(PROTOCOL_VERSION),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "kratos", "version": env!("CARGO_PKG_VERSION") },
            "instructions": tools::instructions(call),
        }),
        "ping" => json!({}),
        "tools/list" => match tools::list(call) {
            Ok(tools) => json!({ "tools": tools }),
            Err(error) => return failure(id, INVALID_REQUEST, &error),
        },
        "tools/call" => match serde_json::from_value(params) {
            Ok(tool_call) => tools::call(call, tool_call),
            Err(error) => return failure(id, INVALID_PARAMS, &error.to_string()),
        },
        method => return failure(id, METHOD_NOT_FOUND, &format!("unknown method {method}")),
    };
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn failure(id: Option<RequestId>, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_of_the_wrong_shape_answers_a_json_rpc_error() {
        let client = Client::new("http://127.0.0.1:9").unwrap();
        let caller = Caller::new(client, ThreadId::new("t".to_owned()));
        let input = [
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"arguments":{}}}"#,
            r#"{"jsonrpc":"2.0","id":2}"#,
            "not json",
        ]
        .join("\n");
        let mut output = Vec::new();
        serve(&caller, input.as_bytes(), &mut output).unwrap();

        let mut answers: Vec<(Value, i64)> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .map(|answer| {
                (
                    answer["id"].clone(),
                    answer["error"]["code"].as_i64().unwrap(),
                )
            })
            .collect();
        answers.sort_by_key(|(_, code)| *code);
        assert_eq!(
            answers,
            [
                (Value::Null, PARSE_ERROR),
                (json!(1), INVALID_PARAMS),
                (Value::Null, INVALID_REQUEST),
            ]
        );
    }

    #[test]
    fn duplicate_request_ids_do_not_clobber_or_lose_cancellation() {
        let running = Running::default();
        let id = RequestId::Number(7);
        let (first_token, first_cancel) = running.start(&id);
        let (second_token, second_cancel) = running.start(&id);

        running.finish(&id, first_token);
        running.cancel(&id);
        assert!(!first_cancel.load(Ordering::Relaxed));
        assert!(second_cancel.load(Ordering::Relaxed));

        running.finish(&id, second_token);
        assert!(!running.lock().active.contains_key(&id));
    }
}
