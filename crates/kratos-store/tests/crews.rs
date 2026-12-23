use std::num::{NonZeroU8, NonZeroU32};

use kratos_protocol::crews::{
    AgentState, BoardPostId, BreakerTrip, CrewBoardKind, CrewFeedKind, CrewMembers, CrewRole,
    CrewRules, CrewRun, CrewRunId, CrewWork, FindingId, NonEmpty, PartId, PartRun, PartState,
    Phase, PhaseSnapshot, PrNumber, RosterSlotId, Round, RoundLimit, RunState,
};
use kratos_protocol::{CreateThread, CreateWorkspace, Seq, Thread, Workspace, WorkspaceId};
use kratos_store::{
    NewBoardItem, NewCrewCommit, NewCrewFinding, NewCrewMember, NewCrewRun, NewFeedEntry, NewPlace,
    Store, StoreError,
};
use serde_json::json;
use tempfile::TempDir;

fn workspace_request(name: &str, path: &str) -> CreateWorkspace {
    serde_json::from_value(json!({ "name": name, "path": path })).unwrap()
}

fn seed_workspace(store: &mut Store) -> Workspace {
    store
        .create_workspace(&workspace_request("repo", "/tmp/repo"))
        .unwrap()
}

fn seed_thread(store: &mut Store, workspace: &Workspace, title: &str, provider: &str) -> Thread {
    let request: CreateThread = serde_json::from_value(json!({
        "workspaceId": workspace.id.as_str(),
        "title": title,
        "provider": provider,
    }))
    .unwrap();
    store
        .create_thread(
            &request,
            &NewPlace::ProjectFolder {
                folder: workspace.path.clone(),
            },
        )
        .unwrap()
}

fn sample_new_run(workspace_id: &WorkspaceId) -> NewCrewRun {
    NewCrewRun {
        id: CrewRunId::new(uuid::Uuid::new_v4().to_string()),
        workspace_id: workspace_id.clone(),
        title: "Add crew store".to_owned(),
        prompt: "Build the SQLite store for crew runs.".to_owned(),
        crew_branch: "add-crew-store".to_owned(),
        base_commit: "abc123def456".to_owned(),
        run_dir: "/tmp/repo/.kratos/crews/run-1".to_owned(),
        run: CrewRun::start(CrewMembers::OrchestratorBuilderAndReviewer, NonZeroU8::MIN),
    }
}

#[test]
fn a_run_reopened_after_a_crash_is_in_the_same_state() {
    let home: TempDir = tempfile::tempdir().unwrap();
    let (run_id, expected_paused, second_id, expected_building) = {
        let mut store = Store::open(home.path()).unwrap();
        let workspace = seed_workspace(&mut store);
        let first = store
            .create_crew_run(&sample_new_run(&workspace.id))
            .unwrap();
        let paused_run = CrewRun {
            members: CrewMembers::OrchestratorBuilderAndReviewer,
            rules: CrewRules::default(),
            round_limit: RoundLimit::new(4).unwrap(),
            max_parallel_builders: NonZeroU8::MIN,
            state: RunState::PrOpen {
                pr: PrNumber::new(151).unwrap(),
                work: CrewWork::PausedByBreaker {
                    paused_in: PhaseSnapshot::AutoCheck(Round::new(2).unwrap()),
                    trip: BreakerTrip::NoBlockerResolved,
                },
            },
        };
        let saved = store
            .transition_crew_run::<&'static str>(&first.id, |_| Ok(paused_run.clone()))
            .unwrap()
            .unwrap();
        assert_eq!(saved.run, paused_run);

        let second = store
            .create_crew_run(&sample_new_run(&workspace.id))
            .unwrap();
        let building_run = CrewRun {
            members: CrewMembers::BuilderAndReviewer,
            rules: CrewRules::default(),
            round_limit: RoundLimit::DEFAULT,
            max_parallel_builders: NonZeroU8::new(2).unwrap(),
            state: RunState::NoPrYet(CrewWork::InPhase(Phase::Building {
                round: Round::new(2).unwrap(),
                parts: NonEmpty::singleton(PartRun {
                    part_id: PartId::new("p1".to_owned()),
                    builder: RosterSlotId::new("builder-1".to_owned()),
                    state: PartState::BuilderWorking(AgentState::Running),
                }),
            })),
        };
        let transitioned = store
            .transition_crew_run::<&'static str>(&second.id, |_| Ok(building_run.clone()))
            .unwrap()
            .unwrap();
        assert_eq!(transitioned.run, building_run);

        (first.id, saved, second.id, transitioned)
    };

    let reopened = Store::open(home.path()).unwrap();
    assert_eq!(reopened.crew_run(&run_id).unwrap(), expected_paused);
    assert_eq!(reopened.crew_run(&second_id).unwrap(), expected_building);
    let listed = reopened
        .list_crew_runs(&expected_paused.workspace_id)
        .unwrap();
    assert_eq!(listed.len(), 2);
    assert!(listed.contains(&expected_paused));
    assert!(listed.contains(&expected_building));
}

