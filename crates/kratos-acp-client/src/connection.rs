use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kratos_process::output::Line;
use kratos_process::{OwnedChild, StdoutReader, Transport, TransportLease, WriteQueue};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use crate::PROTOCOL_VERSION;
use crate::protocol::{
    Initialized, NewSession, PermissionRequest, PromptBlock, PromptReply, SessionId, SessionNotice,
    SessionSettings, SessionUpdate, StopReason,
};

const INCOMING_CAPACITY: usize = 256;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;

#[derive(Clone, Debug)]
pub struct Launch {
    pub agent_name: String,
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub env_remove: Vec<OsString>,
    pub env_set: Vec<(OsString, OsString)>,
    pub request_timeout: Duration,
    pub close_timeout: Duration,
    pub max_line_bytes: usize,
}

impl Launch {
    #[must_use]
    pub fn new(agent_name: &str, program: PathBuf, cwd: PathBuf) -> Self {
        Self {
            agent_name: agent_name.to_owned(),
            program,
            cwd,
            args: Vec::new(),
            env_remove: Vec::new(),
            env_set: Vec::new(),
            request_timeout: Duration::from_secs(30),
            close_timeout: Duration::from_secs(5),
            max_line_bytes: kratos_process::MAX_LINE_BYTES,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exit {
    pub agent_name: String,
    pub code: Option<i32>,
    pub stderr: Vec<String>,
}

impl fmt::Display for Exit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.code {
            Some(code) => write!(formatter, "{} exited (code {code})", self.agent_name)?,
            None => write!(formatter, "{} exited (code unknown)", self.agent_name)?,
        }
        if let Some(last) = self.stderr.last() {
            write!(formatter, ": {last}")?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromptId(i64);

#[derive(Debug)]
pub enum Incoming {
    Update {
        session_id: SessionId,
        update: SessionUpdate,
    },
    Permission(PermissionAsk),
    PromptEnded {
        session_id: SessionId,
        prompt_id: PromptId,
        outcome: Result<StopReason, RequestError>,
    },
    Unreadable {
        method: String,
        error: String,
    },
    Exited(Exit),
}

#[derive(Debug)]
pub struct PermissionAsk {
    pub request: PermissionRequest,
    responder: Option<Responder>,
}

impl PermissionAsk {
    pub fn choose(mut self, option_id: &str) -> bool {
        let offered = self
            .request
            .options
            .iter()
            .any(|option| option.option_id == option_id);
        if !offered {
            return false;
        }
        self.responder.take().is_some_and(|responder| {
            responder.send(&json!({ "outcome": "selected", "optionId": option_id }))
        })
    }

    pub fn cancel(self) {
        drop(self);
    }
}

impl Drop for PermissionAsk {
    fn drop(&mut self) {
        if let Some(responder) = self.responder.take() {
            responder.send(&json!({ "outcome": "cancelled" }));
        }
    }
}

#[derive(Debug)]
struct Responder {
    shared: Arc<Shared>,
    id: Value,
}

impl Responder {
    fn send(self, outcome: &Value) -> bool {
        self.shared
            .write(&json!({ "jsonrpc": "2.0", "id": self.id, "result": { "outcome": outcome } }))
    }
}

#[derive(Clone, Debug)]
pub struct Agent {
    shared: Arc<Shared>,
    _lease: Arc<TransportLease>,
}

#[derive(Debug)]
struct Shared {
    agent_name: String,
    writer: mpsc::UnboundedSender<String>,
    next_id: AtomicI64,
    lifecycle: Mutex<Lifecycle>,
    request_timeout: Duration,
    close_timeout: Duration,
    transport: Transport,
}

#[derive(Debug)]
enum Lifecycle {
    Running { waiting: HashMap<i64, Waiting> },
    Exited(Exit),
}

#[derive(Debug)]
enum Waiting {
    Caller(oneshot::Sender<Result<Value, RequestError>>),
    Prompt(SessionId),
}

impl Shared {
    fn lifecycle(&self) -> MutexGuard<'_, Lifecycle> {
        self.lifecycle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self, message: &Value) -> bool {
        self.writer.send(message.to_string()).is_ok()
    }

    fn exited(&self) -> RequestError {
        RequestError::Exited(match &*self.lifecycle() {
            Lifecycle::Exited(exit) => exit.clone(),
            Lifecycle::Running { .. } => Exit {
                agent_name: self.agent_name.clone(),
                code: None,
                stderr: Vec::new(),
            },
        })
    }

    fn finish(&self, exit: Exit) {
        let ended = std::mem::replace(&mut *self.lifecycle(), Lifecycle::Exited(exit.clone()));
        let Lifecycle::Running { waiting } = ended else {
            return;
        };
        for waiting in waiting.into_values() {
            if let Waiting::Caller(caller) = waiting {
                let _ = caller.send(Err(RequestError::Exited(exit.clone())));
            }
        }
    }

    fn take_waiting(&self, id: i64) -> Option<Waiting> {
        match &mut *self.lifecycle() {
            Lifecycle::Running { waiting } => waiting.remove(&id),
            Lifecycle::Exited(_) => None,
        }
    }

    fn send_request(
        &self,
        method: &str,
        params: &Value,
        sender: Waiting,
    ) -> Result<i64, RequestError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        match &mut *self.lifecycle() {
            Lifecycle::Running { waiting } => waiting.insert(id, sender),
            Lifecycle::Exited(exit) => return Err(RequestError::Exited(exit.clone())),
        };
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        if self.write(&message) {
            return Ok(id);
        }
        self.take_waiting(id);
        Err(self.exited())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RequestError {
    #[error("{message}")]
    Rpc { code: i64, message: String },
    #[error("{method} timed out after {} ms", .after.as_millis())]
    Timeout { method: String, after: Duration },
    #[error("{0}")]
    Exited(Exit),
    #[error("The agent answered {method} with a result this build cannot read: {error}")]
    Unreadable { method: String, error: String },
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("cannot start {}: {source}", .program.display())]
    Spawn {
        program: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{agent_name} did not complete the handshake: {source}")]
    Handshake {
        agent_name: String,
        #[source]
        source: RequestError,
    },
    #[error(
        "{agent_name} speaks version {offered} of the Agent Client Protocol, and Kratos speaks {PROTOCOL_VERSION}"
    )]
    Version { agent_name: String, offered: u16 },
}

pub async fn connect(
    launch: Launch,
) -> Result<(Agent, mpsc::Receiver<Incoming>, Initialized), ConnectError> {
    let cannot_start = |source| ConnectError::Spawn {
        program: launch.program.clone(),
        source,
    };
    let child = spawn(&launch).map_err(cannot_start)?;
    let (writer, writes) = mpsc::unbounded_channel();
    let (incoming_sender, incoming) = mpsc::channel(INCOMING_CAPACITY);
    let (transport, starter) = Transport::prepare();
    let shared = Arc::new(Shared {
        agent_name: launch.agent_name.clone(),
        writer,
        next_id: AtomicI64::new(1),
        lifecycle: Mutex::new(Lifecycle::Running {
            waiting: HashMap::new(),
        }),
        request_timeout: launch.request_timeout,
        close_timeout: launch.close_timeout,
        transport: transport.clone(),
    });
    let on_exit = shared.clone();
    let stdout = starter
        .start(
            child,
            WriteQueue::Unbounded(writes),
            launch.max_line_bytes,
            move |exit| {
                on_exit.finish(Exit {
                    agent_name: on_exit.agent_name.clone(),
                    code: exit.code,
                    stderr: exit.stderr,
                });
            },
        )
        .map_err(cannot_start)?;
    let reader = Reader {
        shared: shared.clone(),
        incoming: incoming_sender,
    };
    tokio::spawn(reader.read(stdout));
    let agent = Agent {
        shared,
        _lease: Arc::new(TransportLease(transport)),
    };
    match agent.initialize(launch.agent_name).await {
        Ok(initialized) => Ok((agent, incoming, initialized)),
        Err(error) => {
            agent.close().await;
            Err(error)
        }
    }
}

fn spawn(launch: &Launch) -> io::Result<OwnedChild> {
    let mut command = Command::new(&launch.program);
    command
        .args(&launch.args)
        .current_dir(&launch.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in &launch.env_remove {
        command.env_remove(name);
    }
    for (name, value) in &launch.env_set {
        command.env(name, value);
    }
    OwnedChild::spawn(command)
}

impl Agent {
    async fn initialize(&self, agent_name: String) -> Result<Initialized, ConnectError> {
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": {
                "fs": { "readTextFile": false, "writeTextFile": false },
                "terminal": false,
            },
            "clientInfo": { "name": "kratos", "version": env!("CARGO_PKG_VERSION") },
        });
        match self.request::<Initialized>("initialize", &params).await {
            Ok(initialized) if initialized.protocol_version == PROTOCOL_VERSION => Ok(initialized),
            Ok(initialized) => Err(ConnectError::Version {
                agent_name,
                offered: initialized.protocol_version,
            }),
            Err(source) => Err(ConnectError::Handshake { agent_name, source }),
        }
    }

