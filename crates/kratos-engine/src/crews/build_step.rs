use kratos_crews::run::{AutoCheckEvent, BaseBranchEvent, PartEvent, PhaseEvent, RunEvent};
use kratos_protocol::crews::{
    BreakerTrip, CrewFeedKind, CrewRole, CrewRun, CrewRunId, CrewWork, NonEmpty, PartId, PartRun,
    PartState, Phase, RosterSlotId, Round, RunState,
};
use kratos_store::{NewCrewCommit, NewFeedEntry};

use crate::crews::agent_waits::SINGLE_PART_ID;
use crate::crews::old_tests::{
    check_round, clear_reports, current_contract, put_back_locked_files,
    save_results_before_building,
};
use crate::crews::plan_step::read_plan_or_last_saved;
use crate::crews::prompts;
use crate::crews::prompts::{CheckOutcome, CheckReceipt};
use crate::crews::runner::{
    CrewLaunchConfig, CrewRunContext, CrewRunnerError, CrewSetup, StepResult, load_findings,
    transition, transition_with_feed,
};
use crate::crews::steps::{
    BaseStep, BuildStep, CheckStep, CommitStep, CrewStep, ReviewPurpose, ReviewStep, RoleReport,
    StepPlace, StepStart, advance,
};
use crate::crews::tools::RunToolReceiver;
use crate::crews::turns::{
    NudgePlan, ResumeContext, TurnContext, TurnPhase, role_turn_text, run_turn_with_nudge,
    sync_role_session,
};

pub(super) async fn run_base_step(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    step: BaseStep,
) -> Result<StepResult<()>, CrewRunnerError> {
    let contract = current_contract(ctx, &setup.run_id).await?;
    save_results_before_building(ctx, config, setup, &contract).await?;
    advance(
        ctx,
        &setup.run_id,
        [RunEvent::Phase(PhaseEvent::BaseBranch(
            BaseBranchEvent::Passed {
                parts: single_part(&config.builder.slot_id, PartState::WaitingForFreeBuilder),
            },
        ))],
        CrewStep::Build(BuildStep {
            test_command: step.test_command,
            instructions: step.instructions,
            failed_checks: 0,
        }),
    )
    .await?;
    Ok(StepResult::Ok(()))
}

pub(super) async fn run_check_step(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    place: StepPlace,
    step: CheckStep,
) -> Result<StepResult<()>, CrewRunnerError> {
    let round = place.round;
    let mut put_back = step.put_back.clone();
    if place.start == StepStart::AfterRestart {
        let message = format!(
            "round {}: changes made while the crew was paused",
            round.get()
        );
        put_back.extend(commit_round(ctx, config, setup, round, &message).await?);
    }
    let contract = current_contract(ctx, &setup.run_id).await?;
    let receipt = check_round(ctx, config, setup, &contract, put_back).await?;
    match receipt.outcome {
        CheckOutcome::Passed => {
            advance(
                ctx,
                &setup.run_id,
                [RunEvent::Phase(PhaseEvent::AutoCheck(
                    AutoCheckEvent::Passed,
                ))],
                CrewStep::Review(ReviewStep {
                    test_command: step.test_command,
                    receipt,
                    purpose: ReviewPurpose::NewWork,
                }),
            )
            .await?;
            Ok(StepResult::Ok(()))
        }
        CheckOutcome::OldTestsBroken { .. }
        | CheckOutcome::Failed { .. }
        | CheckOutcome::TimedOut => {
            handle_auto_check_failure(ctx, config, setup, round, step, &receipt).await
        }
    }
}