#[test]
fn every_plan_version_is_kept_in_order() {
    let home = tempfile::tempdir().unwrap();
    let (run_id, v1, v2, v3) = {
        let mut store = Store::open(home.path()).unwrap();
        let workspace = seed_workspace(&mut store);
        let run = store
            .create_crew_run(&sample_new_run(&workspace.id))
            .unwrap();
        let v1 = store.record_plan_version(&run.id, "# Plan v1").unwrap();
        let v2 = store.record_plan_version(&run.id, "# Plan v2").unwrap();
        let v3 = store.record_plan_version(&run.id, "# Plan v3").unwrap();
        (run.id, v1, v2, v3)
    };

    let reopened = Store::open(home.path()).unwrap();
    let versions = reopened.plan_versions(&run_id).unwrap();
    assert_eq!(versions, vec![v1, v2, v3]);
    assert_eq!(versions[0].version, NonZeroU32::new(1).unwrap());
    assert_eq!(versions[1].version, NonZeroU32::new(2).unwrap());
    assert_eq!(versions[2].version, NonZeroU32::new(3).unwrap());
    assert_eq!(versions[0].markdown, "# Plan v1");
    assert_eq!(versions[1].markdown, "# Plan v2");
    assert_eq!(versions[2].markdown, "# Plan v3");
    assert!(versions.iter().all(|v| v.run_id == run_id));
}

