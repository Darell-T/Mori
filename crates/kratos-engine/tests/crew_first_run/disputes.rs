use kratos_protocol::crews::{
    AgentState, CrewFeedKind, CrewRules, DecisionQuestion, DisputeRuling, DisputeRulingRequest,
    FindingId, StopRule,
};

use super::contract_change::{assert_refused, feed_texts};
use super::restart::{Agent, RunTask, crew_with_rules, declare_done};
use super::*;

struct DisputedCrew {
    run_task: RunTask,
    run_id: CrewRunId,
    orchestrator: Agent,
    builder: Agent,
    reviewer: Agent,
}

async fn crew_with_a_blocker(rig: &TestRig, rules: CrewRules) -> DisputedCrew {
    let (run_task, run_id, mut orchestrator, builder) =
        crew_with_rules(rig, pass_command(), Permission::FullAccess, rules).await;
    builder.ready(rig).await;
    let reviewer = Agent::started(rig, 2, CrewRole::Reviewer).await;
    let found = json!({ "summary": "One blocker", "findings": [sample_finding("wrong text")] });
    reviewer.call(rig, "submit_review", found).await;
    reviewer.finish().await;
    orchestrator.next_message().await;
    DisputedCrew {
        run_task,
        run_id,
        orchestrator,
        builder,
        reviewer,
    }
}

fn dispute(reason: &str) -> Value {
    json!({ "finding_id": "F1", "reason": reason })
}

fn answer(verdict: &str, reason: &str) -> Value {
    json!({
        "summary": "Answered the dispute",
        "findings": [],
        "dispute_answers": [{ "finding_id": "F1", "verdict": verdict, "reason": reason }]
    })
}

impl DisputedCrew {
    async fn argue(&mut self, rig: &TestRig, reason: &str, verdict: &str) {
        self.orchestrator
            .call(rig, "dispute_finding", dispute(reason))
            .await;
        self.orchestrator.finish().await;
        self.reviewer.next_message().await;
        assert!(
            self.reviewer.text.contains(reason),
            "{}",
            self.reviewer.text
        );
        self.reviewer
            .call(rig, "submit_review", answer(verdict, "I checked it again"))
            .await;
        self.reviewer.finish().await;
    }

    async fn reach_a_deadlock(&mut self, rig: &TestRig) {
        self.argue(rig, "The text is meant to be like that", "keep")
            .await;
        self.orchestrator.next_message().await;
        assert!(self.orchestrator.text.contains("I checked it again"));
        self.argue(rig, "The request asks for that text", "keep")
            .await;
        wait_for_question(rig, &self.run_id).await;
    }
}

fn asked(state: &RunState) -> Option<FindingId> {
    match state {
        RunState::NoPrYet(CrewWork::InPhase(Phase::DecidingAfterReview {
            decider: AgentState::NeedsYou(DecisionQuestion::DisputedBlocker(id)),
            ..
        })) => Some(*id),
        _ => None,
    }
}

fn first() -> FindingId {
    FindingId::new(1).unwrap()
}

async fn wait_for_question(rig: &TestRig, run_id: &CrewRunId) {
    rig.wait_for_state(run_id, |state| asked(state) == Some(first()))
        .await;
    let not_asked = FindingId::new(77).unwrap();
    poll_until(|| async {
        match rule_as(&rig.client, run_id, not_asked, DisputeRuling::LeaveIt).await {
            (409, body) if body.to_string().contains("no longer open") => Ok(()),
            other => Err(format!("ruling route said {other:?}")),
        }
    })
    .await;
}

async fn rule_as(
    client: &Client,
    run_id: &CrewRunId,
    finding_id: FindingId,
    ruling: DisputeRuling,
) -> (u16, Value) {
    let (client, route) = (client.clone(), routes::crew_dispute_ruling(run_id));
    let request = DisputeRulingRequest { finding_id, ruling };
    tokio::task::spawn_blocking(move || {
        let reply = client.post(&route, &json!(request)).unwrap();
        (reply.status, reply.body)
    })
    .await
    .unwrap()
}

async fn rule(rig: &TestRig, run_id: &CrewRunId, ruling: DisputeRuling) -> u16 {
    rule_as(&rig.client, run_id, first(), ruling).await.0
}