async fn handle_auto_check_failure(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    round: Round,
    step: CheckStep,
    receipt: &CheckReceipt,
) -> Result<StepResult<()>, CrewRunnerError> {
    let failed_checks = step.failed_checks.saturating_add(1);
    if failed_checks >= config.rules.failed_checks_before_asking.get() {
        let builder_said = last_ready_summary(ctx, &setup.run_id).await?;
        let entry = NewFeedEntry {
            slot_id: config.builder.slot_id.clone(),
            role: CrewRole::Builder,
            kind: CrewFeedKind::BreakerTripped,
            summary: format!(
                "Stopped at round {} after {failed_checks} failed auto-checks.{} The Builder's last report: {builder_said}",
                round.get(),
                broken_old_tests(receipt),
            ),
        };
        let paused = transition_with_feed(
            ctx,
            &setup.run_id,
            RunEvent::BreakerTripped(BreakerTrip::TooManyCheckFailures),
            entry,
        )
        .await?;
        return Ok(StepResult::Stopped(Box::new(paused)));
    }
    advance(
        ctx,
        &setup.run_id,
        [RunEvent::Phase(PhaseEvent::AutoCheck(
            AutoCheckEvent::Failed {
                parts: single_part(&config.builder.slot_id, PartState::WaitingForFreeBuilder),
            },
        ))],
        CrewStep::Build(BuildStep {
            test_command: step.test_command,
            instructions: prompts::failed_check_instructions(receipt),
            failed_checks,
        }),
    )
    .await?;
    Ok(StepResult::Ok(()))
}

fn broken_old_tests(receipt: &CheckReceipt) -> String {
    match &receipt.outcome {
        CheckOutcome::OldTestsBroken { breaks } => format!(
            " The Test command passed, but old tests are broken:\n{}\n",
            prompts::break_lines(breaks)
        ),
        CheckOutcome::Passed | CheckOutcome::Failed { .. } | CheckOutcome::TimedOut => {
            String::new()
        }
    }
}

async fn start_waiting_builder(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
) -> Result<(), CrewRunnerError> {
    let lookup = run_id.clone();
    let stored = ctx.store.call(move |store| store.crew_run(&lookup)).await?;
    if is_builder_waiting(&stored.run) {
        transition(
            ctx,
            run_id,
            RunEvent::Phase(PhaseEvent::Part {
                part_id: PartId::new(SINGLE_PART_ID.to_owned()),
                event: PartEvent::Started,
            }),
        )
        .await?;
    }
    Ok(())
}

fn is_builder_waiting(run: &CrewRun) -> bool {
    let (RunState::NoPrYet(CrewWork::InPhase(Phase::Building { parts, .. }))
    | RunState::PrOpen {
        work: CrewWork::InPhase(Phase::Building { parts, .. }),
        ..
    }) = &run.state
    else {
        return false;
    };
    parts
        .iter()
        .any(|part| matches!(part.state, PartState::WaitingForFreeBuilder))
}

pub(super) async fn run_build_step(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &mut CrewSetup,
    place: StepPlace,
    step: BuildStep,
    tool_events: &mut RunToolReceiver,
) -> Result<StepResult<()>, CrewRunnerError> {
    start_waiting_builder(ctx, &setup.run_id).await?;
    sync_role_session(ctx, &mut setup.members.builder).await?;
    let plan = read_plan_or_last_saved(&setup.run_folder, &setup.last_saved_plan)?;
    let plan_path = setup.run_folder.plan_path();
    let findings = load_findings(ctx, &setup.run_id).await?;
    let contract = current_contract(ctx, &setup.run_id).await?;
    let round_prompt = place.start.round_prompt(prompts::builder_round_prompt(
        place.round,
        prompts::BuilderPlace {
            folder: &setup.builder_worktree.path,
            base_commit: &setup.base_commit,
        },
        &plan,
        &step.instructions,
        &contract.tests_allowed_to_change,
        &findings,
    ));
    let text = role_turn_text(
        &mut setup.members.builder,
        CrewRole::Builder,
        &config.prompt,
        &setup.rules,
        &plan_path,
        &setup.roster,
        round_prompt.clone(),
    );
    let crew_thread_id = setup.members.orchestrator.thread_id.clone();
    let turn = TurnContext {
        ctx,
        run_id: &setup.run_id,
        crew_thread_id: &crew_thread_id,
        phase: TurnPhase::Builder,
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
        prompt: text,
        nudge: "Call `ready` now with a short summary of your work.",
        missing_reason: "Builder finished without calling ready.",
    };
    let summary = match run_turn_with_nudge(
        &turn,
        &mut setup.members.builder,
        nudge,
        tool_events,
        extract_ready_summary,
    )
    .await?
    {
        StepResult::Ok(summary) => summary,
        StepResult::Stopped(run) => return Ok(StepResult::Stopped(run)),
    };
    advance(
        ctx,
        &setup.run_id,
        [RunEvent::Phase(PhaseEvent::Part {
            part_id: PartId::new(SINGLE_PART_ID.to_owned()),
            event: PartEvent::ReadyForMergeCheck,
        })],
        CrewStep::Commit(CommitStep {
            test_command: step.test_command,
            summary,
            failed_checks: step.failed_checks,
        }),
    )
    .await?;
    Ok(StepResult::Ok(()))
}