#[test]
fn members_contracts_board_findings_and_feed_survive_reopening() {
    let home = tempfile::tempdir().unwrap();
    let (
        run_id,
        orchestrator_member,
        builder_member,
        reviewer_member,
        c1,
        c2,
        b1,
        b2,
        f1_updated,
        f2,
        e1,
        e2,
    ) = {
        let mut store = Store::open(home.path()).unwrap();
        let workspace = seed_workspace(&mut store);
        let run = store
            .create_crew_run(&sample_new_run(&workspace.id))
            .unwrap();
        let orch_thread = seed_thread(&mut store, &workspace, "Orchestrator", "claude");
        let build_thread = seed_thread(&mut store, &workspace, "Builder", "codex");
        let rev_thread = seed_thread(&mut store, &workspace, "Reviewer", "claude");

        let orchestrator_member = store
            .add_crew_member(
                &run.id,
                &NewCrewMember {
                    slot_id: RosterSlotId::new("orchestrator".to_owned()),
                    role: CrewRole::Orchestrator,
                    thread_id: orch_thread.id,
                },
            )
            .unwrap();
        let builder_member = store
            .add_crew_member(
                &run.id,
                &NewCrewMember {
                    slot_id: RosterSlotId::new("builder-1".to_owned()),
                    role: CrewRole::Builder,
                    thread_id: build_thread.id,
                },
            )
            .unwrap();
        let reviewer_member = store
            .add_crew_member(
                &run.id,
                &NewCrewMember {
                    slot_id: RosterSlotId::new("reviewer".to_owned()),
                    role: CrewRole::Reviewer,
                    thread_id: rev_thread.id,
                },
            )
            .unwrap();

        let c1 = store
            .record_contract_version(&run.id, &json!({ "version": 1, "tests": ["a"] }))
            .unwrap();
        let c2 = store
            .record_contract_version(&run.id, &json!({ "version": 2, "tests": ["a", "b"] }))
            .unwrap();

        let b1 = store
            .append_board_item(
                &run.id,
                &NewBoardItem {
                    post_id: BoardPostId::new("post-1".to_owned()),
                    author_slot: RosterSlotId::new("orchestrator".to_owned()),
                    author_role: CrewRole::Orchestrator,
                    kind: CrewBoardKind::Note,
                    body: "Keep the API minimal.".to_owned(),
                },
            )
            .unwrap();
        let b2 = store
            .append_board_item(
                &run.id,
                &NewBoardItem {
                    post_id: BoardPostId::new("post-2".to_owned()),
                    author_slot: RosterSlotId::new("builder-1".to_owned()),
                    author_role: CrewRole::Builder,
                    kind: CrewBoardKind::Question,
                    body: "Which error code on missing run?".to_owned(),
                },
            )
            .unwrap();

        let f1_initial = store
            .upsert_crew_finding(
                &run.id,
                &NewCrewFinding {
                    finding_id: FindingId::new(1).unwrap(),
                    round: Round::FIRST,
                    payload: json!({ "status": "open", "summary": "missing check" }),
                },
            )
            .unwrap();
        let f1_updated = store
            .upsert_crew_finding(
                &run.id,
                &NewCrewFinding {
                    finding_id: FindingId::new(1).unwrap(),
                    round: Round::new(2).unwrap(),
                    payload: json!({ "status": "fixed", "summary": "check added" }),
                },
            )
            .unwrap();
        assert_eq!(f1_updated.created_at, f1_initial.created_at);
        assert_eq!(f1_updated.round, Round::new(2).unwrap());
        let f2 = store
            .upsert_crew_finding(
                &run.id,
                &NewCrewFinding {
                    finding_id: FindingId::new(2).unwrap(),
                    round: Round::new(2).unwrap(),
                    payload: json!({ "status": "open", "summary": "edge case" }),
                },
            )
            .unwrap();

        let e1 = store
            .append_crew_feed(
                &run.id,
                &NewFeedEntry {
                    slot_id: RosterSlotId::new("builder-1".to_owned()),
                    role: CrewRole::Builder,
                    kind: CrewFeedKind::Ready,
                    summary: "Updated crews.rs".to_owned(),
                },
            )
            .unwrap();
        let e2 = store
            .append_crew_feed(
                &run.id,
                &NewFeedEntry {
                    slot_id: RosterSlotId::new("reviewer".to_owned()),
                    role: CrewRole::Reviewer,
                    kind: CrewFeedKind::SubmitReview,
                    summary: "Reported F2".to_owned(),
                },
            )
            .unwrap();

        (
            run.id,
            orchestrator_member,
            builder_member,
            reviewer_member,
            c1,
            c2,
            b1,
            b2,
            f1_updated,
            f2,
            e1,
            e2,
        )
    };

    let reopened = Store::open(home.path()).unwrap();
    assert_eq!(
        reopened.crew_members(&run_id).unwrap(),
        vec![
            builder_member.clone(),
            orchestrator_member.clone(),
            reviewer_member.clone()
        ]
    );
    assert_eq!(
        reopened
            .crew_member_by_thread(&orchestrator_member.thread_id)
            .unwrap(),
        Some(orchestrator_member)
    );
    assert_eq!(
        reopened
            .crew_member_by_thread(&builder_member.thread_id)
            .unwrap(),
        Some(builder_member)
    );
    assert_eq!(
        reopened
            .crew_member_by_thread(&reviewer_member.thread_id)
            .unwrap(),
        Some(reviewer_member)
    );

    assert_eq!(reopened.contract_versions(&run_id).unwrap(), vec![c1, c2]);

    let board = reopened.board_items(&run_id).unwrap();
    assert_eq!(board, vec![b1, b2]);
    assert_eq!(board[0].seq, Seq::new(1));
    assert_eq!(board[1].seq, Seq::new(2));

    let findings = reopened.crew_findings(&run_id).unwrap();
    assert_eq!(findings, vec![f1_updated, f2]);

    let feed = reopened.crew_feed(&run_id).unwrap();
    assert_eq!(feed, vec![e1, e2]);
    assert_eq!(feed[0].seq, Seq::new(1));
    assert_eq!(feed[1].seq, Seq::new(2));
}

