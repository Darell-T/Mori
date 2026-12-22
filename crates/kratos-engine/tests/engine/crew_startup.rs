use std::num::NonZeroU8;

use kratos_protocol::crews::{
    AgentState, CrewFeedKind, CrewMembers, CrewRun, CrewRunId, CrewWork, Phase, RunState,
};
use kratos_store::{NewCrewRun, Store};
use serde_json::json;

use crate::running_engine::RunningEngine;

#[test]
fn the_engine_pauses_a_crew_that_was_working_when_it_last_stopped() {
    let home = tempfile::tempdir().unwrap();
    let run_id = CrewRunId::new("run-1".to_owned());
    {
        let mut store = Store::open(home.path()).unwrap();
        let request = json!({ "name": "repo", "path": home.path() });
        let workspace = store
            .create_workspace(&serde_json::from_value(request).unwrap())
            .unwrap();
        store
            .create_crew_run(&NewCrewRun {
                id: run_id.clone(),
                workspace_id: workspace.id,
                title: "Greet".to_owned(),
                prompt: "Greet people.".to_owned(),
                crew_branch: "greet".to_owned(),
                base_commit: "abc123".to_owned(),
                run_dir: "run-1".to_owned(),
                run: CrewRun::start(CrewMembers::OrchestratorBuilderAndReviewer, NonZeroU8::MIN),
            })
            .unwrap();
    }

    let engine = RunningEngine::start(home.path());
    engine.client().get("/api/health").unwrap();
    drop(engine);

    let store = Store::open(home.path()).unwrap();
    assert_eq!(
        store.crew_run(&run_id).unwrap().run.state,
        RunState::NoPrYet(CrewWork::PausedByRestart {
            phase: Phase::WritingPlan(AgentState::Running)
        })
    );
    let feed = store.crew_feed(&run_id).unwrap();
    assert_eq!(feed.len(), 1);
    assert_eq!(feed[0].kind, CrewFeedKind::PausedByRestart);
}