    pub async fn new_session(
        &self,
        settings: &SessionSettings,
    ) -> Result<NewSession, RequestError> {
        self.request("session/new", &json!(settings)).await
    }

    pub async fn resume_session(
        &self,
        session_id: &SessionId,
        settings: &SessionSettings,
    ) -> Result<(), RequestError> {
        let mut params = json!(settings);
        params["sessionId"] = json!(session_id);
        self.request::<Value>("session/resume", &params)
            .await
            .map(drop)
    }

    pub async fn close_session(&self, session_id: &SessionId) -> Result<(), RequestError> {
        self.request::<Value>("session/close", &json!({ "sessionId": session_id }))
            .await
            .map(drop)
    }

    pub async fn set_config_option(
        &self,
        session_id: &SessionId,
        config_id: &str,
        value: &str,
    ) -> Result<(), RequestError> {
        let params = json!({ "sessionId": session_id, "configId": config_id, "value": value });
        self.request::<Value>("session/set_config_option", &params)
            .await
            .map(drop)
    }

    pub fn prompt(
        &self,
        session_id: &SessionId,
        prompt: &[PromptBlock],
    ) -> Result<PromptId, RequestError> {
        let params = json!({ "sessionId": session_id, "prompt": prompt });
        self.shared
            .send_request(
                "session/prompt",
                &params,
                Waiting::Prompt(session_id.clone()),
            )
            .map(PromptId)
    }