#[test]
fn a_refused_transition_writes_nothing_to_the_store() {
    let home = tempfile::tempdir().unwrap();
    let initial = {
        let mut store = Store::open(home.path()).unwrap();
        let workspace = seed_workspace(&mut store);
        let run = store
            .create_crew_run(&sample_new_run(&workspace.id))
            .unwrap();
        let refused = store
            .transition_crew_run(&run.id, |_| Err("refused"))
            .unwrap();
        assert_eq!(refused, Err("refused"));
        run
    };

    let reopened = Store::open(home.path()).unwrap();
    assert_eq!(reopened.crew_run(&initial.id).unwrap(), initial);
}

fn assert_unknown_workspace<T>(result: Result<T, StoreError>, expected: &WorkspaceId) {
    assert!(matches!(result, Err(StoreError::UnknownWorkspace(id)) if &id == expected));
}

fn assert_unknown_run<T>(result: Result<T, StoreError>, expected: &CrewRunId) {
    assert!(matches!(result, Err(StoreError::UnknownCrewRun(id)) if &id == expected));
}

#[test]
fn unknown_crew_run_and_unknown_workspace_return_unknown_refusals() {
    let home = tempfile::tempdir().unwrap();
    let mut store = Store::open(home.path()).unwrap();
    let missing_workspace = WorkspaceId::new("missing-workspace".to_owned());
    let missing_run = CrewRunId::new("missing-run".to_owned());

    assert_unknown_workspace(
        store.create_crew_run(&sample_new_run(&missing_workspace)),
        &missing_workspace,
    );
    assert_unknown_workspace(store.list_crew_runs(&missing_workspace), &missing_workspace);
    assert_unknown_run(store.crew_run(&missing_run), &missing_run);
    assert_unknown_run(
        store.transition_crew_run::<&'static str>(&missing_run, |r| Ok(r.clone())),
        &missing_run,
    );
    assert_unknown_run(store.crew_members(&missing_run), &missing_run);
    assert_unknown_run(
        store.record_contract_version(&missing_run, &json!({})),
        &missing_run,
    );
    assert_unknown_run(store.contract_versions(&missing_run), &missing_run);
    assert_unknown_run(
        store.record_plan_version(&missing_run, "# Plan"),
        &missing_run,
    );
    assert_unknown_run(store.plan_versions(&missing_run), &missing_run);
    assert_unknown_run(store.board_items(&missing_run), &missing_run);
    assert_unknown_run(store.crew_findings(&missing_run), &missing_run);
    assert_unknown_run(store.crew_feed(&missing_run), &missing_run);
    assert_unknown_run(store.crew_commits(&missing_run), &missing_run);
}

#[test]
fn crew_commits_survive_reopening() {
    let home = tempfile::tempdir().unwrap();
    let (run_id, thread_id) = {
        let mut store = Store::open(home.path()).unwrap();
        let workspace = seed_workspace(&mut store);
        let builder = seed_thread(&mut store, &workspace, "builder", "claude");
        let run = store
            .create_crew_run(&sample_new_run(&workspace.id))
            .unwrap();
        store
            .record_crew_commit(
                &run.id,
                &NewCrewCommit {
                    round: Round::FIRST,
                    commit_sha: "1111111111111111111111111111111111111111".to_owned(),
                    slot_id: RosterSlotId::new("builder".to_owned()),
                    role: CrewRole::Builder,
                    thread_id: builder.id.clone(),
                },
            )
            .unwrap();
        (run.id, builder.id)
    };

    let reopened = Store::open(home.path()).unwrap();
    let commits = reopened.crew_commits(&run_id).unwrap();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].round, Round::FIRST);
    assert_eq!(
        commits[0].commit_sha,
        "1111111111111111111111111111111111111111"
    );
    assert_eq!(commits[0].role, CrewRole::Builder);
    assert_eq!(commits[0].thread_id, thread_id);
}

