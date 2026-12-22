use kratos_protocol::crews::{
    AgentState, ContractAnswer, ContractAnswerRequest, CrewFeedKind, DecisionQuestion, ProposalId,
};

use super::restart::{Agent, crew_with_builder, declare_done};
use super::*;

async fn crew_deciding(rig: &TestRig) -> (CrewRunId, Agent) {
    let (_, run_id, mut orchestrator, builder) =
        crew_with_builder(rig, pass_command(), Permission::FullAccess).await;
    builder.ready(rig).await;
    let reviewer = Agent::started(rig, 2, CrewRole::Reviewer).await;
    let clean = json!({ "summary": "Looks right", "findings": [] });
    reviewer.call(rig, "submit_review", clean).await;
    reviewer.finish().await;
    orchestrator.next_message().await;
    (run_id, orchestrator)
}

async fn propose(rig: &TestRig, orchestrator: &Agent, contract: Value) {
    let change = json!({ "reason": "The old command is wrong.", "contract": contract });
    orchestrator
        .call(rig, "propose_contract_change", change)
        .await;
}

async fn ask_for_a_new_test_command(rig: &TestRig, orchestrator: &Agent) {
    propose(rig, orchestrator, json!({ "test_command": "true" })).await;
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

async fn open_question(rig: &TestRig, run_id: &CrewRunId) -> ProposalId {
    rig.wait_for_state(run_id, |state| asked(state).is_some())
        .await;
    asked(&rig.stored_run(run_id).await.run.state).unwrap()
}

async fn answer(
    rig: &TestRig,
    run_id: &CrewRunId,
    proposal_id: &ProposalId,
    answer: ContractAnswer,
) -> u16 {
    let client = rig.client.clone();
    let route = routes::crew_contract_answer(run_id);
    let request = ContractAnswerRequest {
        proposal_id: proposal_id.clone(),
        answer,
    };
    tokio::task::spawn_blocking(move || client.post(&route, &json!(request)).unwrap().status)
        .await
        .unwrap()
}

async fn saved_test_commands(rig: &TestRig, run_id: &CrewRunId) -> Vec<String> {
    let run_id = run_id.clone();
    let versions = rig
        .ctx
        .store
        .call(move |store| store.contract_versions(&run_id))
        .await
        .unwrap();
    versions
        .iter()
        .map(|saved| saved.contract["test_command"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn loosening_the_contract_waits_for_the_user_and_applies_once_approved() {
    let rig = TestRig::start(pass_command()).await;
    let (run_id, mut orchestrator) = crew_deciding(&rig).await;
    ask_for_a_new_test_command(&rig, &orchestrator).await;
    let question = open_question(&rig, &run_id).await;
    assert_eq!(saved_test_commands(&rig, &run_id).await, [pass_command()]);

    let lookup = run_id.clone();
    let feed = rig
        .ctx
        .store
        .call(move |store| store.crew_feed(&lookup))
        .await
        .unwrap();
    let shown = feed
        .iter()
        .find(|entry| entry.kind == CrewFeedKind::QuestionAsked)
        .unwrap();
    assert!(shown.summary.contains("to `true`"), "{}", shown.summary);
    assert!(shown.summary.contains("The old command is wrong."));

    assert_eq!(
        answer(&rig, &run_id, &question, ContractAnswer::Approve).await,
        200
    );
    orchestrator.next_message().await;
    assert!(orchestrator.text.contains("approved your contract change"));
    assert_eq!(
        saved_test_commands(&rig, &run_id).await,
        [pass_command(), "true"]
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
    assert_eq!(
        answer(&rig, &run_id, &question, ContractAnswer::Approve).await,
        409
    );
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
