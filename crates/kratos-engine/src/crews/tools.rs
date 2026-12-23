use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex, PoisonError};

use kratos_crews::contract::{
    ChangeContext, Contract, TaskKind, TestReportFormat, other_changes, weakenings,
};
use kratos_crews::findings::{
    DisputeAnswer, FindingRefused, FindingReport, Findings, Review, TrackedFinding,
    parse_stored_finding,
};
use kratos_crews::paths::{RepoPath, ScopePattern};
use kratos_crews::run::Refused;
use kratos_protocol::crews::{
    AgentState, CrewFeedKind, CrewRole, CrewRun, CrewRunId, CrewToolOutcome, CrewToolRequest,
    CrewWork, DecisionQuestion, FindingId, LandingStep, Phase, ProposalId, Round, RunState,
};
use kratos_protocol::{RequiredText, ThreadId};
use kratos_store::{
    ContractWrite, CrewMemberRecord, NewCrewFinding, NewFeedEntry, Store, StoreError,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use crate::crews::contract_change::{ContractProposal, ContractQuestion, listed};
use crate::crews::prompts::END_YOUR_TURN;
use crate::crews::steps::{CrewStep, ReviewPurpose, ReviewStep};
use crate::store_thread::StoreThread;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CrewTool {
    DeclareDone,
    DispatchBuilder,
    DisputeFinding,
    ProposeContractChange,
    SendBack,
    SetContract,
    Ready,
    SubmitReview,
}

impl CrewTool {
    fn name(self) -> &'static str {
        match self {
            CrewTool::DeclareDone => "declare_done",
            CrewTool::DispatchBuilder => "dispatch_builder",
            CrewTool::DisputeFinding => "dispute_finding",
            CrewTool::ProposeContractChange => "propose_contract_change",
            CrewTool::SendBack => "send_back",
            CrewTool::SetContract => "set_contract",
            CrewTool::Ready => "ready",
            CrewTool::SubmitReview => "submit_review",
        }
    }

    fn from_name(name: &str) -> Option<CrewTool> {
        match name {
            "declare_done" => Some(CrewTool::DeclareDone),
            "dispatch_builder" => Some(CrewTool::DispatchBuilder),
            "dispute_finding" => Some(CrewTool::DisputeFinding),
            "propose_contract_change" => Some(CrewTool::ProposeContractChange),
            "send_back" => Some(CrewTool::SendBack),
            "set_contract" => Some(CrewTool::SetContract),
            "ready" => Some(CrewTool::Ready),
            "submit_review" => Some(CrewTool::SubmitReview),
            _ => None,
        }
    }

    fn definition(self) -> Value {
        let (description, schema) = match self {
            CrewTool::DeclareDone => (
                "Declare the crew run ready for the user after review passes.",
                one_string_schema("summary"),
            ),
            CrewTool::DispatchBuilder => (
                "Dispatch the Builder with instructions for the work.",
                one_string_schema("instructions"),
            ),
            CrewTool::DisputeFinding => (
                "Tell the Reviewer why an open blocker is wrong or not worth fixing. The Reviewer has to answer.",
                json!({
                    "type": "object",
                    "required": ["finding_id", "reason"],
                    "additionalProperties": false,
                    "properties": {
                        "finding_id": { "type": "string" },
                        "reason": { "type": "string", "minLength": 1 }
                    }
                }),
            ),
            CrewTool::ProposeContractChange => (
                "Change what must pass. Give only the fields that change; a list replaces the old list. Loosening a check waits for the user.",
                json!({
                    "type": "object",
                    "required": ["reason", "changes"],
                    "additionalProperties": false,
                    "properties": {
                        "reason": { "type": "string", "minLength": 1 },
                        "changes": contract_schema(&[])
                    }
                }),
            ),
            CrewTool::SendBack => (
                "Send the work back to the Builder with review feedback.",
                one_string_schema("feedback"),
            ),
            CrewTool::SetContract => (
                "Record what must pass before this crew run counts as done.",
                contract_schema(&["test_command"]),
            ),
            CrewTool::Ready => (
                "Report that the Builder's round is ready for checks and review.",
                one_string_schema("summary"),
            ),
            CrewTool::SubmitReview => (
                "Submit typed review findings for the current round.",
                submit_review_schema(),
            ),
        };
        json!({ "name": self.name(), "description": description, "inputSchema": schema })
    }
}

const ORCHESTRATOR_TOOLS: [CrewTool; 6] = [
    CrewTool::DeclareDone,
    CrewTool::DispatchBuilder,
    CrewTool::DisputeFinding,
    CrewTool::ProposeContractChange,
    CrewTool::SendBack,
    CrewTool::SetContract,
];
const BUILDER_TOOLS: [CrewTool; 2] = [CrewTool::DisputeFinding, CrewTool::Ready];
const REVIEWER_TOOLS: [CrewTool; 1] = [CrewTool::SubmitReview];

enum PersistOutcome {
    Accepted {
        result: Value,
        action: CrewToolAction,
    },
    Refused {
        error: String,
    },
}

