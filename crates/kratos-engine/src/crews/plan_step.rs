use kratos_crews::run::{PhaseEvent, PlanEvent, RunEvent};
use kratos_protocol::crews::{CrewRole, CrewRunId};

use crate::crews::folders::{CrewFolderError, RunFolder};
use crate::crews::old_tests::current_contract;
use crate::crews::runner::{
    CrewLaunchConfig, CrewRunContext, CrewRunnerError, CrewSetup, SavedPlan, StepResult,
};
use crate::crews::steps::{BaseStep, CrewStep, RoleReport, StepPlace, advance};
use crate::crews::tools::RunToolReceiver;
use crate::crews::turns::{
    NudgePlan, ResumeContext, TurnContext, TurnPhase, role_turn_text, run_turn_with_nudge,
};
use crate::store_thread::StoreThread;

pub(super) async fn run_plan_step(
    ctx: &CrewRunContext,
    config: &CrewLaunchConfig,
    setup: &mut CrewSetup,
    place: StepPlace,
    tool_events: &mut RunToolReceiver,
) -> Result<StepResult<()>, CrewRunnerError> {
    let plan_path = setup.run_folder.plan_path();
    let round_prompt = place
        .start
        .round_prompt("Begin by writing the plan.".to_owned());
    let prompt = role_turn_text(
        &mut setup.members.orchestrator,
        CrewRole::Orchestrator,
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
        phase: TurnPhase::Plan,
        step_starts_after: place.starts_after,
        resume: ResumeContext {
            user_prompt: &config.prompt,
            rules: &setup.rules,
            plan_path: &plan_path,
            roster: &setup.roster,
            round_prompt: &round_prompt,
        },
    };
    let plan = NudgePlan {
        prompt,
        nudge: "Call `set_contract` (if not already called) and `dispatch_builder` now.",
        missing_reason: "Orchestrator finished without calling set_contract and dispatch_builder.",
    };
    let instructions = match run_turn_with_nudge(
        &turn,
        &mut setup.members.orchestrator,
        plan,
        tool_events,
        extract_plan_reports,
    )
    .await?
    {
        StepResult::Ok(instructions) => instructions,
        StepResult::Stopped(run) => return Ok(StepResult::Stopped(run)),
    };
    save_plan_if_changed(ctx, setup).await?;
    let contract = current_contract(ctx, &setup.run_id).await?;
    advance(
        ctx,
        &setup.run_id,
        [RunEvent::Phase(PhaseEvent::Plan(PlanEvent::Ready))],
        CrewStep::CheckBase(BaseStep {
            test_command: contract.test_command,
            instructions,
        }),
    )
    .await?;
    Ok(StepResult::Ok(()))
}

fn extract_plan_reports(reports: &[RoleReport]) -> Option<String> {
    reports
        .iter()
        .find(|report| matches!(report, RoleReport::ContractSet))?;
    reports.iter().rev().find_map(|report| match report {
        RoleReport::BuilderInstructions(instructions) => Some(instructions.clone()),
        RoleReport::ContractSet
        | RoleReport::ContractChangeAsked
        | RoleReport::Ready(_)
        | RoleReport::Review(_)
        | RoleReport::SendBack(_)
        | RoleReport::Disputed
        | RoleReport::Done => None,
    })
}

pub(super) async fn save_plan_if_changed(
    ctx: &CrewRunContext,
    setup: &mut CrewSetup,
) -> Result<(), CrewRunnerError> {
    save_plan_file_if_changed(
        &ctx.store,
        &setup.run_id,
        &setup.run_folder,
        &mut setup.last_saved_plan,
    )
    .await
}

pub(super) fn read_plan_or_last_saved(
    run_folder: &RunFolder,
    last_saved_plan: &SavedPlan,
) -> Result<String, CrewRunnerError> {
    match run_folder.read_plan() {
        Ok(plan) => Ok(plan),
        Err(CrewFolderError::NotPlainFile { .. }) => Ok(saved_plan_text(last_saved_plan)),
        Err(CrewFolderError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            Ok(saved_plan_text(last_saved_plan))
        }
        Err(error) => Err(CrewRunnerError::Folder(error)),
    }
}

fn saved_plan_text(last_saved_plan: &SavedPlan) -> String {
    match last_saved_plan {
        SavedPlan::Saved(text) => text.clone(),
        SavedPlan::Unsaved => String::new(),
    }
}

async fn save_plan_file_if_changed(
    store: &StoreThread,
    run_id: &CrewRunId,
    run_folder: &RunFolder,
    last_saved_plan: &mut SavedPlan,
) -> Result<(), CrewRunnerError> {
    let plan = match run_folder.read_plan() {
        Ok(plan) => plan,
        Err(CrewFolderError::NotPlainFile { .. }) => return Ok(()),
        Err(CrewFolderError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            return Ok(());
        }
        Err(error) => return Err(CrewRunnerError::Folder(error)),
    };
    if matches!(last_saved_plan, SavedPlan::Saved(previous) if previous == &plan) {
        return Ok(());
    }
    let run_id = run_id.clone();
    let markdown = plan.clone();
    store
        .call(move |store| store.record_plan_version(&run_id, &markdown).map(drop))
        .await?;
    *last_saved_plan = SavedPlan::Saved(plan);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::crews::test_support::seed_run;

    #[tokio::test]
    async fn save_plan_if_changed_saves_nothing_before_the_first_write_and_skips_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = kratos_store::Store::open(dir.path()).unwrap();
        let (_, run_id) = seed_run(&mut store, "run-plan", dir.path());
        let run_folder = RunFolder::open(dir.path(), &run_id).unwrap();
        let (store_thread, jobs) = crate::store_thread::channel();
        let worker = std::thread::spawn(move || jobs.run(store));
        let mut last_saved = SavedPlan::Unsaved;

        save_plan_file_if_changed(&store_thread, &run_id, &run_folder, &mut last_saved)
            .await
            .unwrap();
        save_plan_file_if_changed(&store_thread, &run_id, &run_folder, &mut last_saved)
            .await
            .unwrap();
        run_folder.write_plan("# v2\n").unwrap();
        save_plan_file_if_changed(&store_thread, &run_id, &run_folder, &mut last_saved)
            .await
            .unwrap();

        let versions = store_thread
            .call(move |store| store.plan_versions(&run_id))
            .await
            .unwrap();
        drop(store_thread);
        worker.join().unwrap();

        let contents: Vec<&str> = versions.iter().map(|v| v.markdown.as_str()).collect();
        assert_eq!(contents, vec!["# v2\n"]);
    }
}
