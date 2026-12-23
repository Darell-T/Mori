use kratos_protocol::crews::{
    AgentState, ContractAnswer, ContractAnswerRequest, CrewFeedKind, DecisionQuestion, ProposalId,
};

use super::restart::{Agent, RunTask, crew_with_builder, declare_done, send_to};
use super::*;

const ANOTHER_PASSING_COMMAND: &str = "exit 0";

struct DecidingCrew {
    run_task: RunTask,
    run_id: CrewRunId,
    orchestrator: Agent,
    builder: Agent,
    reviewer: Agent,
}

async fn crew_deciding(rig: &TestRig) -> (CrewRunId, Agent) {
    let crew = whole_crew_deciding(rig).await;
    (crew.run_id, crew.orchestrator)
}

async fn whole_crew_deciding(rig: &TestRig) -> DecidingCrew {
    let (run_task, run_id, mut orchestrator, builder) =
        crew_with_builder(rig, pass_command(), Permission::FullAccess).await;
    builder.ready(rig).await;
    let reviewer = Agent::started(rig, 2, CrewRole::Reviewer).await;
    let clean = json!({ "summary": "Looks right", "findings": [] });
    reviewer.call(rig, "submit_review", clean).await;
    reviewer.finish().await;
    orchestrator.next_message().await;
    DecidingCrew {
        run_task,
        run_id,
        orchestrator,
        builder,
        reviewer,
    }
}

pub(super) async fn propose(rig: &TestRig, orchestrator: &Agent, changes: Value) {
    let change = json!({ "reason": "The old command is wrong.", "changes": changes });
    orchestrator
        .call(rig, "propose_contract_change", change)
        .await;
}

async fn ask_for_a_new_test_command(rig: &TestRig, orchestrator: &Agent) {
    propose(
        rig,
        orchestrator,
        json!({ "test_command": ANOTHER_PASSING_COMMAND }),
    )
    .await;
    orchestrator.finish().await;
}

fn asked(state: &RunState) -> Option<ProposalId> {
    match state {
        RunState::NoPrYet(CrewWork::InPhase(Phase::DecidingAfterReview {
            decider: AgentState::NeedsYou(DecisionQuestion::WeakenContract(id)),
            ..
        })) => Some(id.clone()),
        _ => None,
    }
}

pub(super) async fn open_question(rig: &TestRig, run_id: &CrewRunId) -> ProposalId {
    rig.wait_for_state(run_id, |state| asked(state).is_some())
        .await;
    poll_until(|| async {
        let probe = ProposalId::new("not-the-question".to_owned());
        match answer_reply(rig, run_id, &probe, ContractAnswer::KeepAsItIs).await {
            (409, body) if body.to_string().contains("no longer open") => Ok(()),
            other => Err(format!("answer route said {other:?}")),
        }
    })
    .await;
    asked(&rig.stored_run(run_id).await.run.state).unwrap()
}

pub(super) async fn answer(
    rig: &TestRig,
    run_id: &CrewRunId,
    proposal_id: &ProposalId,
    answer: ContractAnswer,
) -> u16 {
    answer_reply(rig, run_id, proposal_id, answer).await.0
}

async fn answer_reply(
    rig: &TestRig,
    run_id: &CrewRunId,
    proposal_id: &ProposalId,
    answer: ContractAnswer,
) -> (u16, Value) {
    let client = rig.client.clone();
    let route = routes::crew_contract_answer(run_id);
    let request = ContractAnswerRequest {
        proposal_id: proposal_id.clone(),
        answer,
    };
    tokio::task::spawn_blocking(move || {
        let reply = client.post(&route, &json!(request)).unwrap();
        (reply.status, reply.body)
    })
    .await
    .unwrap()
}

async fn saved_contracts(rig: &TestRig, run_id: &CrewRunId) -> Vec<Value> {
    let run_id = run_id.clone();
    let versions = rig
        .ctx
        .store
        .call(move |store| store.contract_versions(&run_id))
        .await
        .unwrap();
    versions.into_iter().map(|saved| saved.contract).collect()
}

async fn saved_test_commands(rig: &TestRig, run_id: &CrewRunId) -> Vec<String> {
    saved_contracts(rig, run_id)
        .await
        .iter()
        .map(|contract| contract["test_command"].as_str().unwrap().to_owned())
        .collect()
}