#[tokio::test]
async fn agents_settle_a_dispute_without_the_user() {
    let rig = TestRig::start(pass_command()).await;
    let mut crew = crew_with_a_blocker(&rig, CrewRules::default()).await;
    crew.argue(&rig, "The text is meant to be like that", "withdraw")
        .await;
    crew.orchestrator.next_message().await;
    declare_done(&rig, &crew.run_id, &crew.orchestrator).await;
    assert!(
        feed_texts(&rig, &crew.run_id, CrewFeedKind::QuestionAsked)
            .await
            .is_empty()
    );
    rig.stop().await;
}

#[tokio::test]
async fn answering_a_dispute_cannot_close_or_add_anything_else() {
    let rig = TestRig::start(pass_command()).await;
    let mut crew = crew_with_a_blocker(&rig, CrewRules::default()).await;
    let reason = dispute("The text is meant to be like that");
    crew.orchestrator
        .call(&rig, "dispute_finding", reason)
        .await;
    crew.orchestrator.finish().await;
    crew.reviewer.next_message().await;
    crew.reviewer.finish().await;
    crew.reviewer.next_message().await;
    let nudge = "with only an answer for each disputed blocker";
    assert!(crew.reviewer.text.contains(nudge), "{}", crew.reviewer.text);
    let mut with_new = answer("withdraw", "They are right");
    with_new["findings"] = json!([sample_finding("another problem")]);
    let closes = json!({ "summary": "Fixed", "findings": [], "resolved_finding_ids": ["F1"] });
    for arguments in [with_new, closes] {
        let why = "only answer the disputes";
        assert_refused(&rig, &crew.reviewer, "submit_review", arguments, why).await;
    }
    let withdraw = answer("withdraw", "They are right");
    crew.reviewer.call(&rig, "submit_review", withdraw).await;
    crew.reviewer.finish().await;
    crew.orchestrator.next_message().await;
    declare_done(&rig, &crew.run_id, &crew.orchestrator).await;
    rig.stop().await;
}

#[tokio::test]
async fn risky_code_gets_a_security_look_whatever_the_git_settings() {
    let rig = TestRig::start(pass_command()).await;
    git(&rig.repo, &["config", "color.ui", "always"]);
    git(&rig.repo, &["config", "diff.noprefix", "true"]);
    git(&rig.repo, &["config", "diff.mnemonicPrefix", "true"]);
    let (_, _, _, builder) = crew_with_rules(
        &rig,
        pass_command(),
        Permission::FullAccess,
        CrewRules::default(),
    )
    .await;
    let folder = find_builder_worktree(&rig.ctx.store, &builder.launch.thread_id()).await;
    fs::write(folder.join("permissions.txt"), "everyone\n").unwrap();
    builder.ready(&rig).await;
    let reviewer = Agent::started(&rig, 2, CrewRole::Reviewer).await;
    let look = "touches risky code: `permissions.txt`";
    assert!(reviewer.text.contains(look), "{}", reviewer.text);
    assert!(!reviewer.text.contains('\u{1b}'));
    rig.stop().await;
}

async fn builder_adds_lines(rig: &TestRig, builder: &Agent, file: &str) {
    let folder = find_builder_worktree(&rig.ctx.store, &builder.launch.thread_id()).await;
    fs::write(folder.join(file), "hello\n".repeat(250)).unwrap();
    builder.ready(rig).await;
}

#[tokio::test]
async fn small_rounds_that_add_up_to_a_large_change_get_a_security_look() {
    let rig = TestRig::start(pass_command()).await;
    let (_, _, mut orchestrator, mut builder) = crew_with_rules(
        &rig,
        pass_command(),
        Permission::FullAccess,
        CrewRules::default(),
    )
    .await;
    builder_adds_lines(&rig, &builder, "one.txt").await;
    let mut reviewer = Agent::started(&rig, 2, CrewRole::Reviewer).await;
    assert!(!reviewer.text.contains("change is large"));
    let found = json!({ "summary": "One blocker", "findings": [sample_finding("wrong text")] });
    reviewer.call(&rig, "submit_review", found).await;
    reviewer.finish().await;
    orchestrator.next_message().await;
    let again = json!({ "feedback": "Fix the text" });
    orchestrator.call(&rig, "send_back", again).await;
    orchestrator.finish().await;
    builder.next_message().await;
    builder_adds_lines(&rig, &builder, "two.txt").await;
    reviewer.next_message().await;
    let look = "The whole change is large: it adds 500 lines";
    assert!(reviewer.text.contains(look), "{}", reviewer.text);
    rig.stop().await;
}