#[test]
fn crew_findings_order_numerically_past_f9() {
    let home = tempfile::tempdir().unwrap();
    let mut store = Store::open(home.path()).unwrap();
    let workspace = seed_workspace(&mut store);
    let run = store
        .create_crew_run(&sample_new_run(&workspace.id))
        .unwrap();
    for number in [10, 2, 1, 11, 3] {
        store
            .upsert_crew_finding(
                &run.id,
                &NewCrewFinding {
                    finding_id: FindingId::new(number).unwrap(),
                    round: Round::FIRST,
                    payload: json!({ "status": "open" }),
                },
            )
            .unwrap();
    }
    let ids: Vec<u32> = store
        .crew_findings(&run.id)
        .unwrap()
        .into_iter()
        .map(|record| record.finding_id.number())
        .collect();
    assert_eq!(ids, vec![1, 2, 3, 10, 11]);
}

#[test]
fn board_and_feed_kind_check_constraints_reject_unknown_values() {
    let home = tempfile::tempdir().unwrap();
    let mut store = Store::open(home.path()).unwrap();
    let workspace = seed_workspace(&mut store);
    let run = store
        .create_crew_run(&sample_new_run(&workspace.id))
        .unwrap();
    drop(store);

    let conn = rusqlite::Connection::open(home.path().join("kratos.db")).unwrap();
    let bad_board = conn.execute(
        "INSERT INTO crew_board_items (run_id, seq, post_id, author_slot, author_role, kind, body, created_at)
         VALUES (?1, 1, 'post-bad', 'orch', 'orchestrator', 'unknown_kind', 'x', '2026-12-21T00:00:00.000Z')",
        [run.id.as_str()],
    );
    assert!(
        bad_board.is_err(),
        "expected CHECK constraint failure on board kind"
    );

    let bad_feed = conn.execute(
        "INSERT INTO crew_feed (run_id, seq, slot_id, role, kind, summary, created_at)
         VALUES (?1, 1, 'orch', 'orchestrator', 'unknown_kind', 'x', '2026-12-21T00:00:00.000Z')",
        [run.id.as_str()],
    );
    assert!(
        bad_feed.is_err(),
        "expected CHECK constraint failure on feed kind"
    );
}

#[test]
fn a_saved_step_moves_with_the_run_and_marks_where_its_feed_begins() {
    let home = tempfile::tempdir().unwrap();
    let mut store = Store::open(home.path()).unwrap();
    let workspace = seed_workspace(&mut store);
    let run = store
        .create_crew_run(&sample_new_run(&workspace.id))
        .unwrap();
    let first = store.crew_step(&run.id).unwrap();
    assert_eq!(first.step, json!({ "kind": "write_plan" }));
    assert_eq!(first.starts_after, Seq::BEFORE_FIRST);

    let entry = NewFeedEntry {
        slot_id: RosterSlotId::new("builder".to_owned()),
        role: CrewRole::Builder,
        kind: CrewFeedKind::Ready,
        summary: "done".to_owned(),
    };
    let written = store.append_crew_feed(&run.id, &entry).unwrap();
    let refused = store
        .advance_crew_run(
            &run.id,
            &json!({ "kind": "land" }),
            |_| Err("no"),
            |_| Some(entry.clone()),
        )
        .unwrap();
    assert_eq!(refused, Err("no"));
    assert_eq!(store.crew_step(&run.id).unwrap(), first);
    assert_eq!(store.crew_feed(&run.id).unwrap().len(), 1);

    store
        .advance_crew_run::<&'static str>(
            &run.id,
            &json!({ "kind": "land" }),
            |run| Ok(run.clone()),
            |_| Some(entry.clone()),
        )
        .unwrap()
        .unwrap();
    drop(store);
    let reopened = Store::open(home.path()).unwrap();
    let saved = reopened.crew_step(&run.id).unwrap();
    assert_eq!(saved.step, json!({ "kind": "land" }));
    let feed = reopened.crew_feed(&run.id).unwrap();
    assert_eq!(feed.len(), 2);
    assert_eq!(feed[0].seq, written.seq);
    assert_eq!(saved.starts_after, feed[1].seq);
}