    pub fn cancel(&self, session_id: &SessionId) -> bool {
        self.shared.write(&json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": session_id },
        }))
    }

    async fn request<R: DeserializeOwned>(
        &self,
        method: &str,
        params: &Value,
    ) -> Result<R, RequestError> {
        let (caller, reply) = oneshot::channel();
        let id = self
            .shared
            .send_request(method, params, Waiting::Caller(caller))?;
        let after = self.shared.request_timeout;
        match tokio::time::timeout(after, reply).await {
            Ok(Ok(outcome)) => read_as(method, outcome?),
            Ok(Err(_dropped)) => Err(self.shared.exited()),
            Err(_elapsed) => {
                self.shared.take_waiting(id);
                Err(RequestError::Timeout {
                    method: method.to_owned(),
                    after,
                })
            }
        }
    }

    pub async fn close(&self) {
        self.shared.transport.shutdown(self.shared.close_timeout);
        let _ = self.shared.transport.wait_exit().await;
    }
}

fn read_as<T: DeserializeOwned>(method: &str, value: Value) -> Result<T, RequestError> {
    serde_json::from_value(value).map_err(|error| RequestError::Unreadable {
        method: method.to_owned(),
        error: error.to_string(),
    })
}

struct Reader {
    shared: Arc<Shared>,
    incoming: mpsc::Sender<Incoming>,
}

