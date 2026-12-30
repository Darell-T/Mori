use std::path::Path;

use kratos_protocol::{
    Approval, ApprovalDecision, ApprovalId, ApprovalOutcome, ApprovalRequest, AskReason,
    ClaimHelperDelivery, Continuation, ContinuationId, ContinuationState, CreateThread,
    CreateWorkspace, DeliveryOutcome, ExtraAccess, Helper, HelperDeliveryClaim, HelperEnd,
    HelperId, HelperKind, HelperOf, HelperRunId, MessageId, MessageInput, MessageOrigin,
    MessageStatus, PauseReason, Provider, Question, QuestionId, RequiredText, Seq, ThreadId,
    ThreadSettings, ThreadStatus, TurnChanges, TurnId, TurnOrigin, TurnOutcome, UsageWait,
};
use kratos_store::{
    DeliveryClaim, EndHelperThread, Enqueued, HelperThreadStarted, NewPlace, NewThread, QueuePlace,
    Settle, Store, StoreError, ThreadWrite,
};
use rusqlite::Connection;
use serde_json::json;
use tempfile::TempDir;

const MAX_PENDING: usize = 10;

const VERSION_8_STEPS: [&str; 8] = [
    include_str!("../migrations/0001_workspaces_and_threads.sql"),
    include_str!("../migrations/0002_codex_threads.sql"),
    include_str!("../migrations/0003_claude_threads.sql"),
    include_str!("../migrations/0004_plan_mode.sql"),
    include_str!("../migrations/0005_thread_sandbox_and_usage.sql"),
    include_str!("../migrations/0006_messages_from_threads.sql"),
    include_str!("../migrations/0007_report_format.sql"),
    include_str!("../migrations/0008_thread_places.sql"),
];

fn store_with_thread(home: &Path) -> (Store, ThreadId) {
    let mut store = Store::open(home).unwrap();
    let workspace: CreateWorkspace =
        serde_json::from_value(json!({ "name": "repo", "path": "/work/repo" })).unwrap();
    let workspace = store.create_workspace(&workspace).unwrap();
    let request: CreateThread = serde_json::from_value(
        json!({ "workspaceId": workspace.id, "title": "chat", "provider": "codex" }),
    )
    .unwrap();
    let thread = store
        .create_thread(
            &request,
            &NewPlace::ProjectFolder {
                folder: workspace.path,
            },
        )
        .unwrap();
    (store, thread.id)
}

fn turn(value: &str) -> TurnId {
    TurnId::new(value.into())
}

fn text(value: &str) -> Vec<MessageInput> {
    vec![MessageInput::Text {
        text: RequiredText::new(value).unwrap(),
    }]
}

fn no_changes() -> TurnChanges {
    TurnChanges::default()
}

fn usage_limit(turn_id: &str) -> PauseReason {
    PauseReason::UsageLimit {
        turn_id: turn(turn_id),
        resets_at: None,
    }
}

fn approval(name: &str) -> Approval {
    Approval {
        id: ApprovalId::new(name.into()),
        turn_id: turn("turn-1"),
        item_id: None,
        request: ApprovalRequest::Command {
            command: "rm -rf build".into(),
            cwd: None,
            reason: None,
            access: ExtraAccess::default(),
        },
        why: AskReason::Dangerous,
    }
}

fn question(name: &str) -> Question {
    Question {
        id: QuestionId::new(name.into()),
        turn_id: turn("turn-1"),
        items: Vec::new(),
        blocking: true,
        asked_in: kratos_protocol::AskedIn::Request,
    }
}

fn continuation(name: &str, turn_id: &str) -> Continuation {
    Continuation {
        id: ContinuationId::new(name.into()),
        turn_id: turn(turn_id),
        waits_on: UsageWait {
            provider: Provider::Codex,
            account: Some("acct".into()),
            limit_ids: vec!["codex".into()],
        },
        resets_at: None,
        state: ContinuationState::Scheduled,
    }
}