#[tokio::test]
async fn a_builder_can_dispute_and_the_reviewer_must_answer() {
    let rig = TestRig::start(pass_command()).await;
    let mut crew = crew_with_a_blocker(&rig, CrewRules::default()).await;
    let again = json!({ "feedback": "Fix the text" });
    crew.orchestrator.call(&rig, "send_back", again).await;
    crew.orchestrator.finish().await;
    crew.builder.next_message().await;
    assert!(crew.builder.text.contains("- F1, blocker (app.txt:1)"));
    crew.builder
        .call(&rig, "dispute_finding", dispute("It already says that"))
        .await;
    crew.builder.ready(&rig).await;

    crew.reviewer.next_message().await;
    assert!(crew.reviewer.text.contains("It already says that"));
    let silent = json!({ "summary": "Fine", "findings": [] });
    assert_refused(&rig, &crew.reviewer, "submit_review", silent, "F1").await;
    let withdraw = answer("withdraw", "They are right");
    crew.reviewer.call(&rig, "submit_review", withdraw).await;
    crew.reviewer.finish().await;
    crew.orchestrator.next_message().await;
    declare_done(&rig, &crew.run_id, &crew.orchestrator).await;
    rig.stop().await;
}

#[tokio::test]
async fn a_deadlock_waits_for_the_user_and_the_answer_is_final() {
    let rig = TestRig::start(pass_command()).await;
    let mut crew = crew_with_a_blocker(&rig, CrewRules::default()).await;
    crew.reach_a_deadlock(&rig).await;
    let shown = feed_texts(&rig, &crew.run_id, CrewFeedKind::QuestionAsked).await;
    assert_eq!(shown.len(), 1);
    for side in ["The request asks for that text", "I checked it again"] {
        assert!(shown[0].contains(side), "{shown:?}");
    }

    assert_eq!(rule(&rig, &crew.run_id, DisputeRuling::FixIt).await, 200);
    crew.orchestrator.next_message().await;
    let text = &crew.orchestrator.text;
    assert!(
        text.contains("The user decided this has to be fixed"),
        "{text}"
    );
    let (agent, why) = (&crew.orchestrator, "The user decided");
    assert_refused(&rig, agent, "dispute_finding", dispute("No"), why).await;
    let done = json!({ "summary": "Done" });
    assert_refused(&rig, agent, "declare_done", done, "F1").await;
    assert_eq!(rule(&rig, &crew.run_id, DisputeRuling::LeaveIt).await, 409);
    rig.stop().await;
}

#[tokio::test]
async fn a_blocker_the_user_leaves_no_longer_stops_the_crew() {
    let rig = TestRig::start(pass_command()).await;
    let mut crew = crew_with_a_blocker(&rig, CrewRules::default()).await;
    crew.reach_a_deadlock(&rig).await;
    assert_eq!(rule(&rig, &crew.run_id, DisputeRuling::LeaveIt).await, 200);
    crew.orchestrator.next_message().await;
    declare_done(&rig, &crew.run_id, &crew.orchestrator).await;
    rig.stop().await;
}

#[tokio::test]
async fn a_crew_agent_cannot_settle_a_deadlock() {
    let rig = TestRig::start(pass_command()).await;
    let mut crew = crew_with_a_blocker(&rig, CrewRules::default()).await;
    crew.reach_a_deadlock(&rig).await;
    let thread_id = crew.orchestrator.launch.thread_id();
    let agent = rig.agent(&thread_id);
    let (status, _) = rule_as(&agent, &crew.run_id, first(), DisputeRuling::LeaveIt).await;
    assert_eq!(status, 403);
    assert!(asked(&rig.stored_run(&crew.run_id).await.run.state).is_some());
    rig.stop().await;
}