impl Reader {
    async fn read(self, mut stdout: StdoutReader) {
        loop {
            match stdout.next_line().await {
                Ok(Line::Data(line)) => {
                    if let Ok(message) = serde_json::from_slice(&line) {
                        self.dispatch(message).await;
                    }
                }
                Ok(Line::Eof) => break,
                Ok(Line::Oversized(bytes)) => {
                    self.give_up(&format!(
                        "a line of {bytes} bytes is more than Kratos reads"
                    ));
                    break;
                }
                Err(error) => {
                    self.give_up(&format!("cannot read its output: {error}"));
                    break;
                }
            }
        }
        let exit = self.shared.transport.wait_exit().await;
        let exit = Exit {
            agent_name: self.shared.agent_name.clone(),
            code: exit.code,
            stderr: exit.stderr,
        };
        self.tell(Incoming::Exited(exit)).await;
    }

    fn give_up(&self, why: &str) {
        eprintln!("{}: {why}", self.shared.agent_name);
        self.shared.transport.shutdown(Duration::ZERO);
    }

    async fn tell(&self, incoming: Incoming) {
        let _ = self.incoming.send(incoming).await;
    }

    async fn dispatch(&self, mut message: Value) {
        let params = message
            .get_mut("params")
            .map(Value::take)
            .unwrap_or_default();
        let method = message["method"].as_str().map(str::to_owned);
        let id = message.get("id").filter(|id| !id.is_null()).cloned();
        match (method, id) {
            (Some(method), Some(id)) => self.agent_request(id, &method, params).await,
            (Some(method), None) => self.notification(method, params).await,
            (None, Some(id)) => self.settle(&id, message).await,
            (None, None) => {}
        }
    }

    async fn notification(&self, method: String, params: Value) {
        if method != "session/update" {
            return;
        }
        let incoming = match serde_json::from_value::<SessionNotice>(params) {
            Ok(notice) => Incoming::Update {
                session_id: notice.session_id,
                update: notice.update,
            },
            Err(error) => Incoming::Unreadable {
                method,
                error: error.to_string(),
            },
        };
        self.tell(incoming).await;
    }

    async fn agent_request(&self, id: Value, method: &str, params: Value) {
        if method != "session/request_permission" {
            let message = format!("Method not handled by Kratos: {method}");
            self.refuse(&id, METHOD_NOT_FOUND, &message);
            return;
        }
        match serde_json::from_value(params) {
            Ok(request) => {
                let responder = Some(Responder {
                    shared: self.shared.clone(),
                    id,
                });
                self.tell(Incoming::Permission(PermissionAsk { request, responder }))
                    .await;
            }
            Err(error) => {
                self.refuse(&id, INVALID_PARAMS, &error.to_string());
                self.tell(Incoming::Unreadable {
                    method: method.to_owned(),
                    error: error.to_string(),
                })
                .await;
            }
        }
    }

    fn refuse(&self, id: &Value, code: i64, message: &str) {
        self.shared.write(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message },
        }));
    }

    async fn settle(&self, id: &Value, message: Value) {
        let Some(id) = id.as_i64() else { return };
        let Some(waiting) = self.shared.take_waiting(id) else {
            return;
        };
        let outcome = reply_outcome(message);
        match waiting {
            Waiting::Caller(caller) => {
                let _ = caller.send(outcome);
            }
            Waiting::Prompt(session_id) => {
                let outcome = outcome
                    .and_then(|reply| read_as::<PromptReply>("session/prompt", reply))
                    .map(|reply| reply.stop_reason);
                self.tell(Incoming::PromptEnded {
                    session_id,
                    prompt_id: PromptId(id),
                    outcome,
                })
                .await;
            }
        }
    }
}

fn reply_outcome(mut message: Value) -> Result<Value, RequestError> {
    let Some(error) = message.get("error") else {
        return Ok(message
            .get_mut("result")
            .map(Value::take)
            .unwrap_or_default());
    };
    Err(RequestError::Rpc {
        code: error["code"].as_i64().unwrap_or(INTERNAL_ERROR),
        message: error["message"]
            .as_str()
            .map_or_else(|| error.to_string(), str::to_owned),
    })
}
