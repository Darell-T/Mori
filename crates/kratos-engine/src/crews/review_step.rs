use std::path::Path;

use kratos_crews::diff::Diff;
use kratos_crews::findings::Findings;
use kratos_crews::run::{PhaseEvent, ReviewEvent, RunEvent};
use kratos_protocol::crews::{CrewRole, Round};

use crate::crews::contract_change::ContractChange;
use crate::crews::plan_step::read_plan_or_last_saved;
use crate::crews::prompts;
use crate::crews::runner::{
    CrewLaunchConfig, CrewRunContext, CrewRunnerError, CrewSetup, StepResult, load_findings,
};
use crate::crews::steps::{
    CrewStep, DecideStep, ReviewPurpose, ReviewStep, RoleReport, StepPlace, advance,
};
use crate::crews::tools::RunToolReceiver;
use crate::crews::turns::{
    NudgePlan, ResumeContext, TurnContext, TurnPhase, role_turn_text, run_turn_with_nudge,
    sync_role_session,
};

pub(super) async fn run_review_step(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &mut CrewSetup,
    place: StepPlace,
    step: ReviewStep,
    tool_events: &mut RunToolReceiver,
) -> Result<StepResult<()>, CrewRunnerError> {
    let plan_path = setup.run_folder.plan_path();
    let (text, round_prompt) =
        build_reviewer_prompt(ctx, config, setup, place, &step, &plan_path).await?;
    let crew_thread_id = setup.members.orchestrator.thread_id.clone();
    let turn = TurnContext {
        ctx,
        run_id: &setup.run_id,
        crew_thread_id: &crew_thread_id,
        phase: TurnPhase::Review,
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
        nudge: step.purpose.nudge(),
        missing_reason: "Reviewer finished without calling submit_review.",
    };
    let outcome = run_turn_with_nudge(
        &turn,
        &mut setup.members.reviewer,
        nudge,
        tool_events,
        extract_review_summary,
    )
    .await?;
    let summary = match outcome {
        StepResult::Ok(summary) => summary,
        StepResult::Stopped(run) => return Ok(StepResult::Stopped(run)),
    };
    advance(
        ctx,
        &setup.run_id,
        [RunEvent::Phase(PhaseEvent::Review(ReviewEvent::Submitted))],
        CrewStep::Decide(DecideStep {
            test_command: step.test_command,
            receipt: step.receipt,
            review_summary: summary,
            contract_change: ContractChange::NotAsked,
        }),
    )
    .await?;
    Ok(StepResult::Ok(()))
}

struct RoundCommits {
    before: String,
    current: String,
}

async fn round_commits(
    ctx: &CrewRunContext,
    setup: &CrewSetup,
    round: Round,
) -> Result<RoundCommits, CrewRunnerError> {
    let lookup = setup.run_id.clone();
    let commits = ctx
        .store
        .call(move |store| store.crew_commits(&lookup))
        .await?;
    let current = commits
        .iter()
        .find(|commit| commit.round == round)
        .map(|commit| commit.commit_sha.clone())
        .ok_or_else(|| {
            CrewRunnerError::Protocol(format!("round {} has no saved commit", round.get()))
        })?;
    let before = commits
        .iter()
        .rfind(|commit| commit.round < round)
        .map_or_else(
            || setup.base_commit.clone(),
            |commit| commit.commit_sha.clone(),
        );
    Ok(RoundCommits { before, current })
}

async fn build_reviewer_prompt(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &mut CrewSetup,
    place: StepPlace,
    step: &ReviewStep,
    plan_path: &Path,
) -> Result<(String, String), CrewRunnerError> {
    let commits = round_commits(ctx, setup, place.round).await?;
    setup
        .folders
        .sync_reviewer_copy(&ctx.worktrees, &commits.current)
        .await?;
    let findings = load_findings(ctx, &setup.run_id).await?;
    let round_prompt = match step.purpose {
        ReviewPurpose::NewWork => {
            new_work_prompt(ctx, config, setup, place.round, step, (&commits, &findings)).await?
        }
        ReviewPurpose::AnswerDisputes => {
            prompts::dispute_round_prompt(place.round, &setup.base_commit, &findings)
        }
    };
    let round_prompt = place.start.round_prompt(round_prompt);
    sync_role_session(ctx, &mut setup.members.reviewer).await?;
    let full = role_turn_text(
        &mut setup.members.reviewer,
        CrewRole::Reviewer,
        &config.prompt,
        &setup.rules,
        plan_path,
        &setup.roster,
        round_prompt.clone(),
    );
    Ok((full, round_prompt))
}

async fn new_work_prompt(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &CrewSetup,
    round: Round,
    step: &ReviewStep,
    (commits, findings): (&RoundCommits, &Findings),
) -> Result<String, CrewRunnerError> {
    let folder = &setup.builder_worktree.path;
    let worktrees = &ctx.worktrees;
    let diff = worktrees
        .diff_range(folder, &commits.before, &commits.current)
        .await?;
    let whole_diff = worktrees
        .diff_range(folder, &setup.base_commit, &commits.current)
        .await?;
    let plan = read_plan_or_last_saved(&setup.run_folder, &setup.last_saved_plan)?;
    let review_md = std::fs::read_to_string(config.project.join("REVIEW.md")).ok();
    let whole_change = Diff::parse(&whole_diff);
    let look = config.rules.security_look;
    let security = prompts::security_section(look, review_md.as_deref(), &whole_change);
    Ok(prompts::reviewer_round_prompt(
        round,
        &config.prompt,
        &plan,
        &step.receipt,
        prompts::DiffContext {
            base_commit: &setup.base_commit,
            label: &diff_range_label(round),
            text: &diff,
        },
        findings,
        &security,
    ))
}

fn extract_review_summary(reports: &[RoleReport]) -> Option<String> {
    reports.iter().rev().find_map(|report| match report {
        RoleReport::Review(summary) => Some(summary.clone()),
        RoleReport::ContractSet
        | RoleReport::ContractChangeAsked
        | RoleReport::BuilderInstructions(_)
        | RoleReport::Ready(_)
        | RoleReport::SendBack(_)
        | RoleReport::Disputed
        | RoleReport::Done => None,
    })
}

fn diff_range_label(round: Round) -> String {
    if round == Round::FIRST {
        format!("base..r{}", round.get())
    } else {
        format!("r{}..r{}", round.get() - 1, round.get())
    }
}