#[test]
fn only_runs_with_work_in_progress_are_unfinished() {
    let home = tempfile::tempdir().unwrap();
    let mut store = Store::open(home.path()).unwrap();
    let workspace = seed_workspace(&mut store);
    let working = store
        .create_crew_run(&sample_new_run(&workspace.id))
        .unwrap();
    let finished = store
        .create_crew_run(&sample_new_run(&workspace.id))
        .unwrap();
    store
        .transition_crew_run::<&'static str>(&finished.id, |run| {
            Ok(CrewRun {
                state: RunState::NoPrYet(CrewWork::Finished),
                ..run.clone()
            })
        })
        .unwrap()
        .unwrap();
    let unfinished = store.unfinished_crew_runs().unwrap();
    assert_eq!(unfinished.len(), 1);
    assert_eq!(unfinished[0].as_ref().unwrap().id, working.id);
}

#[test]
fn an_unreadable_run_is_named_and_the_others_are_still_returned() {
    let home = tempfile::tempdir().unwrap();
    let mut store = Store::open(home.path()).unwrap();
    let workspace = seed_workspace(&mut store);
    let working = store
        .create_crew_run(&sample_new_run(&workspace.id))
        .unwrap();
    let unknown = store
        .create_crew_run(&sample_new_run(&workspace.id))
        .unwrap();
    rusqlite::Connection::open(home.path().join("kratos.db"))
        .unwrap()
        .execute(
            "UPDATE crew_runs SET run_state = '{\"from\":\"a later version\"}' WHERE id = ?1",
            [unknown.id.as_str()],
        )
        .unwrap();

    let unfinished = store.unfinished_crew_runs().unwrap();

    assert_eq!(unfinished.len(), 2);
    let readable: Vec<_> = unfinished
        .iter()
        .filter_map(|run| run.as_ref().ok())
        .map(|stored| &stored.id)
        .collect();
    let unreadable: Vec<_> = unfinished
        .iter()
        .filter_map(|run| run.as_ref().err())
        .map(|run| &run.id)
        .collect();
    assert_eq!(readable, [&working.id]);
    assert_eq!(unreadable, [&unknown.id]);
}

#[test]
fn base_tests_are_replaced_kept_after_reopening_and_deleted_with_their_run() {
    let home: TempDir = tempfile::tempdir().unwrap();
    let mut store = Store::open(home.path()).unwrap();
    let workspace = seed_workspace(&mut store);
    let run_id = store
        .create_crew_run(&sample_new_run(&workspace.id))
        .unwrap()
        .id;
    assert_eq!(store.crew_base_tests(&run_id).unwrap(), None);
    store
        .save_crew_base_tests(&run_id, &json!({ "tests": 1 }))
        .unwrap();
    store
        .save_crew_base_tests(&run_id, &json!({ "tests": 2 }))
        .unwrap();
    drop(store);

    let mut store = Store::open(home.path()).unwrap();
    assert_eq!(
        store.crew_base_tests(&run_id).unwrap(),
        Some(json!({ "tests": 2 }))
    );
    store.delete_crew_run(&run_id).unwrap();
    assert_unknown_run(store.crew_base_tests(&run_id), &run_id);
    assert_unknown_run(store.save_crew_base_tests(&run_id, &json!({})), &run_id);
}
