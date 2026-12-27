use std::collections::BTreeMap;
use std::time::Duration;

use kratos_api_client::{ApiReply, ClientError};
use kratos_protocol::crews::{CrewToolOutcome, CrewToolRequest, McpToolCatalog};
use kratos_protocol::{
    AnswerQuestion, ApprovalDecision, ApprovalId, AskForReview, CreateThread, DecideApproval,
    Effort, ErrorBody, HelperKind, MessageInput, Permission, Provider, QuestionId, RequiredText,
    SendMessage, Seq, StartHelper, ThreadDetails, ThreadEvent, ThreadId, ThreadSettings,
    WorkspaceId, routes,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{CREW_INSTRUCTIONS, Call, INSTRUCTIONS, MAX_WAIT_SECONDS, transcript, wait};

type Answer = Result<Value, String>;

struct Tool {
    name: &'static str,
    description: &'static str,
    input: fn() -> Value,
    run: fn(&Call, Value) -> Answer,
}

const DEFAULT_WAIT_SECONDS: u64 = 300;

#[rustfmt::skip]
const TOOLS: [Tool; 14] = [
    Tool { name: "whoami", input: no_input, run: whoami,
        description: "Your own thread: its id, title, workspace, and settings." },
    Tool { name: "list_workspaces", input: no_input, run: list_workspaces,
        description: "The workspaces Kratos knows, each a folder threads work in." },
    Tool { name: "list_threads", input: list_threads_input, run: list_threads,
        description: "The threads in a workspace, yours when workspaceId is omitted." },
    Tool { name: "get_thread", input: thread_input, run: get_thread,
        description: "A thread's settings, running turn, queued messages, and the approvals and questions it waits on." },
    Tool { name: "read_thread", input: read_input, run: read_thread,
        description: "A thread's transcript as short lines, newest last. Pass the returned lastSeq as after to read only what is new." },
    Tool { name: "create_thread", input: create_input, run: create_thread,
        description: "Start a new thread, on your own provider and in your own workspace unless you name others. A model has to belong to the provider you pick. Only a Yolo (fullAccess) thread may name another workspace. It gets your permission unless you ask for less." },
    Tool { name: "start_helper", input: helper_input, run: start_helper,
        description: "Start one of Mori's helpers, a reader or a builder. Mori is this app, also called Kratos. A reader reads files and reports, and changes nothing. A builder changes files in its own copy of the project, on its own branch, which starts from your last commit, so commit what it needs first. Its report names the folder and branch, and you check the work and bring it in. Put everything the helper needs in task, because it does not see your conversation. Leave out provider, model and effort unless the user named them, because the user chose them in settings. If the user's words do not match a model exactly, look it up with list_models. If what they named is unavailable, say so instead of picking another. The result comes to you as a message. Send a follow-up with send_message and stop it with stop_thread." },
    Tool { name: "request_review", input: review_input, run: request_review,
        description: "Have the user's reviewer check your work. Use it only when the user asks for a review. It starts when your turn ends, so finish your answer after calling it. The user sees what it finds and decides what gets fixed, or you get the problems as a message. To review one helper's work in its own copy, pass its thread id as helper. Put anything the user wants checked in particular in note." },
    Tool { name: "list_models", input: no_input, run: list_models,
        description: "Every provider's models and the effort levels each one takes." },
    Tool { name: "send_message", input: send_input, run: send_message,
        description: "Send a message to another thread. It starts a turn when the thread is idle and queues otherwise. The message is labelled with your thread's id, and once its agent has it, that thread runs with no more than your permission until the user raises it. Below Yolo, only threads in your own workspace." },
    Tool { name: "wait_for_turn", input: wait_input, run: wait_for_turn,
        description: "Wait until another thread's turn ends, it needs an approval or an answer, or it pauses." },
    Tool { name: "stop_thread", input: thread_input, run: stop_thread,
        description: "Stop another thread's running turn. Below Yolo, only threads in your own workspace." },
    Tool { name: "answer_question", input: answer_input, run: answer_question,
        description: "Answer a question another thread's agent is waiting on (see get_thread). Below Yolo, only threads in your own workspace." },
    Tool { name: "decide_approval", input: decide_input, run: decide_approval,
        description: "Decide an approval another thread waits on. Only a Yolo thread may." },
];

pub(super) fn is_known(name: &str) -> bool {
    TOOLS.iter().any(|tool| tool.name == name)
}

pub(super) fn list(call: &Call) -> Result<Vec<Value>, String> {
    let catalog: McpToolCatalog = parse(call.get(routes::CREW_MCP_TOOLS)?)?;
    match catalog {
        McpToolCatalog::Normal => Ok(normal_tools()),
        McpToolCatalog::Crew { tools, .. } => Ok(tools),
    }
}

pub(super) fn instructions(call: &Call) -> &'static str {
    let catalog = call
        .get(routes::CREW_MCP_TOOLS)
        .and_then(parse::<McpToolCatalog>);
    match catalog {
        Ok(McpToolCatalog::Crew { .. }) => CREW_INSTRUCTIONS,
        Ok(McpToolCatalog::Normal) | Err(_) => INSTRUCTIONS,
    }
}

