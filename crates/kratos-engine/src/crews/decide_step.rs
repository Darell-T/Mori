use kratos_crews::breaker::{RoundFindings, breaker};
use kratos_crews::findings::Findings;
use kratos_crews::run::{
    AutoCheckStatus, BlockerStatus, DecisionEvent, PhaseEvent, Refused, RunEvent,
};
use kratos_protocol::crews::{
    BreakerTrip, CrewFeedKind, CrewRole, CrewRun, NonEmpty, PartState, Round, RoundLimit,
};
use kratos_store::NewFeedEntry;

use crate::crews::build_step::{breaker_trip, last_ready_summary, single_part};
use crate::crews::disputes::{Disagreement, ask_user_about_deadlock};
use crate::crews::plan_step::save_plan_if_changed;
use crate::crews::prompts;
use crate::crews::runner::{
    CrewLaunchConfig, CrewRunContext, CrewRunnerError, CrewSetup, StepResult, load_findings,
    stop_run_on_error,
};
use crate::crews::steps::{
    BuildStep, CrewStep, DecideStep, ReviewPurpose, ReviewStep, RoleReport, StepPlace,
    advance_with_feed,
};
use crate::crews::tools::RunToolReceiver;
use crate::crews::turns::{
    NudgePlan, ResumeContext, TurnContext, TurnPhase, refresh_roster, role_turn_text,
    run_turn_with_nudge, sync_role_session,
};

enum DecisionOutcome {
    Done,
    AskContractChange,
    AskReviewer,
    SendBack(String),
}

pub(super) async fn run_decide_step(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &mut CrewSetup,
    place: StepPlace,
    step: DecideStep,
    tool_events: &mut RunToolReceiver,
) -> Result<StepResult<()>, CrewRunnerError> {
    let slot = &config.orchestrator.slot_id;
    match ask_user_about_deadlock(ctx, &setup.run_id, slot).await? {
        Disagreement::WaitsForUser(waiting) => Ok(StepResult::Stopped(waiting)),
        Disagreement::None => run_deciding_turn(ctx, config, setup, place, step, tool_events).await,
    }
}

async fn run_deciding_turn(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &mut CrewSetup,
    place: StepPlace,
    step: DecideStep,
    tool_events: &mut RunToolReceiver,
) -> Result<StepResult<()>, CrewRunnerError> {
    refresh_roster(ctx, &setup.run_id, &mut setup.roster).await?;
    sync_role_session(ctx, &mut setup.members.orchestrator).await?;
    let findings = load_findings(ctx, &setup.run_id).await?;
    let builder_report = last_ready_summary(ctx, &setup.run_id).await?;
    let round_prompt = place
        .start
        .round_prompt(prompts::orchestrator_after_review_prompt(
            place.round,
            &step.receipt,
            &builder_report,
            &step.review_summary,
            &findings,
            &setup.roster,
        ));
    let round_prompt = step.contract_change.round_prompt(round_prompt);
    let plan_path = setup.run_folder.plan_path();
    let prompt = role_turn_text(
        &mut setup.members.orchestrator,
        CrewRole::Orchestrator,
        &config.prompt,
        &setup.rules,
        &plan_path,
        &setup.roster,
        round_prompt.clone(),
    );
    let nudge_text = if findings.open_blockers().is_empty() {
        "Call `declare_done` or `send_back` now."
    } else {
        "Blockers are still open, so `declare_done` cannot be accepted. Call `send_back` now with feedback, or `dispute_finding` if a blocker is wrong."
    };
    let crew_thread_id = setup.members.orchestrator.thread_id.clone();
    let turn = TurnContext {
        ctx,
        run_id: &setup.run_id,
        crew_thread_id: &crew_thread_id,
        phase: TurnPhase::Decision,
        step_starts_after: place.starts_after,
        resume: ResumeContext {
            user_prompt: &config.prompt,
            rules: &setup.rules,
            plan_path: &plan_path,
            roster: &setup.roster,
            round_prompt: &round_prompt,
        },
    };
    let nudge = NudgePlan {
        prompt,
        nudge: nudge_text,
        missing_reason: "Orchestrator finished without calling declare_done or send_back.",
    };
    let result = run_turn_with_nudge(
        &turn,
        &mut setup.members.orchestrator,
        nudge,
        tool_events,
        extract_decision_choice,
    )
    .await?;
    save_plan_if_changed(ctx, setup).await?;
    let choice = match result {
        StepResult::Ok(choice) => choice,
        StepResult::Stopped(run) => return Ok(StepResult::Stopped(run)),
    };
    apply_decision_choice(ctx, config, setup, (place.round, step), choice).await
}