#[tokio::test]
async fn a_deadlock_question_survives_a_restart() {
    let rig = TestRig::start(pass_command()).await;
    let mut crew = crew_with_a_blocker(&rig, CrewRules::default()).await;
    crew.reach_a_deadlock(&rig).await;
    let rig = rig.quit_and_reopen().await;
    let launched = rig.launches().len();
    assert_eq!(rule(&rig, &crew.run_id, DisputeRuling::LeaveIt).await, 409);
    assert_eq!(rig.resume_status(&crew.run_id).await, 200);
    wait_for_question(&rig, &crew.run_id).await;
    rig.assert_nothing_launches(launched).await;
    assert_eq!(rule(&rig, &crew.run_id, DisputeRuling::LeaveIt).await, 200);
    let orchestrator = Agent::started(&rig, launched, CrewRole::Orchestrator).await;
    declare_done(&rig, &crew.run_id, &orchestrator).await;
    rig.stop().await;
}

#[tokio::test]
async fn a_dispute_waiting_for_the_reviewer_survives_a_crash() {
    let rig = TestRig::start(pass_command()).await;
    let mut crew = crew_with_a_blocker(&rig, CrewRules::default()).await;
    let reason = "The text is meant to be like that";
    crew.orchestrator
        .call(&rig, "dispute_finding", dispute(reason))
        .await;
    crew.orchestrator.finish().await;
    crew.reviewer.next_message().await;
    let rig = rig.crash_and_reopen(&crew.run_task).await;
    let launched = rig.launches().len();
    assert_eq!(rig.resume_status(&crew.run_id).await, 200);
    let reviewer = Agent::started(&rig, launched, CrewRole::Reviewer).await;
    assert!(reviewer.text.contains(reason), "{}", reviewer.text);
    let withdraw = answer("withdraw", "They are right");
    reviewer.call(&rig, "submit_review", withdraw).await;
    reviewer.finish().await;
    let orchestrator = Agent::started(&rig, launched + 1, CrewRole::Orchestrator).await;
    declare_done(&rig, &crew.run_id, &orchestrator).await;
    rig.stop().await;
}

async fn send_back_an_unfixed_blocker(rig: &TestRig, crew: &mut DisputedCrew) {
    let again = json!({ "feedback": "Fix the text" });
    crew.orchestrator
        .call(rig, "send_back", again.clone())
        .await;
    crew.orchestrator.finish().await;
    crew.builder.next_message().await;
    crew.builder.ready(rig).await;
    crew.reviewer.next_message().await;
    let nothing_fixed = json!({ "summary": "Still wrong", "findings": [] });
    crew.reviewer
        .call(rig, "submit_review", nothing_fixed)
        .await;
    crew.reviewer.finish().await;
    crew.orchestrator.next_message().await;
    crew.orchestrator.call(rig, "send_back", again).await;
    crew.orchestrator.finish().await;
}

#[tokio::test]
async fn a_round_that_fixes_nothing_stops_the_crew_and_says_why() {
    let rig = TestRig::start(pass_command()).await;
    let mut crew = crew_with_a_blocker(&rig, CrewRules::default()).await;
    send_back_an_unfixed_blocker(&rig, &mut crew).await;
    rig.wait_for_state(&crew.run_id, |state| {
        matches!(
            state,
            RunState::NoPrYet(CrewWork::PausedByBreaker {
                trip: BreakerTrip::NoBlockerResolved,
                ..
            })
        )
    })
    .await;
    let shown = feed_texts(&rig, &crew.run_id, CrewFeedKind::BreakerTripped).await;
    assert!(
        shown[0].contains("the last round fixed none of the blockers"),
        "{shown:?}"
    );
    rig.stop().await;
}

#[tokio::test]
async fn a_crew_without_that_stop_rule_keeps_going() {
    let rig = TestRig::start(pass_command()).await;
    let mut rules = CrewRules::default();
    rules.stop_early_when.remove(&StopRule::NoBlockerResolved);
    let mut crew = crew_with_a_blocker(&rig, rules).await;
    send_back_an_unfixed_blocker(&rig, &mut crew).await;
    crew.builder.next_message().await;
    assert!(crew.builder.text.contains("Fix the text"));
    rig.stop().await;
}