enum MalformedState {
    RetryUsed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrewToolEvent {
    pub run_id: kratos_protocol::crews::CrewRunId,
    pub slot_id: kratos_protocol::crews::RosterSlotId,
    pub role: CrewRole,
    pub thread_id: ThreadId,
    pub action: CrewToolAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CrewToolAction {
    SetContract {
        version: NonZeroU32,
        test_command: String,
    },
    AskContractChange,
    DisputeFinding {
        finding_id: FindingId,
    },
    DispatchBuilder {
        instructions: String,
    },
    DeclareDone {
        summary: String,
    },
    SendBack {
        feedback: String,
    },
    Ready {
        summary: String,
    },
    SubmitReview {
        summary: String,
        finding_ids: Vec<FindingId>,
        findings: Vec<FindingReport>,
        resolved_finding_ids: Vec<FindingId>,
    },
    MalformedFailed {
        tool: String,
        error: String,
    },
}

#[derive(Default)]
struct RunListeners {
    next_id: u64,
    by_run: HashMap<CrewRunId, Vec<(u64, mpsc::UnboundedSender<CrewToolEvent>)>>,
}

pub struct RunToolReceiver {
    run_id: CrewRunId,
    listener_id: u64,
    listeners: Arc<Mutex<RunListeners>>,
    rx: mpsc::UnboundedReceiver<CrewToolEvent>,
}

impl RunToolReceiver {
    pub fn try_recv(&mut self) -> Result<CrewToolEvent, mpsc::error::TryRecvError> {
        self.rx.try_recv()
    }

    pub async fn recv(&mut self) -> Option<CrewToolEvent> {
        self.rx.recv().await
    }
}

impl Drop for RunToolReceiver {
    fn drop(&mut self) {
        let mut listeners = self
            .listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(entries) = listeners.by_run.get_mut(&self.run_id) {
            entries.retain(|(id, _)| *id != self.listener_id);
            if entries.is_empty() {
                listeners.by_run.remove(&self.run_id);
            }
        }
    }
}

pub struct CrewToolRouter {
    retries: Mutex<HashMap<(ThreadId, CrewTool), MalformedState>>,
    listeners: Arc<Mutex<RunListeners>>,
}

impl Default for CrewToolRouter {
    fn default() -> CrewToolRouter {
        CrewToolRouter::new()
    }
}

impl CrewToolRouter {
    pub fn new() -> CrewToolRouter {
        CrewToolRouter {
            retries: Mutex::new(HashMap::new()),
            listeners: Arc::new(Mutex::new(RunListeners::default())),
        }
    }

    pub fn register_run(&self, run_id: CrewRunId) -> RunToolReceiver {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut listeners = self
            .listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let listener_id = listeners.next_id;
        listeners.next_id = listeners.next_id.wrapping_add(1);
        listeners
            .by_run
            .entry(run_id.clone())
            .or_default()
            .push((listener_id, tx));
        RunToolReceiver {
            run_id,
            listener_id,
            listeners: Arc::clone(&self.listeners),
            rx,
        }
    }

    pub(super) fn is_driving(&self, run_id: &CrewRunId) -> bool {
        self.listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .by_run
            .contains_key(run_id)
    }

    pub fn evict_threads(&self, threads: &[ThreadId]) {
        self.retries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(thread_id, _), _| !threads.contains(thread_id));
    }

    pub async fn call(
        &self,
        store: &StoreThread,
        member: &CrewMemberRecord,
        request: CrewToolRequest,
    ) -> Result<CrewToolOutcome, StoreError> {
        let CrewToolRequest { name, arguments } = request;
        let Some(tool) =
            CrewTool::from_name(&name).filter(|tool| role_tools(member.role).contains(tool))
        else {
            return Ok(CrewToolOutcome::Refused {
                error: format!("Crew role `{}` cannot call `{name}`.", member.role.as_str()),
            });
        };
        let lookup_run = member.run_id.clone();
        let stored_run = store.call(move |store| store.crew_run(&lookup_run)).await?;
        if !tool_allowed_in_run(tool, member.role, &stored_run.run) {
            return Ok(CrewToolOutcome::Refused {
                error: format!("Tool `{name}` cannot be called in the run's current step."),
            });
        }
        let parsed = match parse_call(tool, arguments) {
            Ok(parsed) => {
                self.clear_retry(&member.thread_id, tool);
                parsed
            }
            Err(error) => return self.record_malformed(store, member, tool, error).await,
        };
        match persist_call(store, member, parsed).await? {
            PersistOutcome::Accepted { result, action } => {
                self.emit(member, action);
                Ok(CrewToolOutcome::Accepted { result })
            }
            PersistOutcome::Refused { error } => Ok(CrewToolOutcome::Refused { error }),
        }
    }

    fn clear_retry(&self, thread_id: &ThreadId, tool: CrewTool) {
        self.retries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(thread_id.clone(), tool));
    }

    async fn record_malformed(
        &self,
        store: &StoreThread,
        member: &CrewMemberRecord,
        tool: CrewTool,
        error: String,
    ) -> Result<CrewToolOutcome, StoreError> {
        let key = (member.thread_id.clone(), tool);
        let first_attempt = {
            let mut retries = self.retries.lock().unwrap_or_else(PoisonError::into_inner);
            match retries.get(&key) {
                None => {
                    retries.insert(key, MalformedState::RetryUsed);
                    true
                }
                Some(MalformedState::RetryUsed) => {
                    retries.remove(&key);
                    false
                }
            }
        };
        if first_attempt {
            return Ok(CrewToolOutcome::RetryMalformed { error });
        }
        let tool_name = tool.name().to_owned();
        let run_id = member.run_id.clone();
        let entry = NewFeedEntry {
            slot_id: member.slot_id.clone(),
            role: member.role,
            kind: CrewFeedKind::ToolFailed,
            summary: format!("{tool_name} failed after retry: {error}"),
        };
        store
            .call(move |store| store.append_crew_feed(&run_id, &entry).map(drop))
            .await?;
        self.emit(
            member,
            CrewToolAction::MalformedFailed {
                tool: tool_name,
                error: error.clone(),
            },
        );
        Ok(CrewToolOutcome::FailedMalformed { error })
    }