fn extract_decision_choice(reports: &[RoleReport]) -> Option<DecisionOutcome> {
    let asked = reports.iter().rev().find_map(|report| {
        matches!(report, RoleReport::ContractChangeAsked)
            .then_some(DecisionOutcome::AskContractChange)
    });
    let decided = asked.or_else(|| {
        reports.iter().rev().find_map(|report| match report {
            RoleReport::Done => Some(DecisionOutcome::Done),
            RoleReport::SendBack(feedback) => Some(DecisionOutcome::SendBack(feedback.clone())),
            RoleReport::ContractSet
            | RoleReport::BuilderInstructions(_)
            | RoleReport::ContractChangeAsked
            | RoleReport::Ready(_)
            | RoleReport::Disputed
            | RoleReport::Review(_) => None,
        })
    });
    decided.or_else(|| {
        reports
            .contains(&RoleReport::Disputed)
            .then_some(DecisionOutcome::AskReviewer)
    })
}

async fn apply_decision_choice(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    (round, step): (Round, DecideStep),
    choice: DecisionOutcome,
) -> Result<StepResult<()>, CrewRunnerError> {
    let findings = load_findings(ctx, &setup.run_id).await?;
    let (decision, next) = match choice {
        DecisionOutcome::Done => (
            decided(DecisionEvent::DeclareDone {
                auto_check: AutoCheckStatus::Passed,
                blockers: NonEmpty::from_vec(findings.open_blockers())
                    .map_or(BlockerStatus::NoneOpen, BlockerStatus::Open),
            }),
            CrewStep::Land,
        ),
        DecisionOutcome::AskContractChange => return Ok(StepResult::Ok(())),
        DecisionOutcome::AskReviewer => (
            decided(DecisionEvent::AskReviewer),
            CrewStep::Review(ReviewStep {
                test_command: step.test_command,
                receipt: step.receipt,
                purpose: ReviewPurpose::AnswerDisputes,
            }),
        ),
        DecisionOutcome::SendBack(feedback) => (
            send_back_or_stop(config, &findings, round),
            CrewStep::Build(BuildStep {
                test_command: step.test_command,
                instructions: feedback,
                failed_checks: 0,
            }),
        ),
    };
    let slot_id = config.orchestrator.slot_id.clone();
    let stop_entry = move |run: &CrewRun| {
        breaker_trip(run).map(|trip| NewFeedEntry {
            slot_id,
            role: CrewRole::Orchestrator,
            kind: CrewFeedKind::BreakerTripped,
            summary: why_stopped(trip, run.round_limit),
        })
    };
    let advanced = advance_with_feed(ctx, &setup.run_id, [decision], next, stop_entry).await;
    let stored = match advanced {
        Err(CrewRunnerError::Refused(Refused::OpenBlockers)) => {
            let stopped = stop_run_on_error(
                ctx,
                &setup.run_id,
                &config.orchestrator.slot_id,
                CrewRole::Orchestrator,
                "Orchestrator tried to declare done while a blocker remained open.",
            )
            .await?;
            return Ok(StepResult::Stopped(Box::new(stopped)));
        }
        advanced => advanced?,
    };
    Ok(match breaker_trip(&stored.run) {
        Some(_) => StepResult::Stopped(Box::new(stored)),
        None => StepResult::Ok(()),
    })
}

fn decided(event: DecisionEvent) -> RunEvent {
    RunEvent::Phase(PhaseEvent::Decision(event))
}

fn send_back_or_stop(config: &CrewLaunchConfig, findings: &Findings, round: Round) -> RunEvent {
    let rounds = RoundFindings::history(findings, round);
    match breaker(&config.rules.stop_early_when, &rounds) {
        Some(trip) => RunEvent::BreakerTripped(trip),
        None => decided(DecisionEvent::SendBack {
            parts: single_part(&config.builder.slot_id, PartState::WaitingForFreeBuilder),
        }),
    }
}

fn why_stopped(trip: BreakerTrip, limit: RoundLimit) -> String {
    let why = match trip {
        BreakerTrip::RoundLimitReached => {
            return format!("Stopped after reaching the {}-round limit.", limit.get());
        }
        BreakerTrip::BlockersIncreased => "the last round left more blockers than before",
        BreakerTrip::BlockerSurvivedTwoRounds => {
            "a blocker is still open after two tries to fix it"
        }
        BreakerTrip::NoBlockerResolved => "the last round fixed none of the blockers",
        BreakerTrip::TooManyWatchTriggers => "the Builder needed help too often",
        BreakerTrip::TooManyCheckFailures => "the checks failed too often",
    };
    format!("Stopped because {why}.")
}