fn normal_tools() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|tool| {
            json!({ "name": tool.name, "description": tool.description,
                    "inputSchema": (tool.input)() })
        })
        .collect()
}

#[derive(Deserialize)]
pub(crate) struct ToolCall {
    name: String,
    arguments: Option<Value>,
}

pub(super) fn call(call: &Call, ToolCall { name, arguments }: ToolCall) -> Value {
    let arguments = arguments.unwrap_or_else(|| json!({}));
    let answer = if let Some(tool) = TOOLS.iter().find(|tool| tool.name == name) {
        (tool.run)(call, arguments)
    } else if crate::crews::is_crew_tool(&name) {
        crew_tool(call, name, arguments)
    } else {
        Err(format!("Kratos has no tool named {name}"))
    };
    let (text, refused) = match answer {
        Ok(value) => (value.to_string(), false),
        Err(refusal) => (refusal, true),
    };
    json!({ "content": [{ "type": "text", "text": text }], "isError": refused })
}

fn crew_tool(call: &Call, name: String, arguments: Value) -> Answer {
    let outcome: CrewToolOutcome =
        parse(call.post(routes::CREW_MCP_CALL, &CrewToolRequest { name, arguments })?)?;
    match outcome {
        CrewToolOutcome::Accepted { result } => Ok(result),
        CrewToolOutcome::RetryMalformed { error } => Err(json!({
            "status": "retry_malformed",
            "retriesRemaining": 1,
            "error": error,
        })
        .to_string()),
        CrewToolOutcome::FailedMalformed { error } => Err(json!({
            "status": "failed_malformed",
            "retriesRemaining": 0,
            "error": error,
        })
        .to_string()),
        CrewToolOutcome::Refused { error } => Err(error),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArguments {}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OnThread {
    thread_id: ThreadId,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct InWorkspace {
    workspace_id: Option<RequiredText>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadArguments {
    thread_id: ThreadId,
    after: Option<Seq>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateArguments {
    title: RequiredText,
    provider: Option<Provider>,
    workspace_id: Option<RequiredText>,
    permission: Option<Permission>,
    plan_mode: Option<bool>,
    model: Option<RequiredText>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SendArguments {
    thread_id: ThreadId,
    text: RequiredText,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WaitArguments {
    thread_id: ThreadId,
    timeout_seconds: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AnswerArguments {
    question_id: RequiredText,
    answers: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DecideArguments {
    approval_id: RequiredText,
    decision: ApprovalDecision,
}

fn parse_arguments<T: DeserializeOwned>(arguments: Value) -> Result<T, String> {
    serde_json::from_value(arguments).map_err(|error| format!("Invalid arguments: {error}"))
}

fn whoami(call: &Call, arguments: Value) -> Answer {
    let NoArguments {} = parse_arguments(arguments)?;
    call.get(&routes::thread(&call.caller.thread_id))
}

fn list_workspaces(call: &Call, arguments: Value) -> Answer {
    let NoArguments {} = parse_arguments(arguments)?;
    call.get(routes::WORKSPACES)
}

fn list_threads(call: &Call, arguments: Value) -> Answer {
    let InWorkspace { workspace_id } = parse_arguments(arguments)?;
    let workspace = match workspace_id {
        Some(id) => WorkspaceId::new(id.into_string()),
        None => me(call)?.thread.workspace_id,
    };
    call.get(&routes::threads_in(&workspace))
}

fn get_thread(call: &Call, arguments: Value) -> Answer {
    let OnThread { thread_id } = parse_arguments(arguments)?;
    call.get(&routes::thread(&thread_id))
}

fn read_thread(call: &Call, arguments: Value) -> Answer {
    let ReadArguments { thread_id, after } = parse_arguments(arguments)?;
    let (events, last) = events_after(call, &thread_id, after.unwrap_or(Seq::BEFORE_FIRST))?;
    let lines: Vec<String> = events
        .iter()
        .filter_map(|event| transcript::line(&event.event))
        .collect();
    Ok(json!({ "lastSeq": last, "transcript": transcript::newest(&lines) }))
}

fn create_thread(call: &Call, arguments: Value) -> Answer {
    let request: CreateArguments = parse_arguments(arguments)?;
    let me = me(call)?;
    let settings = ThreadSettings {
        permission: request.permission.unwrap_or(me.settings.permission),
        plan_mode: request.plan_mode.unwrap_or(me.settings.plan_mode),
        model: request.model,
        ..ThreadSettings::default()
    };
    let workspace_id = match request.workspace_id {
        Some(id) => WorkspaceId::new(id.into_string()),
        None => me.thread.workspace_id,
    };
    call.post(
        routes::THREADS,
        &CreateThread {
            workspace_id,
            title: request.title,
            provider: request.provider.unwrap_or(me.thread.provider),
            settings: Some(settings),
            place: None,
        },
    )
}

fn start_helper(call: &Call, arguments: Value) -> Answer {
    let request: StartHelper = parse_arguments(arguments)?;
    call.post(routes::HELPERS, &request)
}

fn request_review(call: &Call, arguments: Value) -> Answer {
    let request: AskForReview = parse_arguments(arguments)?;
    call.post(routes::REVIEWS, &request)
}

fn list_models(call: &Call, arguments: Value) -> Answer {
    let NoArguments {} = parse_arguments(arguments)?;
    call.get(routes::MODELS)
}

fn send_message(call: &Call, arguments: Value) -> Answer {
    let SendArguments { thread_id, text } = parse_arguments(arguments)?;
    call.post(
        &routes::thread_messages(&thread_id),
        &SendMessage {
            message_id: None,
            input: vec![MessageInput::Text { text }],
        },
    )
}

fn wait_for_turn(call: &Call, arguments: Value) -> Answer {
    let WaitArguments {
        thread_id,
        timeout_seconds,
    } = parse_arguments(arguments)?;
    if thread_id == call.caller.thread_id {
        return Err("Your own turn cannot end while you wait for it.".to_owned());
    }
    let seconds = timeout_seconds.unwrap_or(DEFAULT_WAIT_SECONDS);
    if !(1..=MAX_WAIT_SECONDS).contains(&seconds) {
        return Err(format!(
            "Invalid arguments: timeoutSeconds must be 1 to {MAX_WAIT_SECONDS}"
        ));
    }
    let details: ThreadDetails = parse(call.get(&routes::thread(&thread_id))?)?;
    let outcome = wait::wait(call, thread_id, details, Duration::from_secs(seconds))?;
    Ok(serde_json::to_value(outcome).expect("a wait outcome serializes"))
}

fn stop_thread(call: &Call, arguments: Value) -> Answer {
    let OnThread { thread_id } = parse_arguments(arguments)?;
    call.post(&routes::thread_stop(&thread_id), &json!({}))
}

fn answer_question(call: &Call, arguments: Value) -> Answer {
    let AnswerArguments {
        question_id,
        answers,
    } = parse_arguments(arguments)?;
    call.post(
        &routes::question(&QuestionId::new(question_id.into_string())),
        &AnswerQuestion { answers },
    )
}

fn decide_approval(call: &Call, arguments: Value) -> Answer {
    let DecideArguments {
        approval_id,
        decision,
    } = parse_arguments(arguments)?;
    call.post(
        &routes::approval(&ApprovalId::new(approval_id.into_string())),
        &DecideApproval { decision },
    )
}

fn me(call: &Call) -> Result<ThreadDetails, String> {
    parse(call.get(&routes::thread(&call.caller.thread_id))?)
}

fn events_after(
    call: &Call,
    thread_id: &ThreadId,
    after: Seq,
) -> Result<(Vec<ThreadEvent>, Seq), String> {
    let mut events = Vec::new();
    let mut last = after;
    loop {
        let page: Vec<ThreadEvent> =
            parse(call.get(&routes::thread_events_after(thread_id, last))?)?;
        let Some(newest) = page.last() else {
            return Ok((events, last));
        };
        last = newest.seq;
        events.extend(page);
    }
}

impl Call<'_> {
    fn get(&self, path: &str) -> Answer {
        reply_body(self.caller.client.get(path))
    }

    fn post(&self, path: &str, body: &impl Serialize) -> Answer {
        reply_body(self.caller.client.post(path, body))
    }
}

fn reply_body(reply: Result<ApiReply, ClientError>) -> Answer {
    let reply = reply.map_err(|error| format!("Kratos is unreachable: {error}"))?;
    if (200..300).contains(&reply.status) {
        return Ok(reply.body);
    }
    let reason = match ErrorBody::deserialize(&reply.body) {
        Ok(ErrorBody { error }) => error,
        Err(_) => reply.body.to_string(),
    };
    Err(format!("Kratos refused ({}): {reason}", reply.status))
}

fn parse<T: DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value)
        .map_err(|error| format!("Kratos sent an answer this server cannot read: {error}"))
}

fn no_input() -> Value {
    json!({ "type": "object", "properties": {}, "additionalProperties": false })
}

fn thread_input() -> Value {
    json!({ "type": "object", "required": ["threadId"], "additionalProperties": false,
            "properties": { "threadId": { "type": "string" } } })
}

fn list_threads_input() -> Value {
    json!({ "type": "object", "additionalProperties": false,
            "properties": { "workspaceId": { "type": "string" } } })
}

fn read_input() -> Value {
    json!({ "type": "object", "required": ["threadId"], "additionalProperties": false,
            "properties": { "threadId": { "type": "string" },
                            "after": { "type": "integer", "minimum": 0 } } })
}

fn create_input() -> Value {
    json!({ "type": "object", "required": ["title"], "additionalProperties": false,
            "properties": {
                "title": { "type": "string" },
                "provider": { "enum": Provider::ALL },
                "workspaceId": { "type": "string" },
                "permission": { "enum": Permission::ALL },
                "planMode": { "type": "boolean" },
                "model": { "type": "string" } } })
}

fn helper_input() -> Value {
    json!({ "type": "object", "required": ["kind", "name", "task"], "additionalProperties": false,
            "properties": {
                "kind": { "enum": HelperKind::STARTED_BY_AGENTS },
                "name": { "type": "string", "description": "A few words the user sees, such as Check the parser." },
                "task": { "type": "string" },
                "provider": { "enum": Provider::ALL },
                "model": { "type": "string" },
                "effort": { "enum": Effort::ALL } } })
}

fn review_input() -> Value {
    json!({ "type": "object", "additionalProperties": false,
            "properties": { "note": { "type": "string" }, "helper": { "type": "string" } } })
}

fn send_input() -> Value {
    json!({ "type": "object", "required": ["threadId", "text"], "additionalProperties": false,
            "properties": { "threadId": { "type": "string" }, "text": { "type": "string" } } })
}

fn wait_input() -> Value {
    json!({ "type": "object", "required": ["threadId"], "additionalProperties": false,
            "properties": { "threadId": { "type": "string" },
                            "timeoutSeconds": { "type": "integer", "minimum": 1,
                                                "maximum": MAX_WAIT_SECONDS } } })
}

fn answer_input() -> Value {
    json!({ "type": "object", "required": ["questionId", "answers"], "additionalProperties": false,
            "properties": {
                "questionId": { "type": "string" },
                "answers": { "type": "object", "description": "Each question item's id, mapped to the chosen labels or free text.",
                             "additionalProperties": { "type": "array", "items": { "type": "string" } } } } })
}

fn decide_input() -> Value {
    json!({ "type": "object", "required": ["approvalId", "decision"], "additionalProperties": false,
            "properties": {
                "approvalId": { "type": "string" },
                "decision": { "enum": ApprovalDecision::ALL } } })
}

#[cfg(test)]
mod tests {
    use super::*;

    type Parse = fn(Value) -> Result<(), String>;

    const PARSES: [(&str, Parse); 14] = [
        ("whoami", parses::<NoArguments>),
        ("list_workspaces", parses::<NoArguments>),
        ("list_models", parses::<NoArguments>),
        ("list_threads", parses::<InWorkspace>),
        ("get_thread", parses::<OnThread>),
        ("stop_thread", parses::<OnThread>),
        ("read_thread", parses::<ReadArguments>),
        ("create_thread", parses::<CreateArguments>),
        ("start_helper", parses::<StartHelper>),
        ("request_review", parses::<AskForReview>),
        ("send_message", parses::<SendArguments>),
        ("wait_for_turn", parses::<WaitArguments>),
        ("answer_question", parses::<AnswerArguments>),
        ("decide_approval", parses::<DecideArguments>),
    ];

    fn parses<T: DeserializeOwned>(arguments: Value) -> Result<(), String> {
        parse_arguments::<T>(arguments).map(drop)
    }

    fn parse_for(tool: &str, arguments: Value) -> Result<(), String> {
        let Some((_, parse)) = PARSES.iter().find(|(name, _)| *name == tool) else {
            panic!("no arguments struct named for tool {tool}");
        };
        parse(arguments)
    }

    fn samples(schema: &Value) -> Vec<Value> {
        if let Some(values) = schema["enum"].as_array() {
            return values.clone();
        }
        match schema["type"].as_str() {
            Some("string") => vec![json!("x")],
            Some("integer") => vec![schema.get("minimum").cloned().unwrap_or(json!(1))],
            Some("boolean") => vec![json!(true)],
            Some("object") => samples(&schema["additionalProperties"])
                .into_iter()
                .map(|value| json!({ "k": value }))
                .collect(),
            Some("array") => samples(&schema["items"])
                .into_iter()
                .map(|value| json!([value]))
                .collect(),
            other => panic!("no sample for a property of type {other:?}"),
        }
    }

    #[test]
    fn every_tool_schema_describes_the_arguments_its_tool_parses() {
        for tool in &TOOLS {
            let schema = (tool.input)();
            let properties = schema["properties"].as_object().unwrap();
            let required: Vec<&str> = schema["required"]
                .as_array()
                .map(|names| names.iter().map(|name| name.as_str().unwrap()).collect())
                .unwrap_or_default();
            let full: serde_json::Map<String, Value> = properties
                .iter()
                .map(|(name, property)| (name.clone(), samples(property)[0].clone()))
                .collect();
            let minimal: serde_json::Map<String, Value> = full
                .iter()
                .filter(|(name, _)| required.contains(&name.as_str()))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect();
            assert_eq!(minimal.len(), required.len(), "{}: required", tool.name);

            parse_for(tool.name, Value::Object(full.clone()))
                .unwrap_or_else(|error| panic!("{}: every property: {error}", tool.name));
            parse_for(tool.name, Value::Object(minimal.clone()))
                .unwrap_or_else(|error| panic!("{}: required only: {error}", tool.name));
            for (name, property) in properties {
                for sample in samples(property) {
                    let mut arguments = full.clone();
                    arguments.insert(name.clone(), sample.clone());
                    parse_for(tool.name, Value::Object(arguments))
                        .unwrap_or_else(|error| panic!("{}: {name}={sample}: {error}", tool.name));
                }
            }
            for name in &required {
                let mut arguments = minimal.clone();
                arguments.remove(*name);
                assert!(
                    parse_for(tool.name, Value::Object(arguments)).is_err(),
                    "{}: {name} is required by the schema only",
                    tool.name
                );
            }
        }
    }
}