fn kinds(store: &Store, thread: &ThreadId) -> Vec<String> {
    store
        .events_after(thread, Seq::BEFORE_FIRST, usize::MAX)
        .unwrap()
        .into_iter()
        .map(|event| {
            serde_json::to_value(event.event).unwrap()["kind"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

fn write<T>(
    store: &mut Store,
    thread: &ThreadId,
    change: impl FnOnce(&mut ThreadWrite<'_>) -> Result<T, StoreError>,
) -> T {
    let mut write = store.write_thread(thread).unwrap();
    let value = change(&mut write).unwrap();
    write.commit().unwrap();
    value
}

fn attempt_then_commit_whatever_it_wrote<T>(
    store: &mut Store,
    thread: &ThreadId,
    change: impl FnOnce(&mut ThreadWrite<'_>) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    let mut write = store.write_thread(thread).unwrap();
    let result = change(&mut write);
    write.commit().unwrap();
    result
}

fn archive(store: &mut Store, thread: &ThreadId) {
    write(store, thread, |write| write.archive().map(drop));
}

type Change = fn(&mut ThreadWrite<'_>) -> Result<(), StoreError>;

fn working_helper(home: &Path) -> (Store, ThreadId, ThreadId) {
    let (mut store, parent) = store_with_thread(home);
    let lead = store.provider_thread(&parent).unwrap();
    let role = HelperOf {
        parent: parent.clone(),
        kind: HelperKind::Reader,
    };
    let request = serde_json::from_value(json!({
        "workspaceId": lead.thread.workspace_id, "title": "reader", "provider": "codex"
    }))
    .unwrap();
    let place = NewPlace::ProjectFolder {
        folder: lead.folder,
    };
    let helper = store
        .insert_thread(&NewThread::HelperOf(&role), &request, &place)
        .unwrap()
        .id;
    write(&mut store, &parent, |w| start_run(w, &helper, "first", 0));
    (store, parent, helper)
}

fn start_run(
    w: &mut ThreadWrite<'_>,
    helper: &ThreadId,
    run: &str,
    after: u64,
) -> Result<(), StoreError> {
    let reader = Helper {
        id: HelperId::new(helper.to_string()),
        name: RequiredText::new("reader").unwrap(),
        launched_by: None,
    };
    let started = w.start_helper_thread(reader, &HelperRunId::new(run.into()), Seq::new(after))?;
    assert_eq!(started, HelperThreadStarted::Now);
    Ok(())
}

fn run_end(helper: &ThreadId, settled_seq: u64) -> HelperDeliveryClaim {
    HelperDeliveryClaim {
        helper: helper.clone(),
        delivery: ClaimHelperDelivery::RunEnd {
            settled_seq: Seq::new(settled_seq),
        },
    }
}

fn asked(helper: &ThreadId, id: &str) -> HelperDeliveryClaim {
    HelperDeliveryClaim {
        helper: helper.clone(),
        delivery: ClaimHelperDelivery::Question {
            question_id: QuestionId::new(id.into()),
        },
    }
}

fn claim_for_wait(
    store: &mut Store,
    parent: &ThreadId,
    claims: &[HelperDeliveryClaim],
) -> Vec<DeliveryOutcome> {
    write(store, parent, |w| {
        w.claim_helper_deliveries_for_wait(claims)
    })
}

fn follow_reports_the_first_run(store: &mut Store, parent: &ThreadId, helper: &ThreadId) {
    let report = MessageId::new("report".into());
    write(store, parent, |w| {
        assert_eq!(
            w.claim_helper_delivery_for_follow(helper, "run:first", &report)?,
            DeliveryClaim::Owned
        );
        let origin = MessageOrigin::HelperReport {
            helper: helper.clone(),
        };
        w.enqueue_message(&report, text("done"), origin, QueuePlace::Back, MAX_PENDING)
    });
}

fn report_status(store: &Store, parent: &ThreadId) -> MessageStatus {
    let report = MessageId::new("report".into());
    store.message(parent, &report).unwrap().unwrap().status
}

#[test]
fn only_the_first_of_two_waits_claims_a_run() {
    let home = TempDir::new().unwrap();
    let (mut store, parent, helper) = working_helper(home.path());
    let claims = [run_end(&helper, 10)];

    assert_eq!(
        claim_for_wait(&mut store, &parent, &claims),
        [DeliveryOutcome::Claimed]
    );
    assert_eq!(
        claim_for_wait(&mut store, &parent, &claims),
        [DeliveryOutcome::AlreadyClaimedByWait]
    );
}

#[test]
fn a_wait_never_takes_back_a_report_the_lead_already_accepted() {
    let home = TempDir::new().unwrap();
    let (mut store, parent, helper) = working_helper(home.path());
    follow_reports_the_first_run(&mut store, &parent, &helper);
    let accepted = MessageStatus::Accepted {
        turn_id: turn("lead-turn"),
    };
    let report = MessageId::new("report".into());
    for status in [MessageStatus::Submitting, accepted.clone()] {
        write(&mut store, &parent, |w| {
            w.set_message_status(&report, status)
        });
    }

    for _ in 0..2 {
        assert_eq!(
            claim_for_wait(&mut store, &parent, &[run_end(&helper, 10)]),
            [DeliveryOutcome::AlreadyDeliveredByFollow]
        );
        assert_eq!(report_status(&store, &parent), accepted);
    }
}

#[test]
fn a_wait_never_takes_back_a_report_the_lead_is_submitting() {
    let home = TempDir::new().unwrap();
    let (mut store, parent, helper) = working_helper(home.path());
    follow_reports_the_first_run(&mut store, &parent, &helper);
    let report = MessageId::new("report".into());
    write(&mut store, &parent, |w| {
        w.set_message_status(&report, MessageStatus::Submitting)
    });

    assert_eq!(
        claim_for_wait(&mut store, &parent, &[run_end(&helper, 10)]),
        [DeliveryOutcome::AlreadyDeliveredByFollow]
    );
    assert_eq!(report_status(&store, &parent), MessageStatus::Submitting);

    let accepted = MessageStatus::Accepted {
        turn_id: turn("lead-turn"),
    };
    write(&mut store, &parent, |w| {
        w.set_message_status(&report, accepted.clone())
    });
    assert_eq!(report_status(&store, &parent), accepted);
}

#[test]
fn a_batch_answers_each_claim_and_a_failing_one_claims_nothing() {
    let home = TempDir::new().unwrap();
    let (mut store, parent, helper) = working_helper(home.path());
    follow_reports_the_first_run(&mut store, &parent, &helper);
    let nobody = ThreadId::new("nobody".into());

    let mut failing = store.write_thread(&parent).unwrap();
    let failed =
        failing.claim_helper_deliveries_for_wait(&[run_end(&helper, 10), asked(&nobody, "q")]);
    assert!(failed.is_err(), "{failed:?}");
    drop(failing);
    assert_eq!(report_status(&store, &parent), MessageStatus::Queued);

    let batch = [
        run_end(&helper, 10),
        asked(&helper, "q"),
        run_end(&nobody, 10),
        run_end(&helper, 10),
    ];
    assert_eq!(
        claim_for_wait(&mut store, &parent, &batch),
        [
            DeliveryOutcome::Claimed,
            DeliveryOutcome::Claimed,
            DeliveryOutcome::NoSuchRun,
            DeliveryOutcome::AlreadyClaimedByWait,
        ]
    );
    assert_eq!(report_status(&store, &parent), MessageStatus::Cancelled);
}

#[test]
fn a_wait_claim_leaves_no_report_for_the_follower() {
    let home = TempDir::new().unwrap();
    let (mut store, parent, helper) = working_helper(home.path());
    assert_eq!(
        claim_for_wait(&mut store, &parent, &[run_end(&helper, 10)]),
        [DeliveryOutcome::Claimed]
    );
    let report = MessageId::new("report".into());
    let result = write(&mut store, &parent, |w| {
        w.claim_helper_delivery_for_follow(&helper, "run:first", &report)
    });
    assert_eq!(result, DeliveryClaim::Taken);
    assert!(store.pending_messages(&parent).unwrap().is_empty());
}

#[test]
fn a_wait_cancels_the_queued_report_and_a_stale_wait_cannot_take_the_next_run() {
    let home = TempDir::new().unwrap();
    let (mut store, parent, helper) = working_helper(home.path());
    write(&mut store, &parent, |w| {
        w.end_helper_thread(&helper, EndHelperThread::WhenIdle, HelperEnd::Done, None)
    });
    follow_reports_the_first_run(&mut store, &parent, &helper);
    assert_eq!(report_status(&store, &parent), MessageStatus::Queued);
    assert_eq!(
        claim_for_wait(&mut store, &parent, &[run_end(&helper, 10)]),
        [DeliveryOutcome::Claimed]
    );
    assert_eq!(report_status(&store, &parent), MessageStatus::Cancelled);
    write(&mut store, &parent, |w| start_run(w, &helper, "second", 12));
    assert_eq!(store.helper_run(&parent).unwrap(), None);
    assert_eq!(
        store.helper_run(&helper).unwrap(),
        Some((HelperRunId::new("second".into()), Seq::new(12)))
    );
    assert_eq!(
        claim_for_wait(&mut store, &parent, &[run_end(&helper, 10)]),
        [DeliveryOutcome::NoSuchRun]
    );
    let result = write(&mut store, &parent, |w| {
        w.claim_helper_delivery_for_follow(&helper, "run:second", &MessageId::new("next".into()))
    });
    assert_eq!(result, DeliveryClaim::Owned);
}

#[test]
fn a_question_claim_cancels_only_a_queued_notice_and_leaves_unsubmitted_claims_to_follow() {
    let home = TempDir::new().unwrap();
    let (mut store, parent, helper) = working_helper(home.path());
    let notice = MessageId::new("notice".into());
    let key = "question:q";
    let duplicate = write(&mut store, &parent, |w| {
        assert_eq!(
            w.claim_helper_delivery_for_follow(&helper, key, &notice)?,
            DeliveryClaim::Owned
        );
        w.claim_helper_delivery_for_follow(&helper, key, &MessageId::new("duplicate".into()))
    });
    assert_eq!(duplicate, DeliveryClaim::Taken);
    assert_eq!(
        claim_for_wait(&mut store, &parent, &[asked(&helper, "q")]),
        [DeliveryOutcome::AlreadyDeliveredByFollow]
    );
    write(&mut store, &parent, |w| {
        let origin = MessageOrigin::HelperReport {
            helper: helper.clone(),
        };
        w.enqueue_message(
            &notice,
            text("question"),
            origin,
            QueuePlace::Back,
            MAX_PENDING,
        )
    });
    assert_eq!(
        claim_for_wait(&mut store, &parent, &[asked(&helper, "q")]),
        [DeliveryOutcome::Claimed]
    );
    assert_eq!(
        store.message(&parent, &notice).unwrap().unwrap().status,
        MessageStatus::Cancelled
    );
    write(&mut store, &parent, |w| {
        let report = MessageId::new("report".into());
        assert_eq!(
            w.claim_helper_delivery_for_follow(&helper, "run:first", &report)?,
            DeliveryClaim::Owned
        );
        Ok(())
    });
}

#[test]
fn open_prompts_and_running_turns_prevent_idle_close_and_show_in_summaries() {
    let home = TempDir::new().unwrap();
    let (mut store, thread) = store_with_thread(home.path());
    let workspace = store.provider_thread(&thread).unwrap().thread.workspace_id;
    let check = |store: &Store, status| {
        assert_eq!(
            store.thread_summaries(&workspace).unwrap()[0].status,
            status
        );
        assert_eq!(
            store.can_idle_close(&thread).unwrap(),
            status == ThreadStatus::Idle
        );
    };
    check(&store, ThreadStatus::Idle);
    write(&mut store, &thread, |write| {
        write.request_approval(approval("a"))
    });
    check(&store, ThreadStatus::AwaitingApproval);
    write(&mut store, &thread, |write| {
        write.settle_approval(
            &ApprovalId::new("a".into()),
            Settle::Decide(ApprovalDecision::Decline),
        )?;
        write.ask_question(question("q"))
    });
    check(&store, ThreadStatus::AwaitingAnswer);
    write(&mut store, &thread, |write| {
        write.settle_question(&QuestionId::new("q".into()), Settle::Decide(()))?;
        write.start_turn(turn("turn-1"), TurnOrigin::Messages)
    });
    check(&store, ThreadStatus::Running);
    write(&mut store, &thread, |write| {
        write.complete_turn(turn("turn-1"), TurnOutcome::Completed, no_changes(), None)
    });
    check(&store, ThreadStatus::Idle);
}

#[test]
fn an_archived_thread_refuses_every_change_to_its_state() {
    let home = TempDir::new().unwrap();
    let (mut store, thread) = store_with_thread(home.path());
    write(&mut store, &thread, |write| {
        write.pause(usage_limit("turn-0"))?;
        write
            .add_continuation(continuation("planned", "turn-0"))
            .map(drop)
    });
    archive(&mut store, &thread);
    let log = kinds(&store, &thread);
    let changes: [(&str, Change); 11] = [
        ("set_settings", |write| {
            write.set_settings(ThreadSettings::default())
        }),
        ("pause", |write| {
            write.pause(PauseReason::Interrupted).map(drop)
        }),
        ("resume", |write| write.resume().map(drop)),
        ("start_turn", |write| {
            write.start_turn(turn("turn-1"), TurnOrigin::Messages)
        }),
        ("complete_turn", |write| {
            write.complete_turn(turn("turn-1"), TurnOutcome::Completed, no_changes(), None)
        }),
        ("begin_provider_session", |write| {
            write.begin_provider_session(Provider::Codex, "native-1", None)
        }),
        ("request_approval", |write| {
            write.request_approval(approval("a-1"))
        }),
        ("ask_question", |write| write.ask_question(question("q-1"))),
        ("add_continuation", |write| {
            write
                .add_continuation(continuation("late", "turn-1"))
                .map(drop)
        }),
        ("update_continuation", |write| {
            write
                .update_continuation(
                    &ContinuationId::new("planned".into()),
                    None,
                    ContinuationState::Scheduled,
                )
                .map(drop)
        }),
        ("enqueue_message", |write| {
            write
                .enqueue_message(
                    &MessageId::new("new".into()),
                    text("new"),
                    MessageOrigin::User,
                    QueuePlace::Back,
                    MAX_PENDING,
                )
                .map(drop)
        }),
    ];

    let allowed: Vec<String> = changes
        .into_iter()
        .filter_map(|(name, change)| {
            let result = attempt_then_commit_whatever_it_wrote(&mut store, &thread, change);
            let refused = matches!(&result, Err(StoreError::ThreadArchived(id)) if *id == thread);
            (!refused).then(|| format!("{name}: {result:?}"))
        })
        .collect();
    assert!(allowed.is_empty(), "not refused: {allowed:#?}");
    assert_eq!(kinds(&store, &thread), log);
}

#[test]
fn an_archived_thread_still_answers_a_repeated_request_with_what_was_recorded() {
    let home = TempDir::new().unwrap();
    let (mut store, thread) = store_with_thread(home.path());
    let sent = MessageId::new("sent".into());
    write(&mut store, &thread, |write| {
        write.enqueue_message(
            &sent,
            text("sent"),
            MessageOrigin::User,
            QueuePlace::Back,
            MAX_PENDING,
        )?;
        write.set_message_status(&sent, MessageStatus::Cancelled)?;
        write.request_approval(approval("a-1"))?;
        write.settle_approval(
            &ApprovalId::new("a-1".into()),
            Settle::Decide(ApprovalDecision::Decline),
        )?;
        write.ask_question(question("q-1"))?;
        write.settle_question(&QuestionId::new("q-1".into()), Settle::Decide(()))?;
        Ok(())
    });
    archive(&mut store, &thread);
    let log = kinds(&store, &thread);

    let resent = write(&mut store, &thread, |write| {
        write.enqueue_message(
            &sent,
            text("sent"),
            MessageOrigin::User,
            QueuePlace::Back,
            MAX_PENDING,
        )
    });
    let decided_again = write(&mut store, &thread, |write| {
        write.settle_approval(
            &ApprovalId::new("a-1".into()),
            Settle::Decide(ApprovalDecision::Accept),
        )
    });
    let answered_again = write(&mut store, &thread, |write| {
        write.settle_question(&QuestionId::new("q-1".into()), Settle::Close("late".into()))
    });

    assert!(matches!(resent, Enqueued::Existing(ref message) if message.id == sent));
    assert_eq!(
        decided_again,
        ApprovalOutcome::Decided {
            decision: ApprovalDecision::Decline
        }
    );
    assert_eq!(answered_again, kratos_protocol::QuestionOutcome::Answered);
    assert_eq!(kinds(&store, &thread), log);
}

#[test]
fn archiving_a_paused_thread_clears_the_pause_and_leaves_usage_recovery() {
    let home = TempDir::new().unwrap();
    let (mut store, thread) = store_with_thread(home.path());
    write(&mut store, &thread, |write| {
        write.pause(usage_limit("turn-1")).map(drop)
    });
    assert_eq!(
        store.unplanned_usage_stops(Provider::Codex).unwrap(),
        [(thread.clone(), turn("turn-1"))]
    );

    archive(&mut store, &thread);

    let details = store.thread_details(&thread).unwrap();
    assert!(details.archived_at.is_some());
    assert_eq!(details.paused, None);
    assert!(
        store
            .unplanned_usage_stops(Provider::Codex)
            .unwrap()
            .is_empty()
    );
}

fn version_8_database_with_an_archived_thread(
    home: &Path,
    pause: Option<&PauseReason>,
    running_turn: Option<&str>,
) {
    std::fs::create_dir_all(home).unwrap();
    let connection = Connection::open(home.join("kratos.db")).unwrap();
    for (index, step) in VERSION_8_STEPS.iter().enumerate() {
        connection.execute_batch(step).unwrap();
        connection
            .pragma_update(None, "user_version", index as u32 + 1)
            .unwrap();
    }
    let pause = pause.map(|pause| serde_json::to_string(pause).unwrap());
    connection
        .execute(
            "INSERT INTO workspaces (id, name, path, created_at)
               VALUES ('workspace-1', 'repo', '/work/repo', '2030-01-01T00:00:00.000Z')",
            [],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO threads (id, workspace_id, title, provider, created_at, updated_at, paused,
               running_turn, archived_at)
             VALUES ('thread-1', 'workspace-1', 'chat', 'codex', '2030-01-01T00:00:01.000Z',
               '2030-01-01T00:00:02.000Z', ?1, ?2, '2030-01-01T00:00:03.000Z')",
            rusqlite::params![pause, running_turn],
        )
        .unwrap();
}

#[test]
fn migrating_clears_the_pause_an_earlier_build_left_on_an_archived_thread() {
    let home = TempDir::new().unwrap();
    version_8_database_with_an_archived_thread(home.path(), Some(&usage_limit("turn-1")), None);
    let thread = ThreadId::new("thread-1".into());

    let store = Store::open(home.path()).unwrap();

    let details = store.thread_details(&thread).unwrap();
    assert!(details.archived_at.is_some());
    assert_eq!(details.paused, None);
    assert!(
        store
            .unplanned_usage_stops(Provider::Codex)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store.backup_taken().map(|backup| backup.source_version),
        Some(8)
    );
}

#[test]
fn migrating_ends_the_turn_an_earlier_build_left_on_an_archived_thread() {
    let home = TempDir::new().unwrap();
    version_8_database_with_an_archived_thread(home.path(), None, Some("turn-1"));
    let thread = ThreadId::new("thread-1".into());

    let store = Store::open(home.path()).unwrap();

    let details = store.thread_details(&thread).unwrap();
    assert!(details.archived_at.is_some());
    assert_eq!(details.running_turn, None);
    assert!(store.threads_with_running_turns().unwrap().is_empty());
}

#[test]
fn the_database_refuses_an_archived_thread_that_runs_a_turn_or_holds_a_pause() {
    let home = TempDir::new().unwrap();
    let (mut store, thread) = store_with_thread(home.path());
    archive(&mut store, &thread);
    let connection = Connection::open(home.path().join("kratos.db")).unwrap();
    let pause = serde_json::to_string(&PauseReason::Interrupted).unwrap();

    let running = connection.execute(
        "UPDATE threads SET running_turn = 'turn-1' WHERE id = ?1",
        [thread.as_str()],
    );
    let paused = connection.execute(
        "UPDATE threads SET paused = ?1 WHERE id = ?2",
        [pause.as_str(), thread.as_str()],
    );
    let inserted = connection.execute(
        "INSERT INTO threads (id, workspace_id, title, provider, created_at, updated_at,
           running_turn, archived_at)
         SELECT 'thread-2', workspace_id, 'copy', 'codex', created_at, updated_at, 'turn-1',
           archived_at
         FROM threads WHERE id = ?1",
        [thread.as_str()],
    );

    for (what, result) in [
        ("running turn", running),
        ("pause", paused),
        ("insert", inserted),
    ] {
        let error = result.expect_err(what).to_string();
        assert!(error.contains("archived thread"), "{what}: {error}");
    }
    let details = store.thread_details(&thread).unwrap();
    assert_eq!((details.running_turn, details.paused), (None, None));
}

#[test]
fn an_archived_row_that_still_records_a_turn_fails_the_read() {
    let home = TempDir::new().unwrap();
    let (mut store, thread) = store_with_thread(home.path());
    archive(&mut store, &thread);
    let connection = Connection::open(home.path().join("kratos.db")).unwrap();
    connection
        .execute_batch(
            "DROP TRIGGER IF EXISTS archived_thread_insert_stays_idle;
             DROP TRIGGER IF EXISTS archived_thread_update_stays_idle;",
        )
        .unwrap();
    connection
        .execute(
            "UPDATE threads SET running_turn = 'turn-1' WHERE id = ?1",
            [thread.as_str()],
        )
        .unwrap();

    let error = store.thread_details(&thread).unwrap_err();

    assert!(matches!(error, StoreError::Sqlite(_)), "{error:?}");
    assert!(error.to_string().contains("archived thread"), "{error}");
}

#[test]
fn starting_a_turn_while_another_runs_is_refused_and_records_nothing() {
    let home = TempDir::new().unwrap();
    let (mut store, thread) = store_with_thread(home.path());
    write(&mut store, &thread, |write| {
        write.start_turn(turn("turn-1"), TurnOrigin::Messages)
    });
    let log = kinds(&store, &thread);

    let refused = attempt_then_commit_whatever_it_wrote(&mut store, &thread, |write| {
        write.start_turn(turn("turn-2"), TurnOrigin::Messages)
    });

    assert!(
        matches!(
            &refused,
            Err(StoreError::TurnAlreadyRunning { thread_id, running_turn })
                if *thread_id == thread && *running_turn == turn("turn-1")
        ),
        "{refused:?}"
    );
    assert_eq!(
        store.thread_details(&thread).unwrap().running_turn,
        Some(turn("turn-1"))
    );
    assert_eq!(kinds(&store, &thread), log);
}

#[test]
fn completing_a_turn_that_is_not_running_is_refused_and_records_nothing() {
    let home = TempDir::new().unwrap();
    let (mut store, thread) = store_with_thread(home.path());
    let complete = |turn_id: &'static str| {
        move |write: &mut ThreadWrite<'_>| {
            write.complete_turn(turn(turn_id), TurnOutcome::Completed, no_changes(), None)
        }
    };

    let idle = attempt_then_commit_whatever_it_wrote(&mut store, &thread, complete("turn-1"));
    write(&mut store, &thread, |write| {
        write.start_turn(turn("turn-1"), TurnOrigin::Messages)
    });
    let log = kinds(&store, &thread);
    let wrong_turn = attempt_then_commit_whatever_it_wrote(&mut store, &thread, complete("turn-2"));

    for (turn_id, refused) in [("turn-1", idle), ("turn-2", wrong_turn)] {
        assert!(
            matches!(
                &refused,
                Err(StoreError::TurnNotRunning { thread_id, turn_id: refused_turn })
                    if *thread_id == thread && *refused_turn == turn(turn_id)
            ),
            "{turn_id}: {refused:?}"
        );
    }
    assert_eq!(kinds(&store, &thread), log);
    assert_eq!(
        store.thread_details(&thread).unwrap().running_turn,
        Some(turn("turn-1"))
    );
    write(&mut store, &thread, complete("turn-1"));
    assert_eq!(kinds(&store, &thread), ["turn.started", "turn.completed"]);
}

#[test]
fn a_running_turn_and_a_pause_can_hold_together_on_an_active_thread() {
    let home = TempDir::new().unwrap();
    let (mut store, thread) = store_with_thread(home.path());
    let uncertain = PauseReason::DeliveryUncertain {
        message_id: MessageId::new("steer".into()),
        error: "Codex did not answer".into(),
    };

    write(&mut store, &thread, |write| {
        write.start_turn(turn("turn-1"), TurnOrigin::Messages)?;
        write.pause(uncertain.clone()).map(drop)
    });

    let details = store.thread_details(&thread).unwrap();
    assert_eq!(details.running_turn, Some(turn("turn-1")));
    assert_eq!(details.paused, Some(uncertain));
}