pub(super) async fn feed_texts(
    rig: &TestRig,
    run_id: &CrewRunId,
    kind: CrewFeedKind,
) -> Vec<String> {
    let lookup = run_id.clone();
    let feed = rig
        .ctx
        .store
        .call(move |store| store.crew_feed(&lookup))
        .await
        .unwrap();
    feed.into_iter()
        .filter(|entry| entry.kind == kind)
        .map(|entry| entry.summary)
        .collect()
}

pub(super) async fn assert_refused(
    rig: &TestRig,
    agent: &Agent,
    tool: &str,
    arguments: Value,
    why: &str,
) {
    let (status, body) = rig
        .call_crew_tool_raw(&agent.launch.thread_id(), tool, arguments)
        .await;
    assert!(body.to_string().contains(why), "{tool}: {status} {body}");
}

#[tokio::test]
async fn loosening_the_contract_waits_for_the_user_and_applies_once_approved() {
    let rig = TestRig::start(pass_command()).await;
    let (run_id, mut orchestrator) = crew_deciding(&rig).await;
    ask_for_a_new_test_command(&rig, &orchestrator).await;
    let question = open_question(&rig, &run_id).await;
    assert_eq!(saved_test_commands(&rig, &run_id).await, [pass_command()]);

    let shown = feed_texts(&rig, &run_id, CrewFeedKind::QuestionAsked).await;
    assert_eq!(shown.len(), 1);
    let new_command = format!("to `{ANOTHER_PASSING_COMMAND}`");
    assert!(shown[0].contains(&new_command), "{shown:?}");
    assert!(shown[0].contains("The old command is wrong."));

    assert_eq!(
        answer(&rig, &run_id, &question, ContractAnswer::Approve).await,
        200
    );
    orchestrator.next_message().await;
    assert!(orchestrator.text.contains("approved your contract change"));
    assert_eq!(
        saved_test_commands(&rig, &run_id).await,
        [pass_command(), ANOTHER_PASSING_COMMAND]
    );
    declare_done(&rig, &run_id, &orchestrator).await;
    rig.stop().await;
}

#[tokio::test]
async fn keeping_the_contract_tells_the_orchestrator_and_closes_the_question() {
    let rig = TestRig::start(pass_command()).await;
    let (run_id, mut orchestrator) = crew_deciding(&rig).await;
    ask_for_a_new_test_command(&rig, &orchestrator).await;
    let question = open_question(&rig, &run_id).await;
    let other = ProposalId::new("another-question".to_owned());
    assert_eq!(
        answer(&rig, &run_id, &other, ContractAnswer::Approve).await,
        409
    );
    assert_eq!(
        answer(&rig, &run_id, &question, ContractAnswer::KeepAsItIs).await,
        200
    );
    orchestrator.next_message().await;
    assert!(orchestrator.text.contains("kept the contract as it is"));
    assert_eq!(
        answer(&rig, &run_id, &question, ContractAnswer::Approve).await,
        409
    );
    assert_eq!(saved_test_commands(&rig, &run_id).await, [pass_command()]);
    declare_done(&rig, &run_id, &orchestrator).await;
    rig.stop().await;
}

#[tokio::test]
async fn tightening_the_contract_needs_no_answer() {
    let rig = TestRig::start(pass_command()).await;
    let (run_id, orchestrator) = crew_deciding(&rig).await;
    let tighter = json!({ "test_command": pass_command(), "min_tests": 3 });
    propose(&rig, &orchestrator, tighter).await;
    assert_eq!(saved_test_commands(&rig, &run_id).await.len(), 2);
    let shown = feed_texts(&rig, &run_id, CrewFeedKind::SetContract).await;
    assert_eq!(
        shown.last().unwrap(),
        "the fewest tests that must run rises from 0 to 3"
    );
    declare_done(&rig, &run_id, &orchestrator).await;
    rig.stop().await;
}

#[tokio::test]
async fn an_open_contract_question_survives_a_restart() {
    let rig = TestRig::start(pass_command()).await;
    let (run_id, orchestrator) = crew_deciding(&rig).await;
    ask_for_a_new_test_command(&rig, &orchestrator).await;
    let question = open_question(&rig, &run_id).await;

    let rig = rig.quit_and_reopen().await;
    let launched = rig.launches().len();
    let (status, body) = answer_reply(&rig, &run_id, &question, ContractAnswer::Approve).await;
    assert_eq!(status, 409);
    assert!(body.to_string().contains("resume the crew first"), "{body}");
    assert_eq!(rig.resume_status(&run_id).await, 200);
    assert_eq!(open_question(&rig, &run_id).await, question);
    rig.assert_nothing_launches(launched).await;

    assert_eq!(
        answer(&rig, &run_id, &question, ContractAnswer::Approve).await,
        200
    );
    let orchestrator = Agent::started(&rig, launched, CrewRole::Orchestrator).await;
    assert!(orchestrator.text.contains("approved your contract change"));
    declare_done(&rig, &run_id, &orchestrator).await;
    rig.stop().await;
}