    fn emit(&self, member: &CrewMemberRecord, action: CrewToolAction) {
        let event = CrewToolEvent {
            run_id: member.run_id.clone(),
            slot_id: member.slot_id.clone(),
            role: member.role,
            thread_id: member.thread_id.clone(),
            action,
        };
        let mut listeners = self
            .listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(entries) = listeners.by_run.get_mut(&member.run_id) {
            entries.retain(|(_, tx)| tx.send(event.clone()).is_ok());
            if entries.is_empty() {
                listeners.by_run.remove(&member.run_id);
            }
        }
    }
}

pub fn is_crew_tool(name: &str) -> bool {
    CrewTool::from_name(name).is_some()
}

fn role_tools(role: CrewRole) -> &'static [CrewTool] {
    match role {
        CrewRole::Orchestrator => &ORCHESTRATOR_TOOLS,
        CrewRole::Builder => &BUILDER_TOOLS,
        CrewRole::Reviewer => &REVIEWER_TOOLS,
    }
}

pub fn tools_for_role(role: CrewRole) -> Vec<Value> {
    role_tools(role)
        .iter()
        .copied()
        .map(CrewTool::definition)
        .collect()
}

fn is_deciding(phase: &Phase) -> bool {
    match phase {
        Phase::DecidingAfterReview { decider, .. } => !matches!(
            decider,
            AgentState::NeedsYou(DecisionQuestion::DisputedBlocker(_))
        ),
        Phase::WritingPlan(_)
        | Phase::CheckingBaseBranch(_)
        | Phase::Building { .. }
        | Phase::AutoCheck { .. }
        | Phase::Reviewing { .. }
        | Phase::Landing(_) => false,
    }
}

fn tool_allowed_in_run(tool: CrewTool, role: CrewRole, run: &CrewRun) -> bool {
    let (RunState::NoPrYet(CrewWork::InPhase(phase))
    | RunState::PrOpen {
        work: CrewWork::InPhase(phase),
        ..
    }) = &run.state
    else {
        return false;
    };
    match tool {
        CrewTool::SetContract | CrewTool::DispatchBuilder => {
            matches!(phase, Phase::WritingPlan(_))
        }
        CrewTool::Ready => matches!(
            phase,
            Phase::Building { .. }
                | Phase::Landing(
                    LandingStep::FixingConflictWithMain(_)
                        | LandingStep::FittingFinishLineTestIntoSuite(_)
                )
        ),
        CrewTool::SubmitReview => matches!(phase, Phase::Reviewing { .. }),
        CrewTool::SendBack | CrewTool::DeclareDone | CrewTool::ProposeContractChange => {
            is_deciding(phase)
        }
        CrewTool::DisputeFinding => match role {
            CrewRole::Builder => matches!(phase, Phase::Building { .. }),
            CrewRole::Orchestrator => is_deciding(phase),
            CrewRole::Reviewer => false,
        },
    }
}

fn one_string_schema(field: &str) -> Value {
    json!({
        "type": "object",
        "required": [field],
        "additionalProperties": false,
        "properties": {
            field: { "type": "string", "minLength": 1 }
        }
    })
}

fn contract_schema(required: &[&str]) -> Value {
    let texts = json!({ "type": "array", "items": { "type": "string", "minLength": 1 } });
    json!({
        "type": "object",
        "required": required,
        "additionalProperties": false,
        "properties": {
            "test_command": { "type": "string", "minLength": 1 },
            "task_kind": {
                "type": "string",
                "enum": ["change", "refactor", "no_test"],
                "description": "Defaults to change."
            },
            "pre_checks": texts,
            "test_report": {
                "type": "string",
                "enum": ["pass_or_fail", "cargo_output", "junit_xml", "jest_json", "go_test_json", "dotnet_trx"],
                "description": "How Kratos reads each test's name and result, so it can tell when an old test disappears. Most runners can write junit_xml, which with dotnet_trx also needs test_report_path. The others are read from the command's output unless you set that path. Defaults to pass_or_fail, which fits any runner but reads no names, so list test_files with it."
            },
            "test_report_path": {
                "type": "string",
                "minLength": 1,
                "description": "The file or folder the Test command writes its report to, from the repository root. The Test command itself has to write it there. Kratos deletes the reports in it before and after each run, so name a place used for nothing else, and never one git tracks. If the command writes several reports, name their folder. When you change `test_report` later, give this path again if the new report is also a file."
            },
            "test_files": {
                "type": "array",
                "items": { "type": "string", "minLength": 1 },
                "description": "Patterns such as tests/** for existing files that hold only tests. Kratos undoes the Builder's edits to them. Files the report names are added on their own."
            },
            "min_tests": { "type": "integer", "minimum": 0 },
            "tests_allowed_to_change": {
                "type": "array",
                "items": { "type": "string", "minLength": 1 },
                "description": "Old tests this task has to change. Give a test's name to let it change or disappear, and also its file's path to let that file be edited."
            }
        }
    })
}