fn extract_ready_summary(reports: &[RoleReport]) -> Option<String> {
    reports.iter().rev().find_map(|report| match report {
        RoleReport::Ready(summary) => Some(summary.clone()),
        RoleReport::ContractSet
        | RoleReport::ContractChangeAsked
        | RoleReport::BuilderInstructions(_)
        | RoleReport::Review(_)
        | RoleReport::SendBack(_)
        | RoleReport::Disputed
        | RoleReport::Done => None,
    })
}

pub(super) async fn run_commit_step(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    round: Round,
    step: CommitStep,
) -> Result<StepResult<()>, CrewRunnerError> {
    let message = format!("round {}: {}", round.get(), step.summary);
    let put_back = commit_round(ctx, config, setup, round, &message).await?;
    advance(
        ctx,
        &setup.run_id,
        [RunEvent::Phase(PhaseEvent::Part {
            part_id: PartId::new(SINGLE_PART_ID.to_owned()),
            event: PartEvent::Merged,
        })],
        CrewStep::Check(CheckStep {
            test_command: step.test_command,
            failed_checks: step.failed_checks,
            put_back,
        }),
    )
    .await?;
    Ok(StepResult::Ok(()))
}

async fn commit_round(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    round: Round,
    message: &str,
) -> Result<Vec<String>, CrewRunnerError> {
    let contract = current_contract(ctx, &setup.run_id).await?;
    let _ = clear_reports(ctx, setup, &setup.builder_worktree.path, &contract).await?;
    let put_back = put_back_locked_files(ctx, config, setup, &contract).await?;
    let commit_sha = ctx
        .worktrees
        .commit_all_if_dirty(&setup.builder_worktree.path, message)
        .await?;
    let run_id = setup.run_id.clone();
    let commit = NewCrewCommit {
        round,
        commit_sha,
        slot_id: config.builder.slot_id.clone(),
        role: CrewRole::Builder,
        thread_id: setup.members.builder.thread_id.clone(),
    };
    ctx.store
        .call(move |store| store.record_crew_commit(&run_id, &commit).map(drop))
        .await?;
    setup
        .folders
        .sync_orchestrator_copy(&ctx.worktrees, &config.crew_branch)
        .await?;
    Ok(put_back)
}

pub(super) fn breaker_trip(run: &CrewRun) -> Option<BreakerTrip> {
    match &run.state {
        RunState::NoPrYet(CrewWork::PausedByBreaker { trip, .. })
        | RunState::PrOpen {
            work: CrewWork::PausedByBreaker { trip, .. },
            ..
        } => Some(*trip),
        RunState::NoPrYet(_)
        | RunState::PrOpen { .. }
        | RunState::WaitingForOtherCrewPr { .. }
        | RunState::PrMerged { .. }
        | RunState::Ended { .. } => None,
    }
}

pub(super) async fn last_ready_summary(
    ctx: &CrewRunContext,
    run_id: &CrewRunId,
) -> Result<String, CrewRunnerError> {
    let run_id = run_id.clone();
    let feed = ctx
        .store
        .call(move |store| store.crew_feed(&run_id))
        .await?;
    Ok(feed
        .into_iter()
        .rfind(|entry| entry.kind == CrewFeedKind::Ready)
        .map(|entry| entry.summary)
        .unwrap_or_default())
}

pub(super) fn single_part(builder_slot: &RosterSlotId, state: PartState) -> NonEmpty<PartRun> {
    NonEmpty::singleton(PartRun {
        part_id: PartId::new(SINGLE_PART_ID.to_owned()),
        builder: builder_slot.clone(),
        state,
    })
}