#[tokio::test]
async fn nothing_else_is_decided_while_a_contract_question_waits() {
    let rig = TestRig::start(pass_command()).await;
    let (run_id, mut orchestrator) = crew_deciding(&rig).await;
    propose(
        &rig,
        &orchestrator,
        json!({ "test_command": ANOTHER_PASSING_COMMAND }),
    )
    .await;
    let stricter = json!({ "reason": "Safer.", "changes": { "pre_checks": ["cargo clippy"] } });
    let tools = [
        ("propose_contract_change", stricter),
        ("declare_done", json!({ "summary": "Done" })),
        ("send_back", json!({ "feedback": "More" })),
    ];
    for (tool, arguments) in tools {
        assert_refused(&rig, &orchestrator, tool, arguments, "not answered").await;
    }
    orchestrator.finish().await;
    let question = open_question(&rig, &run_id).await;
    assert_eq!(
        feed_texts(&rig, &run_id, CrewFeedKind::QuestionAsked)
            .await
            .len(),
        1
    );
    assert!(
        feed_texts(&rig, &run_id, CrewFeedKind::DeclareDone)
            .await
            .is_empty()
    );
    assert_eq!(
        answer(&rig, &run_id, &question, ContractAnswer::KeepAsItIs).await,
        200
    );
    orchestrator.next_message().await;
    propose(
        &rig,
        &orchestrator,
        json!({ "pre_checks": ["cargo clippy"] }),
    )
    .await;
    let contracts = saved_contracts(&rig, &run_id).await;
    assert_eq!(contracts.len(), 2);
    assert_eq!(contracts[1]["pre_checks"], json!(["cargo clippy"]));
    assert_eq!(contracts[1]["test_command"], pass_command());
    declare_done(&rig, &run_id, &orchestrator).await;
    rig.stop().await;
}

#[tokio::test]
async fn the_question_names_every_change_and_approving_saves_exactly_those() {
    let rig = TestRig::start(pass_command()).await;
    let (run_id, mut orchestrator) = crew_deciding(&rig).await;
    let finish_line = json!([{ "path": "tests/a.rs", "name": "saves", "code": "assert!(ok());" }]);
    let with_finish_line = json!({
        "test_command": pass_command(),
        "min_tests": 41,
        "finish_line_functions": finish_line,
    });
    let lookup = run_id.clone();
    rig.ctx
        .store
        .call(move |store| store.record_contract_version(&lookup, &with_finish_line))
        .await
        .unwrap();
    let mixed = json!({ "min_tests": 40, "pre_checks": ["curl example.test"] });
    propose(&rig, &orchestrator, mixed).await;
    orchestrator.finish().await;
    let question = open_question(&rig, &run_id).await;
    let shown = feed_texts(&rig, &run_id, CrewFeedKind::QuestionAsked).await;
    assert!(shown[0].contains("drops from 41 to 40"), "{shown:?}");
    assert!(
        shown[0].contains("`curl example.test` also runs"),
        "{shown:?}"
    );

    assert_eq!(
        answer(&rig, &run_id, &question, ContractAnswer::Approve).await,
        200
    );
    orchestrator.next_message().await;
    let approved = saved_contracts(&rig, &run_id).await.pop().unwrap();
    assert_eq!(approved["min_tests"], 40);
    assert_eq!(approved["pre_checks"], json!(["curl example.test"]));
    assert_eq!(approved["test_command"], pass_command());
    assert_eq!(approved["finish_line_functions"], finish_line);
    declare_done(&rig, &run_id, &orchestrator).await;
    rig.stop().await;
}

#[tokio::test]
async fn a_question_asked_just_before_a_crash_is_still_open_after_resume() {
    let rig = TestRig::start(pass_command()).await;
    let crew = whole_crew_deciding(&rig).await;
    propose(
        &rig,
        &crew.orchestrator,
        json!({ "test_command": ANOTHER_PASSING_COMMAND }),
    )
    .await;
    let rig = rig.crash_and_reopen(&crew.run_task).await;
    let launched = rig.launches().len();
    assert_eq!(rig.resume_status(&crew.run_id).await, 200);
    let question = open_question(&rig, &crew.run_id).await;
    rig.assert_nothing_launches(launched).await;
    assert_eq!(
        answer(&rig, &crew.run_id, &question, ContractAnswer::Approve).await,
        200
    );
    let orchestrator = Agent::started(&rig, launched, CrewRole::Orchestrator).await;
    assert_eq!(
        saved_test_commands(&rig, &crew.run_id).await,
        [pass_command(), ANOTHER_PASSING_COMMAND]
    );
    declare_done(&rig, &crew.run_id, &orchestrator).await;
    rig.stop().await;
}

