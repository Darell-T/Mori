use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex, PoisonError};

use kratos_crews::contract::{
    ChangeContext, Contract, TaskKind, TestReportFormat, other_changes, weakenings,
};
use kratos_crews::findings::{FindingReport, FindingStatus, StoredFinding, parse_stored_finding};
use kratos_crews::run::Refused;
use kratos_protocol::crews::{
    CrewFeedKind, CrewRole, CrewRun, CrewRunId, CrewToolOutcome, CrewToolRequest, CrewWork,
    FindingId, LandingStep, Phase, ProposalId, Round, RunState,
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
use crate::crews::steps::CrewStep;
use crate::store_thread::StoreThread;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CrewTool {
    DeclareDone,
    DispatchBuilder,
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
            "propose_contract_change" => Some(CrewTool::ProposeContractChange),
            "send_back" => Some(CrewTool::SendBack),
            "set_contract" => Some(CrewTool::SetContract),
            "ready" => Some(CrewTool::Ready),
            "submit_review" => Some(CrewTool::SubmitReview),
            _ => None,
        }
    }

    fn owner(self) -> CrewRole {
        match self {
            CrewTool::DeclareDone
            | CrewTool::DispatchBuilder
            | CrewTool::ProposeContractChange
            | CrewTool::SendBack
            | CrewTool::SetContract => CrewRole::Orchestrator,
            CrewTool::Ready => CrewRole::Builder,
            CrewTool::SubmitReview => CrewRole::Reviewer,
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

const ORCHESTRATOR_TOOLS: [CrewTool; 5] = [
    CrewTool::DeclareDone,
    CrewTool::DispatchBuilder,
    CrewTool::ProposeContractChange,
    CrewTool::SendBack,
    CrewTool::SetContract,
];
const BUILDER_TOOLS: [CrewTool; 1] = [CrewTool::Ready];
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
        let Some(tool) = CrewTool::from_name(&name).filter(|tool| tool.owner() == member.role)
        else {
            return Ok(CrewToolOutcome::Refused {
                error: format!("Crew role `{}` cannot call `{name}`.", member.role.as_str()),
            });
        };
        let lookup_run = member.run_id.clone();
        let stored_run = store.call(move |store| store.crew_run(&lookup_run)).await?;
        if !tool_allowed_in_run(tool, &stored_run.run) {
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

pub fn tools_for_role(role: CrewRole) -> Vec<Value> {
    let tools: &[CrewTool] = match role {
        CrewRole::Orchestrator => &ORCHESTRATOR_TOOLS,
        CrewRole::Builder => &BUILDER_TOOLS,
        CrewRole::Reviewer => &REVIEWER_TOOLS,
    };
    tools.iter().copied().map(CrewTool::definition).collect()
}

fn tool_allowed_in_run(tool: CrewTool, run: &CrewRun) -> bool {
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
            matches!(phase, Phase::DecidingAfterReview { .. })
        }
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
                "enum": ["cargo_output", "pytest_junit", "jest_json", "go_test_json", "dotnet_trx"],
                "description": "How to read each test's name and result. Defaults to cargo_output."
            },
            "min_tests": { "type": "integer", "minimum": 0 },
            "tests_allowed_to_change": texts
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
            "severity": { "enum": ["important", "pre_existing", "nit"] },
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
    min_tests: u32,
    #[serde(default)]
    tests_allowed_to_change: Vec<RequiredText>,
}

impl SetContractInput {
    fn into_contract(self) -> Contract {
        let texts = |items: Vec<RequiredText>| items.into_iter().map(RequiredText::into_string);
        Contract {
            test_command: self.test_command.into_string(),
            task_kind: self.task_kind,
            pre_checks: texts(self.pre_checks).collect(),
            test_report: self.test_report,
            min_tests: self.min_tests,
            tests_allowed_to_change: texts(self.tests_allowed_to_change).collect(),
            finish_line_functions: Vec::new(),
        }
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
}

enum ParsedCall {
    SetContract(SetContractInput),
    ProposeContractChange(ProposeContractChangeInput),
    DispatchBuilder(DispatchBuilderInput),
    DeclareDone(DeclareDoneInput),
    SendBack(SendBackInput),
    Ready(ReadyInput),
    SubmitReview(SubmitReviewInput),
}

fn parse_input<T: DeserializeOwned>(arguments: Value) -> Result<T, String> {
    serde_json::from_value(arguments).map_err(|error| format!("Invalid arguments: {error}"))
}

fn parse_call(tool: CrewTool, arguments: Value) -> Result<ParsedCall, String> {
    match tool {
        CrewTool::SetContract => parse_input(arguments).map(ParsedCall::SetContract),
        CrewTool::ProposeContractChange => {
            parse_input(arguments).map(ParsedCall::ProposeContractChange)
        }
        CrewTool::DispatchBuilder => parse_input(arguments).map(ParsedCall::DispatchBuilder),
        CrewTool::DeclareDone => parse_input(arguments).map(ParsedCall::DeclareDone),
        CrewTool::SendBack => parse_input(arguments).map(ParsedCall::SendBack),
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
    Ok(())
}

async fn persist_call(
    store: &StoreThread,
    member: &CrewMemberRecord,
    parsed: ParsedCall,
) -> Result<PersistOutcome, StoreError> {
    let member = member.clone();
    store
        .call(move |store| match parsed {
            ParsedCall::ProposeContractChange(_)
            | ParsedCall::DeclareDone(_)
            | ParsedCall::SendBack(_)
                if contract_question_is_open(store, &member.run_id)? =>
            {
                Ok(PersistOutcome::Refused {
                    error: format!(
                        "The user has not answered your contract question yet. {END_YOUR_TURN}"
                    ),
                })
            }
            ParsedCall::SetContract(input) => {
                let contract = input.into_contract();
                let summary = contract.test_command.clone();
                save_contract(store, &member, contract, &summary).map(accepted_outcome)
            }
            ParsedCall::ProposeContractChange(input) => {
                persist_contract_change(store, &member, input)
            }
            ParsedCall::DispatchBuilder(input) => persist_simple_feed(
                store,
                &member,
                CrewFeedKind::DispatchBuilder,
                input.instructions,
                |instructions| CrewToolAction::DispatchBuilder { instructions },
            )
            .map(accepted_outcome),
            ParsedCall::DeclareDone(input) => persist_declare_done(store, &member, input),
            ParsedCall::SendBack(input) => persist_simple_feed(
                store,
                &member,
                CrewFeedKind::SendBack,
                input.feedback,
                |feedback| CrewToolAction::SendBack { feedback },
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

fn accepted_outcome((result, action): (Value, CrewToolAction)) -> PersistOutcome {
    PersistOutcome::Accepted { result, action }
}

fn persist_declare_done(
    store: &mut Store,
    member: &CrewMemberRecord,
    input: DeclareDoneInput,
) -> Result<PersistOutcome, StoreError> {
    let stored_run = store.crew_run(&member.run_id)?;
    if !tool_allowed_in_run(CrewTool::DeclareDone, &stored_run.run) {
        return Ok(PersistOutcome::Refused {
            error: "Tool `declare_done` cannot be called in the run's current step.".to_owned(),
        });
    }
    let blockers = open_blocker_ids(store, &member.run_id)?;
    if !blockers.is_empty() {
        return Ok(PersistOutcome::Refused {
            error: format!(
                "Cannot declare done while blocker(s) remain open: {}. Call send_back instead.",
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

pub(crate) fn parse_crew_findings(
    records: &[kratos_store::CrewFindingRecord],
) -> Result<Vec<(FindingId, Round, StoredFinding)>, StoreError> {
    records
        .iter()
        .map(|record| {
            let stored = parse_stored_finding(&record.payload).map_err(|source| {
                StoreError::UnreadableFinding {
                    finding_id: record.finding_id,
                    source,
                }
            })?;
            Ok((record.finding_id, record.round, stored))
        })
        .collect()
}

fn open_blocker_ids(
    store: &Store,
    run_id: &kratos_protocol::crews::CrewRunId,
) -> Result<Vec<String>, StoreError> {
    let records = store.crew_findings(run_id)?;
    let parsed = parse_crew_findings(&records)?;
    Ok(parsed
        .into_iter()
        .filter(|(_, _, stored)| stored.is_open_blocker())
        .map(|(id, _, _)| id.to_string())
        .collect())
}

fn persist_contract_change(
    store: &mut Store,
    member: &CrewMemberRecord,
    input: ProposeContractChangeInput,
) -> Result<PersistOutcome, StoreError> {
    let versions = store.contract_versions(&member.run_id)?;
    let Some(current) = versions
        .last()
        .and_then(|saved| serde_json::from_value::<Contract>(saved.contract.clone()).ok())
    else {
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
    let waiting = json!(CrewStep::AskAboutContract(ContractQuestion {
        proposal,
        decision,
    }));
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

fn changed_contract(current: &Contract, changes: Map<String, Value>) -> Result<Contract, String> {
    let before = Contract {
        finish_line_functions: Vec::new(),
        ..current.clone()
    };
    let mut fields: Map<String, Value> =
        serde_json::from_value(json!(before)).map_err(|error| error.to_string())?;
    fields.remove("finish_line_functions");
    fields.extend(changes);
    let input: SetContractInput = serde_json::from_value(Value::Object(fields))
        .map_err(|error| format!("Invalid arguments: {error}"))?;
    Ok(Contract {
        finish_line_functions: current.finish_line_functions.clone(),
        ..input.into_contract()
    })
}

fn save_contract(
    store: &mut Store,
    member: &CrewMemberRecord,
    contract: Contract,
    summary: &str,
) -> Result<(Value, CrewToolAction), StoreError> {
    let saved = store.record_contract_version(&member.run_id, &json!(contract))?;
    let test_command = contract.test_command;
    append_feed(store, member, CrewFeedKind::SetContract, summary)?;
    let result = json!({
        "status": "accepted",
        "version": saved.version.get(),
        "test_command": test_command,
    });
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
    let stored_run = store.crew_run(&member.run_id)?;
    let round = current_round(&stored_run.run);
    let existing_records = store.crew_findings(&member.run_id)?;
    let mut by_id: BTreeMap<FindingId, (Round, StoredFinding)> =
        parse_crew_findings(&existing_records)?
            .into_iter()
            .map(|(id, orig_round, stored)| (id, (orig_round, stored)))
            .collect();
    let writes_resolved = match plan_resolutions(&input.resolved_finding_ids, &mut by_id) {
        Ok(writes) => writes,
        Err(error) => return Ok(PersistOutcome::Refused { error }),
    };
    let (finding_ids, mut writes) = plan_new_findings(round, &input.findings, &mut by_id);
    writes.extend(writes_resolved);
    let feed_entry = NewFeedEntry {
        slot_id: member.slot_id.clone(),
        role: member.role,
        kind: CrewFeedKind::SubmitReview,
        summary: input.summary.as_str().to_owned(),
    };
    store.commit_crew_review(&member.run_id, &writes, &feed_entry)?;
    let open_blockers = by_id
        .values()
        .filter(|(_, stored)| stored.is_open_blocker())
        .count();
    let result = json!({
        "status": "accepted",
        "finding_ids": finding_ids,
        "open_blockers": open_blockers,
        "next": END_YOUR_TURN,
    });
    let action = CrewToolAction::SubmitReview {
        summary: input.summary.into_string(),
        finding_ids,
        findings: input.findings,
        resolved_finding_ids: input.resolved_finding_ids,
    };
    Ok(PersistOutcome::Accepted { result, action })
}

fn plan_resolutions(
    resolved_ids: &[FindingId],
    by_id: &mut BTreeMap<FindingId, (Round, StoredFinding)>,
) -> Result<Vec<NewCrewFinding>, String> {
    let mut writes = Vec::with_capacity(resolved_ids.len());
    for id in resolved_ids {
        let Some((orig_round, existing)) = by_id.get_mut(id) else {
            return Err(format!("Cannot resolve unknown finding {id}."));
        };
        if existing.status != FindingStatus::Open {
            return Err(format!("Cannot resolve finding {id}: it is not open."));
        }
        existing.status = FindingStatus::Resolved;
        writes.push(NewCrewFinding {
            finding_id: *id,
            round: *orig_round,
            payload: json!(existing),
        });
    }
    Ok(writes)
}

fn plan_new_findings(
    round: Round,
    reports: &[FindingReport],
    by_id: &mut BTreeMap<FindingId, (Round, StoredFinding)>,
) -> (Vec<FindingId>, Vec<NewCrewFinding>) {
    let mut next_number = by_id.last_key_value().map_or(0, |(id, _)| id.number());
    let mut ids = Vec::with_capacity(reports.len());
    let mut writes = Vec::with_capacity(reports.len());
    for report in reports {
        next_number = next_number.saturating_add(1);
        let Some(finding_id) = FindingId::new(next_number) else {
            continue;
        };
        let stored = StoredFinding {
            status: FindingStatus::Open,
            report: report.clone(),
        };
        writes.push(NewCrewFinding {
            finding_id,
            round,
            payload: json!(&stored),
        });
        by_id.insert(finding_id, (round, stored));
        ids.push(finding_id);
    }
    (ids, writes)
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
            "severity": Severity::Important,
            "kind": Kind::Bug,
            "class": "logic",
            "location": { "path": "src/lib.rs", "line": 3 },
            "problem": "off by one",
            "evidence": "test failed",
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
                    "resolved_finding_ids": ["F1"]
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