fn submit_review_schema() -> Value {
    json!({
        "type": "object",
        "required": ["summary", "findings"],
        "additionalProperties": false,
        "properties": {
            "summary": { "type": "string", "minLength": 1 },
            "findings": {
                "type": "array",
                "items": finding_schema()
            },
            "resolved_finding_ids": {
                "type": "array",
                "items": { "type": "string" }
            },
            "dispute_answers": {
                "type": "array",
                "description": "One answer for every disputed blocker.",
                "items": {
                    "type": "object",
                    "required": ["finding_id", "verdict", "reason"],
                    "additionalProperties": false,
                    "properties": {
                        "finding_id": { "type": "string" },
                        "verdict": { "enum": ["withdraw", "keep"] },
                        "reason": { "type": "string", "minLength": 1 }
                    }
                }
            }
        }
    })
}

fn finding_schema() -> Value {
    json!({
        "type": "object",
        "required": ["severity", "kind", "class", "location", "problem", "evidence", "fixed_when", "probes"],
        "additionalProperties": false,
        "properties": {
            "severity": { "enum": ["blocker", "should_fix", "note"] },
            "kind": { "enum": ["bug", "constraint", "requirement", "design"] },
            "class": { "type": "string", "minLength": 1 },
            "location": {
                "type": "object",
                "required": ["path", "line"],
                "additionalProperties": false,
                "properties": {
                    "path": { "type": "string", "minLength": 1 },
                    "line": { "type": "integer", "minimum": 1 }
                }
            },
            "problem": { "type": "string", "minLength": 1 },
            "impact": {
                "type": "string",
                "description": "What goes wrong, and for whom: someone using it, another program that depends on it, or the next developer. A blocker needs it."
            },
            "evidence": { "type": "string", "minLength": 1 },
            "fixed_when": { "type": "string", "minLength": 1 },
            "probes": {
                "type": "array",
                "items": { "type": "string", "minLength": 1 }
            }
        }
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetContractInput {
    test_command: RequiredText,
    #[serde(default)]
    task_kind: TaskKind,
    #[serde(default)]
    pre_checks: Vec<RequiredText>,
    #[serde(default)]
    test_report: TestReportFormat,
    #[serde(default)]
    test_report_path: Option<RepoPath>,
    #[serde(default)]
    test_files: Vec<ScopePattern>,
    #[serde(default)]
    min_tests: u32,
    #[serde(default)]
    tests_allowed_to_change: Vec<RequiredText>,
}

impl SetContractInput {
    fn into_contract(self) -> Result<Contract, String> {
        let texts = |items: Vec<RequiredText>| items.into_iter().map(RequiredText::into_string);
        let contract = Contract {
            test_command: self.test_command.into_string(),
            task_kind: self.task_kind,
            pre_checks: texts(self.pre_checks).collect(),
            test_report: self.test_report,
            test_report_path: self.test_report_path,
            test_files: self.test_files,
            min_tests: self.min_tests,
            tests_allowed_to_change: texts(self.tests_allowed_to_change).collect(),
            finish_line_functions: Vec::new(),
        };
        contract
            .check()
            .map_err(|problem| format!("Invalid arguments: {problem}"))?;
        Ok(contract)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProposeContractChangeInput {
    reason: RequiredText,
    changes: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DispatchBuilderInput {
    instructions: RequiredText,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeclareDoneInput {
    summary: RequiredText,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendBackInput {
    feedback: RequiredText,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadyInput {
    summary: RequiredText,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubmitReviewInput {
    summary: RequiredText,
    findings: Vec<FindingReport>,
    #[serde(default)]
    resolved_finding_ids: Vec<FindingId>,
    #[serde(default)]
    dispute_answers: Vec<DisputeAnswer>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DisputeFindingInput {
    finding_id: FindingId,
    reason: RequiredText,
}

enum ParsedCall {
    SetContract(Contract),
    DispatchBuilder(DispatchBuilderInput),
    Ready(ReadyInput),
    SubmitReview(SubmitReviewInput),
    WhileNoContractQuestion(DecidingCall),
}

enum DecidingCall {
    ProposeContractChange(ProposeContractChangeInput),
    DisputeFinding(DisputeFindingInput),
    DeclareDone(DeclareDoneInput),
    SendBack(SendBackInput),
}

impl DecidingCall {
    fn parse<T: DeserializeOwned>(
        arguments: Value,
        call: impl FnOnce(T) -> DecidingCall,
    ) -> Result<ParsedCall, String> {
        parse_input(arguments).map(|input| ParsedCall::WhileNoContractQuestion(call(input)))
    }
}

fn parse_input<T: DeserializeOwned>(arguments: Value) -> Result<T, String> {
    serde_json::from_value(arguments).map_err(|error| format!("Invalid arguments: {error}"))
}

fn parse_call(tool: CrewTool, arguments: Value) -> Result<ParsedCall, String> {
    match tool {
        CrewTool::SetContract => parse_input(arguments)
            .and_then(SetContractInput::into_contract)
            .map(ParsedCall::SetContract),
        CrewTool::ProposeContractChange => {
            DecidingCall::parse(arguments, DecidingCall::ProposeContractChange)
        }
        CrewTool::DispatchBuilder => parse_input(arguments).map(ParsedCall::DispatchBuilder),
        CrewTool::DisputeFinding => DecidingCall::parse(arguments, DecidingCall::DisputeFinding),
        CrewTool::DeclareDone => DecidingCall::parse(arguments, DecidingCall::DeclareDone),
        CrewTool::SendBack => DecidingCall::parse(arguments, DecidingCall::SendBack),
        CrewTool::Ready => parse_input(arguments).map(ParsedCall::Ready),
        CrewTool::SubmitReview => {
            let input: SubmitReviewInput = parse_input(arguments)?;
            validate_findings(&input.findings)?;
            Ok(ParsedCall::SubmitReview(input))
        }
    }
}

fn validate_findings(findings: &[FindingReport]) -> Result<(), String> {
    for (index, finding) in findings.iter().enumerate() {
        validate_finding(index, finding)?;
    }
    Ok(())
}

fn validate_finding(index: usize, finding: &FindingReport) -> Result<(), String> {
    let required = [
        ("class", finding.class.as_str()),
        ("location.path", finding.location.path.as_str()),
        ("problem", finding.problem.as_str()),
        ("evidence", finding.evidence.as_str()),
        ("fixed_when", finding.fixed_when.as_str()),
    ];
    if let Some((field, _)) = required.iter().find(|(_, value)| value.trim().is_empty()) {
        return Err(format!(
            "Invalid arguments: findings[{index}].{field} must not be blank"
        ));
    }
    if finding.location.line == 0 {
        return Err(format!(
            "Invalid arguments: findings[{index}].location.line must be at least 1"
        ));
    }
    if finding.probes.iter().any(|probe| probe.trim().is_empty()) {
        return Err(format!(
            "Invalid arguments: findings[{index}].probes entries must not be blank"
        ));
    }
    finding
        .check_blocker()
        .map_err(|refused| format!("Invalid arguments: findings[{index}]: {refused}"))
}

async fn persist_call(
    store: &StoreThread,
    member: &CrewMemberRecord,
    parsed: ParsedCall,
) -> Result<PersistOutcome, StoreError> {
    let member = member.clone();
    store
        .call(move |store| match parsed {
            ParsedCall::SetContract(contract) => {
                let summary = contract.test_command.clone();
                save_contract(store, &member, contract, &summary).map(accepted_outcome)
            }
            ParsedCall::WhileNoContractQuestion(call) => {
                persist_deciding_call(store, &member, call)
            }
            ParsedCall::DispatchBuilder(input) => persist_simple_feed(
                store,
                &member,
                CrewFeedKind::DispatchBuilder,
                input.instructions,
                |instructions| CrewToolAction::DispatchBuilder { instructions },
            )
            .map(accepted_outcome),
            ParsedCall::Ready(input) => persist_simple_feed(
                store,
                &member,
                CrewFeedKind::Ready,
                input.summary,
                |summary| CrewToolAction::Ready { summary },
            )
            .map(accepted_outcome),
            ParsedCall::SubmitReview(input) => persist_submit_review(store, &member, input),
        })
        .await
}

fn persist_deciding_call(
    store: &mut Store,
    member: &CrewMemberRecord,
    call: DecidingCall,
) -> Result<PersistOutcome, StoreError> {
    if contract_question_is_open(store, &member.run_id)? {
        return Ok(PersistOutcome::Refused {
            error: format!("The user has not answered your contract question yet. {END_YOUR_TURN}"),
        });
    }
    match call {
        DecidingCall::ProposeContractChange(input) => persist_contract_change(store, member, input),
        DecidingCall::DisputeFinding(input) => persist_dispute(store, member, input),
        DecidingCall::DeclareDone(input) => persist_declare_done(store, member, input),
        DecidingCall::SendBack(input) => persist_simple_feed(
            store,
            member,
            CrewFeedKind::SendBack,
            input.feedback,
            |feedback| CrewToolAction::SendBack { feedback },
        )
        .map(accepted_outcome),
    }
}

fn accepted_outcome((result, action): (Value, CrewToolAction)) -> PersistOutcome {
    PersistOutcome::Accepted { result, action }
}

fn persist_declare_done(
    store: &mut Store,
    member: &CrewMemberRecord,
    input: DeclareDoneInput,
) -> Result<PersistOutcome, StoreError> {
    let stored_run = store.crew_run(&member.run_id)?;
    if !tool_allowed_in_run(CrewTool::DeclareDone, member.role, &stored_run.run) {
        return Ok(PersistOutcome::Refused {
            error: "Tool `declare_done` cannot be called in the run's current step.".to_owned(),
        });
    }
    let blockers: Vec<String> = saved_findings(store, &member.run_id)?
        .open_blockers()
        .iter()
        .map(ToString::to_string)
        .collect();
    if !blockers.is_empty() {
        return Ok(PersistOutcome::Refused {
            error: format!(
                "Cannot declare done while blocker(s) remain open: {}. Call send_back, or dispute_finding if a blocker is wrong.",
                blockers.join(", ")
            ),
        });
    }
    persist_simple_feed(
        store,
        member,
        CrewFeedKind::DeclareDone,
        input.summary,
        |summary| CrewToolAction::DeclareDone { summary },
    )
    .map(accepted_outcome)
}

pub(super) fn saved_findings(store: &Store, run_id: &CrewRunId) -> Result<Findings, StoreError> {
    store
        .crew_findings(run_id)?
        .into_iter()
        .map(|record| {
            let stored = parse_stored_finding(&record.payload).map_err(|source| {
                StoreError::UnreadableFinding {
                    finding_id: record.finding_id,
                    source,
                }
            })?;
            let round = record.round;
            Ok((record.finding_id, TrackedFinding { round, stored }))
        })
        .collect()
}

pub(super) fn finding_writes(before: &Findings, after: &Findings) -> Vec<NewCrewFinding> {
    after
        .changed_since(before)
        .map(|(finding_id, tracked)| NewCrewFinding {
            finding_id,
            round: tracked.round,
            payload: json!(tracked.stored),
        })
        .collect()
}

fn persist_dispute(
    store: &mut Store,
    member: &CrewMemberRecord,
    input: DisputeFindingInput,
) -> Result<PersistOutcome, StoreError> {
    let round = current_round(&store.crew_run(&member.run_id)?.run);
    let finding_id = input.finding_id;
    let reason = input.reason.into_string();
    let summary = format!("Disputes {finding_id}: {reason}");
    let before = saved_findings(store, &member.run_id)?;
    let mut after = before.clone();
    if let Err(refused) = after.dispute(finding_id, round, member.role, reason) {
        return Ok(refused_finding(&refused));
    }
    save_findings(
        store,
        member,
        (&before, &after),
        CrewFeedKind::DisputeFinding,
        summary,
    )?;
    let next = match member.role {
        CrewRole::Orchestrator => {
            "The Reviewer answers next. If other work has to change now, also call `send_back`. Then end your turn."
        }
        CrewRole::Builder | CrewRole::Reviewer => {
            "The Reviewer answers in the next review. Finish your other work, then call `ready`."
        }
    };
    Ok(PersistOutcome::Accepted {
        result: json!({ "status": "accepted", "next": next }),
        action: CrewToolAction::DisputeFinding { finding_id },
    })
}

fn refused_finding(refused: &FindingRefused) -> PersistOutcome {
    PersistOutcome::Refused {
        error: refused.to_string(),
    }
}

fn save_findings(
    store: &mut Store,
    member: &CrewMemberRecord,
    (before, after): (&Findings, &Findings),
    kind: CrewFeedKind,
    summary: String,
) -> Result<(), StoreError> {
    let entry = NewFeedEntry {
        slot_id: member.slot_id.clone(),
        role: member.role,
        kind,
        summary,
    };
    store.save_crew_findings(&member.run_id, &finding_writes(before, after), &entry)
}

fn persist_contract_change(
    store: &mut Store,
    member: &CrewMemberRecord,
    input: ProposeContractChangeInput,
) -> Result<PersistOutcome, StoreError> {
    let Some(current) = latest_contract(store, &member.run_id)? else {
        return Ok(PersistOutcome::Refused {
            error: "This crew has no contract that can be changed.".to_owned(),
        });
    };
    let contract = match changed_contract(&current, input.changes) {
        Ok(contract) => contract,
        Err(error) => return Ok(PersistOutcome::Refused { error }),
    };
    let weakenings = weakenings(&current, &contract, ChangeContext::BuildingWithoutUserNote);
    let other_changes = other_changes(&current, &contract);
    if weakenings.is_empty() {
        if other_changes.is_empty() {
            return Ok(PersistOutcome::Refused {
                error: "That changes nothing in the contract.".to_owned(),
            });
        }
        let summary = listed(&other_changes);
        return save_contract(store, member, contract, &summary).map(accepted_outcome);
    }
    let Ok(CrewStep::Decide(decision)) =
        serde_json::from_value(store.crew_step(&member.run_id)?.step)
    else {
        return Ok(PersistOutcome::Refused {
            error: "The contract can only be loosened while you decide after a review.".to_owned(),
        });
    };
    let proposal = ContractProposal {
        id: ProposalId::new(uuid::Uuid::new_v4().to_string()),
        contract,
        reason: input.reason.into_string(),
        weakenings,
        other_changes,
    };
    let entry = NewFeedEntry {
        slot_id: member.slot_id.clone(),
        role: member.role,
        kind: CrewFeedKind::QuestionAsked,
        summary: proposal.question(),
    };
    let waiting = json!(CrewStep::AskAboutContract(Box::new(ContractQuestion {
        proposal,
        decision,
    })));
    let saved = store.change_crew_contract(
        &member.run_id,
        &waiting,
        &ContractWrite::NoNewVersion,
        &entry,
        |run| Ok::<_, Refused>(run.clone()),
    )?;
    if let Err(refused) = saved {
        return Ok(PersistOutcome::Refused {
            error: refused.to_string(),
        });
    }
    Ok(PersistOutcome::Accepted {
        result: json!({
            "status": "waiting_for_user",
            "message": format!("This loosens a check, so the user decides. {END_YOUR_TURN}"),
        }),
        action: CrewToolAction::AskContractChange,
    })
}

fn contract_question_is_open(store: &Store, run_id: &CrewRunId) -> Result<bool, StoreError> {
    let step = serde_json::from_value(store.crew_step(run_id)?.step);
    Ok(matches!(step, Ok(CrewStep::AskAboutContract(_))))
}

fn is_answering_disputes(store: &Store, run_id: &CrewRunId) -> Result<bool, StoreError> {
    let step = serde_json::from_value(store.crew_step(run_id)?.step);
    Ok(matches!(
        step,
        Ok(CrewStep::Review(ReviewStep {
            purpose: ReviewPurpose::AnswerDisputes,
            ..
        }))
    ))
}

fn changed_contract(current: &Contract, changes: Map<String, Value>) -> Result<Contract, String> {
    let before = Contract {
        finish_line_functions: Vec::new(),
        ..current.clone()
    };
    let mut fields: Map<String, Value> =
        serde_json::from_value(json!(before)).map_err(|error| error.to_string())?;
    fields.remove("finish_line_functions");
    if changes.contains_key("test_report") {
        fields.remove("test_report_path");
    }
    fields.extend(changes);
    let input: SetContractInput = serde_json::from_value(Value::Object(fields))
        .map_err(|error| format!("Invalid arguments: {error}"))?;
    Ok(Contract {
        finish_line_functions: current.finish_line_functions.clone(),
        ..input.into_contract()?
    })
}

const NOTHING_LOCKED: &str = "No old tests are locked. If this project already has tests, call `set_contract` again with a `test_report` that fits its runner, or list their files in `test_files`.";

const FILES_MAY_NOT_BE_LOCKED: &str = "Old tests have to keep passing, but this report may not say which files hold them, so Kratos may miss edits that weaken them. List those files in `test_files`.";

fn lock_note(contract: &Contract) -> Option<&'static str> {
    if !contract.test_files.is_empty() {
        return None;
    }
    match contract.test_report {
        TestReportFormat::PassOrFail => Some(NOTHING_LOCKED),
        TestReportFormat::JunitXml | TestReportFormat::GoTestJson | TestReportFormat::DotnetTrx => {
            Some(FILES_MAY_NOT_BE_LOCKED)
        }
        TestReportFormat::CargoOutput | TestReportFormat::JestJson => None,
    }
}

pub(super) fn latest_contract(
    store: &Store,
    run_id: &CrewRunId,
) -> Result<Option<Contract>, StoreError> {
    let versions = store.contract_versions(run_id)?;
    Ok(versions
        .last()
        .and_then(|saved| serde_json::from_value(saved.contract.clone()).ok()))
}

fn save_contract(
    store: &mut Store,
    member: &CrewMemberRecord,
    contract: Contract,
    summary: &str,
) -> Result<(Value, CrewToolAction), StoreError> {
    let saved = store.record_contract_version(&member.run_id, &json!(contract))?;
    append_feed(store, member, CrewFeedKind::SetContract, summary)?;
    let mut result = json!({
        "status": "accepted",
        "version": saved.version.get(),
        "test_command": contract.test_command,
    });
    if let Some(note) = lock_note(&contract) {
        result["note"] = json!(note);
    }
    let test_command = contract.test_command;
    let action = CrewToolAction::SetContract {
        version: saved.version,
        test_command,
    };
    Ok((result, action))
}

fn persist_simple_feed(
    store: &mut Store,
    member: &CrewMemberRecord,
    kind: CrewFeedKind,
    text: RequiredText,
    make_action: fn(String) -> CrewToolAction,
) -> Result<(Value, CrewToolAction), StoreError> {
    append_feed(store, member, kind, text.as_str())?;
    Ok((
        json!({ "status": "accepted", "next": END_YOUR_TURN }),
        make_action(text.into_string()),
    ))
}

fn persist_submit_review(
    store: &mut Store,
    member: &CrewMemberRecord,
    input: SubmitReviewInput,
) -> Result<PersistOutcome, StoreError> {
    let answering = is_answering_disputes(store, &member.run_id)?;
    if answering && !(input.findings.is_empty() && input.resolved_finding_ids.is_empty()) {
        return Ok(PersistOutcome::Refused {
            error: "Nothing changed since your last review, so only answer the disputes here. Leave `findings` and `resolved_finding_ids` empty, and describe any new problem in `summary`.".to_owned(),
        });
    }
    let round = current_round(&store.crew_run(&member.run_id)?.run);
    let before = saved_findings(store, &member.run_id)?;
    let mut after = before.clone();
    let review = Review {
        reports: input.findings.clone(),
        fixed: input.resolved_finding_ids.clone(),
        dispute_answers: input.dispute_answers,
    };
    let finding_ids = match after.record_review(round, review) {
        Ok(finding_ids) => finding_ids,
        Err(refused) => return Ok(refused_finding(&refused)),
    };
    let summary = input.summary.into_string();
    save_findings(
        store,
        member,
        (&before, &after),
        CrewFeedKind::SubmitReview,
        summary.clone(),
    )?;
    let result = json!({
        "status": "accepted",
        "finding_ids": finding_ids,
        "open_blockers": after.open_blockers().len(),
        "next": END_YOUR_TURN,
    });
    let action = CrewToolAction::SubmitReview {
        summary,
        finding_ids,
        findings: input.findings,
        resolved_finding_ids: input.resolved_finding_ids,
    };
    Ok(PersistOutcome::Accepted { result, action })
}

fn append_feed(
    store: &mut Store,
    member: &CrewMemberRecord,
    kind: CrewFeedKind,
    summary: &str,
) -> Result<(), StoreError> {
    store
        .append_crew_feed(
            &member.run_id,
            &NewFeedEntry {
                slot_id: member.slot_id.clone(),
                role: member.role,
                kind,
                summary: summary.to_owned(),
            },
        )
        .map(drop)
}

pub(super) fn current_round(run: &CrewRun) -> Round {
    let work = match &run.state {
        RunState::NoPrYet(work) | RunState::PrOpen { work, .. } => work,
        RunState::WaitingForOtherCrewPr { .. }
        | RunState::PrMerged { .. }
        | RunState::Ended { .. } => return Round::FIRST,
    };
    let (CrewWork::InPhase(phase) | CrewWork::PausedByRestart { phase }) = work else {
        return Round::FIRST;
    };
    match phase {
        Phase::Building { round, .. }
        | Phase::AutoCheck { round, .. }
        | Phase::Reviewing { round, .. }
        | Phase::DecidingAfterReview { round, .. } => *round,
        Phase::WritingPlan(_) | Phase::CheckingBaseBranch(_) | Phase::Landing(_) => Round::FIRST,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_crews::findings::{Kind, Severity};

    fn sample_finding_value() -> Value {
        json!({
            "severity": Severity::Blocker,
            "kind": Kind::Bug,
            "class": "logic",
            "location": { "path": "src/lib.rs", "line": 3 },
            "problem": "off by one",
            "evidence": "test failed",
            "impact": "the next developer reads a wrong total",
            "fixed_when": "test passes",
            "probes": ["cargo test"]
        })
    }

    #[test]
    fn every_crew_tool_schema_matches_its_parser() {
        let cases = [
            ("declare_done", json!({ "summary": "done" })),
            ("dispatch_builder", json!({ "instructions": "do it" })),
            (
                "dispute_finding",
                json!({ "finding_id": "F1", "reason": "it is right" }),
            ),
            (
                "propose_contract_change",
                json!({ "reason": "why", "changes": { "test_command": "cargo test" } }),
            ),
            ("send_back", json!({ "feedback": "fix it" })),
            ("set_contract", json!({ "test_command": "cargo test" })),
            ("ready", json!({ "summary": "ready" })),
            (
                "submit_review",
                json!({
                    "summary": "reviewed",
                    "findings": [sample_finding_value()],
                    "resolved_finding_ids": ["F1"],
                    "dispute_answers": [
                        { "finding_id": "F2", "verdict": "keep", "reason": "still wrong" }
                    ]
                }),
            ),
        ];
        for role in CrewRole::ALL {
            for tool in tools_for_role(role) {
                let name = tool["name"].as_str().unwrap();
                let crew_tool = CrewTool::from_name(name).unwrap();
                let valid = cases
                    .iter()
                    .find(|(case_name, _)| *case_name == name)
                    .map(|(_, value)| value.clone())
                    .unwrap();
                assert!(is_crew_tool(name));
                assert!(parse_call(crew_tool, valid).is_ok(), "{name} should parse");

                let schema = &tool["inputSchema"];
                let required = schema["required"].as_array().unwrap();
                for field in required {
                    let field_name = field.as_str().unwrap();
                    let mut missing = cases
                        .iter()
                        .find(|(case_name, _)| *case_name == name)
                        .unwrap()
                        .1
                        .clone();
                    missing.as_object_mut().unwrap().remove(field_name);
                    assert!(
                        parse_call(crew_tool, missing).is_err(),
                        "{name} missing {field_name} must fail"
                    );
                }

                let mut extra = cases
                    .iter()
                    .find(|(case_name, _)| *case_name == name)
                    .unwrap()
                    .1
                    .clone();
                extra
                    .as_object_mut()
                    .unwrap()
                    .insert("unexpected".to_owned(), json!(true));
                assert!(
                    parse_call(crew_tool, extra).is_err(),
                    "{name} extra must fail"
                );
            }
        }
    }

    fn fake_member(run_id: &str, thread_id: &str) -> CrewMemberRecord {
        CrewMemberRecord {
            run_id: CrewRunId::new(run_id.to_owned()),
            slot_id: kratos_protocol::crews::RosterSlotId::new("builder".to_owned()),
            role: CrewRole::Builder,
            thread_id: ThreadId::new(thread_id.to_owned()),
            created_at: kratos_protocol::Timestamp::now().unwrap(),
        }
    }

    #[test]
    fn per_run_receiver_isolates_runs_and_delivers_all_events() {
        let router = CrewToolRouter::new();
        let run_a = CrewRunId::new("run-a".to_owned());
        let mut rx_a = router.register_run(run_a.clone());
        let member_a = fake_member("run-a", "thread-a");
        let member_b = fake_member("run-b", "thread-b");

        router.emit(
            &member_a,
            CrewToolAction::Ready {
                summary: "ready a".to_owned(),
            },
        );
        for i in 0..256 {
            router.emit(
                &member_b,
                CrewToolAction::Ready {
                    summary: format!("noise {i}"),
                },
            );
        }

        let received = rx_a.try_recv().expect("run-a event must not be dropped");
        assert_eq!(received.run_id, run_a);
        assert_eq!(
            received.action,
            CrewToolAction::Ready {
                summary: "ready a".to_owned()
            }
        );
        assert!(rx_a.try_recv().is_err());
        drop(rx_a);
        assert!(
            !router.listeners.lock().unwrap().by_run.contains_key(&run_a),
            "dropping RunToolReceiver must unregister its listener"
        );
    }

    #[test]
    fn evict_threads_clears_retry_state_for_finished_run() {
        let router = CrewToolRouter::new();
        let t1 = ThreadId::new("thread-1".to_owned());
        let t2 = ThreadId::new("thread-2".to_owned());
        {
            let mut retries = router.retries.lock().unwrap();
            retries.insert((t1.clone(), CrewTool::Ready), MalformedState::RetryUsed);
            retries.insert((t2.clone(), CrewTool::Ready), MalformedState::RetryUsed);
        }
        router.evict_threads(std::slice::from_ref(&t1));
        let retries = router.retries.lock().unwrap();
        assert!(!retries.contains_key(&(t1, CrewTool::Ready)));
        assert!(retries.contains_key(&(t2, CrewTool::Ready)));
    }
}