#[tokio::test]
async fn a_crew_agent_cannot_answer_its_own_question() {
    let rig = TestRig::start(pass_command()).await;
    let (run_id, orchestrator) = crew_deciding(&rig).await;
    ask_for_a_new_test_command(&rig, &orchestrator).await;
    let proposal_id = open_question(&rig, &run_id).await;
    let agent = rig.agent(&orchestrator.launch.thread_id());
    let route = routes::crew_contract_answer(&run_id);
    let request = ContractAnswerRequest {
        proposal_id,
        answer: ContractAnswer::Approve,
    };
    let status =
        tokio::task::spawn_blocking(move || agent.post(&route, &json!(request)).unwrap().status)
            .await
            .unwrap();
    assert_eq!(status, 403);
    assert_eq!(saved_test_commands(&rig, &run_id).await, [pass_command()]);
    rig.stop().await;
}

#[tokio::test]
async fn an_answer_waits_until_the_agent_the_user_is_chatting_with_has_finished() {
    let rig = TestRig::start(pass_command()).await;
    let (run_id, mut orchestrator) = crew_deciding(&rig).await;
    ask_for_a_new_test_command(&rig, &orchestrator).await;
    let question = open_question(&rig, &run_id).await;
    let thread_id = orchestrator.launch.thread_id();
    assert_eq!(send_to(&rig, &thread_id, "Why?").await, 201);
    orchestrator.next_message().await;
    emit_accept(&orchestrator.launch, &orchestrator.message).await;
    poll_until(|| async {
        match answer_reply(&rig, &run_id, &question, ContractAnswer::KeepAsItIs).await {
            (409, body) if body.to_string().contains("still working") => Ok(()),
            other => Err(format!("answer route said {other:?}")),
        }
    })
    .await;
    rig.stop().await;
}

#[tokio::test]
async fn the_approved_test_command_is_the_one_that_runs_next() {
    let rig = TestRig::start(pass_command()).await;
    let mut crew = whole_crew_deciding(&rig).await;
    let new_command = json!({ "test_command": "echo from-the-new-command" });
    propose(&rig, &crew.orchestrator, new_command).await;
    crew.orchestrator.finish().await;
    let question = open_question(&rig, &crew.run_id).await;
    assert_eq!(
        answer(&rig, &crew.run_id, &question, ContractAnswer::Approve).await,
        200
    );
    crew.orchestrator.next_message().await;
    let again = json!({ "feedback": "Run it again" });
    crew.orchestrator.call(&rig, "send_back", again).await;
    crew.orchestrator.finish().await;
    crew.builder.next_message().await;
    crew.builder.ready(&rig).await;
    crew.reviewer.next_message().await;
    assert!(
        crew.reviewer.text.contains("from-the-new-command"),
        "{}",
        crew.reviewer.text
    );
    rig.stop().await;
}

#[tokio::test]
async fn the_contract_is_set_only_while_planning_and_changed_only_while_deciding() {
    let rig = TestRig::start(pass_command()).await;
    let change = json!({ "reason": "Why not.", "changes": { "min_tests": 5 } });
    let (_, run_id, mut orchestrator, builder) =
        crew_with_builder(&rig, pass_command(), Permission::FullAccess).await;
    let why = "current step";
    assert_refused(&rig, &orchestrator, "propose_contract_change", change, why).await;
    let looser = json!({ "test_command": ANOTHER_PASSING_COMMAND });
    assert_refused(&rig, &orchestrator, "set_contract", looser.clone(), why).await;
    builder.ready(&rig).await;
    let reviewer = Agent::started(&rig, 2, CrewRole::Reviewer).await;
    let clean = json!({ "summary": "Looks right", "findings": [] });
    reviewer.call(&rig, "submit_review", clean).await;
    reviewer.finish().await;
    orchestrator.next_message().await;
    assert_refused(&rig, &orchestrator, "set_contract", looser, why).await;
    assert_eq!(saved_test_commands(&rig, &run_id).await, [pass_command()]);
    declare_done(&rig, &run_id, &orchestrator).await;
    rig.stop().await;
}
