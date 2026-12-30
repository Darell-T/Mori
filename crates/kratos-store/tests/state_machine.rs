use std::collections::HashMap;

use kratos_protocol::{
    Continuation, ContinuationId, ContinuationState, CreateThread, CreateWorkspace, MessageId,
    MessageInput, MessageOrigin, MessageStatus, PauseReason, Provider, RequiredText, Seq,
    ThreadEvent, ThreadEventBody, ThreadId, TurnChanges, TurnId, TurnOrigin, TurnOutcome,
    UsageWait,
};
use kratos_store::{ContinueCheckbox, Enqueued, NewPlace, QueuePlace, Store, StoreError};
use proptest::prelude::*;

const MAX_PENDING: usize = 3;

#[derive(Clone, Debug)]
enum MessageOp {
    Enqueue { place: QueuePlace },
    SubmitFirst,
    AcceptSubmitting,
    FailSubmitting,
    MarkSubmittingUnknown,
    CancelPending,
    StopToDrafts,
    SendFirstDraft,
}

#[derive(Clone, Debug)]
enum ThreadOp {
    StartTurn,
    CompleteTurn,
    PauseUsageLimit,
    PauseInterrupted,
    Resume,
    AddContinuation,
    ToggleCheckbox(ContinueCheckbox),
    Archive,
    Restore,
}

#[derive(Clone, Debug)]
enum Op {
    Message(MessageOp),
    Thread(ThreadOp),
}

fn message_op_strategy() -> impl Strategy<Value = MessageOp> {
    prop_oneof![
        Just(MessageOp::Enqueue {
            place: QueuePlace::Back,
        }),
        Just(MessageOp::Enqueue {
            place: QueuePlace::Front,
        }),
        Just(MessageOp::SubmitFirst),
        Just(MessageOp::AcceptSubmitting),
        Just(MessageOp::FailSubmitting),
        Just(MessageOp::MarkSubmittingUnknown),
        Just(MessageOp::CancelPending),
        Just(MessageOp::StopToDrafts),
        Just(MessageOp::SendFirstDraft),
    ]
}

fn thread_op_strategy() -> impl Strategy<Value = ThreadOp> {
    prop_oneof![
        Just(ThreadOp::StartTurn),
        Just(ThreadOp::CompleteTurn),
        Just(ThreadOp::PauseUsageLimit),
        Just(ThreadOp::PauseInterrupted),
        Just(ThreadOp::Resume),
        Just(ThreadOp::AddContinuation),
        Just(ThreadOp::ToggleCheckbox(ContinueCheckbox::Checked)),
        Just(ThreadOp::ToggleCheckbox(ContinueCheckbox::Unchecked)),
        Just(ThreadOp::Archive),
        Just(ThreadOp::Restore),
    ]
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        message_op_strategy().prop_map(Op::Message),
        thread_op_strategy().prop_map(Op::Thread),
    ]
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Lifecycle {
    Active,
    Archived,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RunState {
    Idle,
    Running(TurnId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PauseState {
    Clear,
    Paused(PauseReason),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum OpenContinuation {
    None,
    Open {
        id: ContinuationId,
        turn_id: TurnId,
        state: ContinuationState,
    },
}

struct Model {
    lifecycle: Lifecycle,
    run: RunState,
    pause: PauseState,
    messages: Vec<(MessageId, MessageStatus)>,
    continuation: OpenContinuation,
    used_turns_for_cont: Vec<TurnId>,
    next_msg: u32,
    next_turn: u32,
    next_cont: u32,
    last_seq: u64,
}

impl Model {
    fn new() -> Self {
        Self {
            lifecycle: Lifecycle::Active,
            run: RunState::Idle,
            pause: PauseState::Clear,
            messages: Vec::new(),
            continuation: OpenContinuation::None,
            used_turns_for_cont: Vec::new(),
            next_msg: 1,
            next_turn: 1,
            next_cont: 1,
            last_seq: 0,
        }
    }

    fn is_archived(&self) -> bool {
        self.lifecycle == Lifecycle::Archived
    }

    fn pending_count(&self) -> usize {
        self.messages
            .iter()
            .filter(|(_, status)| is_pending(status))
            .count()
    }

    fn first_with(&self, pred: impl Fn(&MessageStatus) -> bool) -> Option<MessageId> {
        self.messages
            .iter()
            .find(|(_, status)| pred(status))
            .map(|(id, _)| id.clone())
    }

    fn set_status(&mut self, id: &MessageId, next: MessageStatus) {
        if let Some((_, status)) = self.messages.iter_mut().find(|(mid, _)| mid == id) {
            *status = next;
        }
    }

    fn latest_turn_id(&self) -> TurnId {
        TurnId::new(format!("turn-{}", self.next_turn.saturating_sub(1).max(1)))
    }
}

fn is_pending(status: &MessageStatus) -> bool {
    matches!(
        status,
        MessageStatus::Queued
            | MessageStatus::Submitting
            | MessageStatus::Failed { .. }
            | MessageStatus::Unknown { .. }
    )
}

fn is_open_cont(state: &ContinuationState) -> bool {
    matches!(
        state,
        ContinuationState::Scheduled | ContinuationState::AwaitingUser { .. }
    )
}

fn make_text_input(label: &str) -> Vec<MessageInput> {
    vec![MessageInput::Text {
        text: RequiredText::new(label).expect("non-empty text"),
    }]
}

fn open_fixture() -> (tempfile::TempDir, Store, ThreadId) {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut store = Store::open(dir.path()).expect("open store");
    let workspace = store
        .create_workspace(&CreateWorkspace {
            name: RequiredText::new("proj").expect("name"),
            path: RequiredText::new(dir.path().to_string_lossy().as_ref()).expect("path"),
        })
        .expect("workspace");
    let thread = store
        .create_thread(
            &CreateThread {
                workspace_id: workspace.id,
                title: RequiredText::new("chat").expect("title"),
                provider: Provider::Codex,
                settings: None,
                place: None,
            },
            &NewPlace::ProjectFolder {
                folder: dir.path().to_string_lossy().into_owned(),
            },
        )
        .expect("thread");
    (dir, store, thread.id)
}

fn step_enqueue(store: &mut Store, tid: &ThreadId, model: &mut Model, place: QueuePlace) {
    let id = MessageId::new(format!("m-{}", model.next_msg));
    let input = make_text_input(&format!("msg {}", model.next_msg));
    let mut write = store.write_thread(tid).expect("write");
    let res = write.enqueue_message(&id, input, MessageOrigin::User, place, MAX_PENDING);
    if model.is_archived() {
        assert!(matches!(res, Err(StoreError::ThreadArchived(_))));
        return;
    }
    let enqueued = res.expect("enqueue active");
    let events = write.commit().expect("commit");
    if model.pending_count() >= MAX_PENDING {
        assert!(matches!(enqueued, Enqueued::Full { .. }));
        assert!(events.is_empty());
        return;
    }
    assert!(matches!(enqueued, Enqueued::Added(_)));
    model.next_msg += 1;
    model.last_seq += events.len() as u64;
    match place {
        QueuePlace::Front => model.messages.insert(0, (id, MessageStatus::Queued)),
        QueuePlace::Back => model.messages.push((id, MessageStatus::Queued)),
    }
}

fn step_status(
    store: &mut Store,
    tid: &ThreadId,
    model: &mut Model,
    target: Option<MessageId>,
    next: MessageStatus,
) {
    let Some(id) = target else {
        return;
    };
    let mut write = store.write_thread(tid).expect("write");
    let res = write.set_message_status(&id, next.clone());
    if model.is_archived() {
        assert!(matches!(res, Err(StoreError::ThreadArchived(_))));
        return;
    }
    res.expect("valid status move");
    let events = write.commit().expect("commit");
    model.last_seq += events.len() as u64;
    model.set_status(&id, next);
}

fn step_drafts(store: &mut Store, tid: &ThreadId, model: &mut Model) {
    let mut write = store.write_thread(tid).expect("write");
    let res = write.draft_queued_messages();
    if model.is_archived() {
        if model
            .messages
            .iter()
            .any(|(_, s)| *s == MessageStatus::Queued)
        {
            assert!(matches!(res, Err(StoreError::ThreadArchived(_))));
        } else {
            assert!(res.expect("no queued").is_empty());
        }
        return;
    }
    let drafted = res.expect("draft queued");
    let events = write.commit().expect("commit");
    model.last_seq += events.len() as u64;
    for msg in drafted {
        model.set_status(&msg.id, MessageStatus::Draft);
    }
}

fn step_send_draft(store: &mut Store, tid: &ThreadId, model: &mut Model) {
    let Some(id) = model.first_with(|s| *s == MessageStatus::Draft) else {
        return;
    };
    let mut write = store.write_thread(tid).expect("write");
    let res = write.send_draft(&id, MAX_PENDING);
    if model.pending_count() >= MAX_PENDING {
        assert!(res.expect("full").is_none());
        return;
    }
    if model.is_archived() {
        assert!(matches!(res, Err(StoreError::ThreadArchived(_))));
        return;
    }
    assert!(res.expect("sent draft").is_some());
    let events = write.commit().expect("commit");
    model.last_seq += events.len() as u64;
    if let Some(pos) = model.messages.iter().position(|(mid, _)| mid == &id) {
        model.messages.remove(pos);
        model.messages.push((id, MessageStatus::Queued));
    }
}

fn step_turn(store: &mut Store, tid: &ThreadId, model: &mut Model, start: bool) {
    let mut write = store.write_thread(tid).expect("write");
    if start {
        let turn_id = TurnId::new(format!("turn-{}", model.next_turn));
        let res = write.start_turn(turn_id.clone(), TurnOrigin::Messages);
        if model.is_archived() {
            assert!(matches!(res, Err(StoreError::ThreadArchived(_))));
            return;
        }
        if matches!(model.run, RunState::Running(_)) {
            assert!(matches!(res, Err(StoreError::TurnAlreadyRunning { .. })));
            return;
        }
        res.expect("start turn");
        let events = write.commit().expect("commit");
        model.next_turn += 1;
        model.run = RunState::Running(turn_id);
        model.last_seq += events.len() as u64;
        return;
    }
    let turn_id = match &model.run {
        RunState::Running(id) => id.clone(),
        RunState::Idle => TurnId::new("nonexistent-turn".into()),
    };
    let res = write.complete_turn(
        turn_id,
        TurnOutcome::Completed,
        TurnChanges::default(),
        None,
    );
    if model.is_archived() {
        assert!(matches!(res, Err(StoreError::ThreadArchived(_))));
        return;
    }
    if model.run == RunState::Idle {
        assert!(matches!(res, Err(StoreError::TurnNotRunning { .. })));
        return;
    }
    res.expect("complete turn");
    let events = write.commit().expect("commit");
    model.run = RunState::Idle;
    model.last_seq += events.len() as u64;
}

fn sync_cont_for_pause(model: &mut Model, new_pause: Option<&PauseReason>) {
    let OpenContinuation::Open { turn_id, state, .. } = &mut model.continuation else {
        return;
    };
    match new_pause {
        Some(PauseReason::UsageLimit {
            turn_id: paused, ..
        }) if paused == turn_id => {}
        Some(PauseReason::UsageLimit { .. }) => {
            model.continuation = OpenContinuation::None;
        }
        Some(_) => {
            *state = ContinuationState::AwaitingUser {
                why: "The thread is paused for another reason; resume it yourself".to_owned(),
            };
        }
        None => {
            *state = ContinuationState::AwaitingUser {
                why: "The thread is no longer paused at the usage limit".to_owned(),
            };
        }
    }
}

fn step_pause(store: &mut Store, tid: &ThreadId, model: &mut Model, reason: PauseReason) {
    let mut write = store.write_thread(tid).expect("write");
    let res = write.pause(reason.clone());
    if model.is_archived() {
        assert!(matches!(res, Err(StoreError::ThreadArchived(_))));
        return;
    }
    let changed = res.expect("pause");
    let events = write.commit().expect("commit");
    let expected_changed = model.pause != PauseState::Paused(reason.clone());
    assert_eq!(changed, expected_changed);
    model.last_seq += events.len() as u64;
    if changed {
        model.pause = PauseState::Paused(reason.clone());
        sync_cont_for_pause(model, Some(&reason));
    }
}

fn step_resume(store: &mut Store, tid: &ThreadId, model: &mut Model) {
    let mut write = store.write_thread(tid).expect("write");
    let res = write.resume();
    if model.is_archived() {
        assert!(matches!(res, Err(StoreError::ThreadArchived(_))));
        return;
    }
    let changed = res.expect("resume");
    let events = write.commit().expect("commit");
    assert_eq!(changed, model.pause != PauseState::Clear);
    model.last_seq += events.len() as u64;
    if changed {
        model.pause = PauseState::Clear;
        sync_cont_for_pause(model, None);
    }
}

fn step_add_continuation(store: &mut Store, tid: &ThreadId, model: &mut Model) {
    let turn_id = model.latest_turn_id();
    let id = ContinuationId::new(format!("c-{}", model.next_cont));
    let cont = Continuation {
        id: id.clone(),
        turn_id: turn_id.clone(),
        waits_on: UsageWait {
            provider: Provider::Codex,
            account: None,
            limit_ids: vec!["codex".into()],
        },
        resets_at: None,
        state: ContinuationState::Scheduled,
    };
    let mut write = store.write_thread(tid).expect("write");
    let res = write.add_continuation(cont);
    if model.is_archived() {
        assert!(matches!(res, Err(StoreError::ThreadArchived(_))));
        return;
    }
    if model.used_turns_for_cont.contains(&turn_id) {
        assert!(!res.expect("duplicate turn"));
        return;
    }
    let at_stop = matches!(
        &model.pause,
        PauseState::Paused(PauseReason::UsageLimit { turn_id: t, .. }) if *t == turn_id
    );
    if matches!(model.continuation, OpenContinuation::None) && !at_stop {
        assert!(matches!(res, Err(StoreError::ContinuationNotAtItsStop(_))));
        return;
    }
    if !matches!(model.continuation, OpenContinuation::None) {
        assert!(res.is_err());
        return;
    }
    assert!(res.expect("added"));
    let events = write.commit().expect("commit");
    model.next_cont += 1;
    model.used_turns_for_cont.push(turn_id.clone());
    model.continuation = OpenContinuation::Open {
        id,
        turn_id,
        state: ContinuationState::Scheduled,
    };
    model.last_seq += events.len() as u64;
}

fn step_toggle_checkbox(
    store: &mut Store,
    tid: &ThreadId,
    model: &mut Model,
    checkbox: ContinueCheckbox,
) {
    let OpenContinuation::Open { id, turn_id, .. } = model.continuation.clone() else {
        return;
    };
    let mut write = store.write_thread(tid).expect("write");
    let res = write.set_continue_checkbox(&id, checkbox);
    if model.is_archived() {
        assert!(matches!(res, Err(StoreError::ThreadArchived(_))));
        return;
    }
    let at_stop = matches!(
        &model.pause,
        PauseState::Paused(PauseReason::UsageLimit { turn_id: t, .. }) if *t == turn_id
    );
    if !at_stop {
        assert!(matches!(res, Err(StoreError::ContinuationNotAtItsStop(_))));
        return;
    }
    let updated = res.expect("checkbox").expect("still open");
    let events = write.commit().expect("commit");
    model.last_seq += events.len() as u64;
    if is_open_cont(&updated.state) {
        model.continuation = OpenContinuation::Open {
            id,
            turn_id,
            state: updated.state,
        };
    } else {
        model.continuation = OpenContinuation::None;
    }
}

fn step_archive(store: &mut Store, tid: &ThreadId, model: &mut Model) {
    let mut write = store.write_thread(tid).expect("write");
    let res = write.archive();
    if model.is_archived() {
        assert!(res.is_ok());
        assert!(write.commit().expect("commit").is_empty());
        return;
    }
    if model.run != RunState::Idle || model.pending_count() > 0 {
        assert!(matches!(res, Err(StoreError::ArchiveRefused { .. })));
        return;
    }
    res.expect("archived");
    let events = write.commit().expect("commit");
    model.lifecycle = Lifecycle::Archived;
    model.pause = PauseState::Clear;
    model.continuation = OpenContinuation::None;
    model.last_seq += events.len() as u64;
}

fn step_restore(store: &mut Store, tid: &ThreadId, model: &mut Model) {
    let mut write = store.write_thread(tid).expect("write");
    write.restore().expect("restore");
    let events = write.commit().expect("commit");
    model.last_seq += events.len() as u64;
    model.lifecycle = Lifecycle::Active;
}

fn apply_op(store: &mut Store, tid: &ThreadId, model: &mut Model, op: Op) {
    match op {
        Op::Message(op) => apply_message_op(store, tid, model, op),
        Op::Thread(op) => apply_thread_op(store, tid, model, op),
    }
}

fn apply_message_op(store: &mut Store, tid: &ThreadId, model: &mut Model, op: MessageOp) {
    match op {
        MessageOp::Enqueue { place } => step_enqueue(store, tid, model, place),
        MessageOp::SubmitFirst => {
            let id = model.first_with(|s| *s == MessageStatus::Queued);
            step_status(store, tid, model, id, MessageStatus::Submitting);
        }
        MessageOp::AcceptSubmitting => {
            let id = model.first_with(|s| *s == MessageStatus::Submitting);
            let turn_id = model.latest_turn_id();
            step_status(store, tid, model, id, MessageStatus::Accepted { turn_id });
        }
        MessageOp::FailSubmitting => {
            let id = model.first_with(|s| *s == MessageStatus::Submitting);
            let status = MessageStatus::Failed {
                error: "boom".into(),
            };
            step_status(store, tid, model, id, status);
        }
        MessageOp::MarkSubmittingUnknown => {
            let id = model.first_with(|s| *s == MessageStatus::Submitting);
            let status = MessageStatus::Unknown {
                error: "lost".into(),
            };
            step_status(store, tid, model, id, status);
        }
        MessageOp::CancelPending => {
            let id = model.first_with(|s| {
                matches!(
                    s,
                    MessageStatus::Queued
                        | MessageStatus::Failed { .. }
                        | MessageStatus::Unknown { .. }
                )
            });
            step_status(store, tid, model, id, MessageStatus::Cancelled);
        }
        MessageOp::StopToDrafts => step_drafts(store, tid, model),
        MessageOp::SendFirstDraft => step_send_draft(store, tid, model),
    }
}

fn apply_thread_op(store: &mut Store, tid: &ThreadId, model: &mut Model, op: ThreadOp) {
    match op {
        ThreadOp::StartTurn => step_turn(store, tid, model, true),
        ThreadOp::CompleteTurn => step_turn(store, tid, model, false),
        ThreadOp::PauseUsageLimit => {
            let turn_id = model.latest_turn_id();
            step_pause(
                store,
                tid,
                model,
                PauseReason::UsageLimit {
                    turn_id,
                    resets_at: None,
                },
            );
        }
        ThreadOp::PauseInterrupted => step_pause(store, tid, model, PauseReason::Interrupted),
        ThreadOp::Resume => step_resume(store, tid, model),
        ThreadOp::AddContinuation => step_add_continuation(store, tid, model),
        ThreadOp::ToggleCheckbox(checkbox) => step_toggle_checkbox(store, tid, model, checkbox),
        ThreadOp::Archive => step_archive(store, tid, model),
        ThreadOp::Restore => step_restore(store, tid, model),
    }
}

struct Replayed {
    lifecycle: Lifecycle,
    run: RunState,
    pause: PauseState,
    statuses: HashMap<MessageId, MessageStatus>,
}

fn replay_events(events: &[ThreadEvent]) -> Replayed {
    let mut state = Replayed {
        lifecycle: Lifecycle::Active,
        run: RunState::Idle,
        pause: PauseState::Clear,
        statuses: HashMap::new(),
    };
    for event in events {
        apply_event(&mut state, &event.event);
    }
    state
}

fn apply_event(state: &mut Replayed, body: &ThreadEventBody) {
    match body {
        ThreadEventBody::MessageQueued { message_id, .. } => {
            state
                .statuses
                .insert(message_id.clone(), MessageStatus::Queued);
        }
        ThreadEventBody::MessageStatusChanged { message_id, status } => {
            state.statuses.insert(message_id.clone(), status.clone());
        }
        ThreadEventBody::TurnStarted { turn_id, .. } => {
            state.run = RunState::Running(turn_id.clone());
        }
        ThreadEventBody::TurnCompleted { .. } => {
            state.run = RunState::Idle;
        }
        ThreadEventBody::ThreadPaused { reason } => {
            state.pause = PauseState::Paused(reason.clone());
        }
        ThreadEventBody::ThreadResumed => {
            state.pause = PauseState::Clear;
        }
        ThreadEventBody::ThreadArchived => {
            state.lifecycle = Lifecycle::Archived;
            state.pause = PauseState::Clear;
        }
        ThreadEventBody::ThreadRestored => {
            state.lifecycle = Lifecycle::Active;
        }
        _ => {}
    }
}

fn assert_invariants(store: &Store, tid: &ThreadId, model: &Model) {
    let details = store.thread_details(tid).expect("thread details");
    let events = store
        .events_after(tid, Seq::new(0), usize::MAX)
        .expect("events");
    assert_eq!(details.last_seq.get(), model.last_seq);
    assert_eq!(events.len() as u64, model.last_seq);
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event.seq.get(), (index + 1) as u64);
    }
    assert_eq!(details.archived_at.is_some(), model.is_archived());
    assert!(details.queue.len() <= MAX_PENDING);
    assert_eq!(details.queue.len(), model.pending_count());
    let expected_drafts = model
        .messages
        .iter()
        .filter(|(_, status)| *status == MessageStatus::Draft)
        .count();
    assert_eq!(details.drafts.len(), expected_drafts);
    let replayed = replay_events(&events);
    assert_eq!(
        replayed.lifecycle == Lifecycle::Archived,
        details.archived_at.is_some()
    );
    let replayed_run = match replayed.run {
        RunState::Idle => None,
        RunState::Running(id) => Some(id),
    };
    assert_eq!(replayed_run, details.running_turn);
    let replayed_pause = match replayed.pause {
        PauseState::Clear => None,
        PauseState::Paused(reason) => Some(reason),
    };
    assert_eq!(replayed_pause, details.paused);
    let replayed_pending = replayed
        .statuses
        .values()
        .filter(|status| is_pending(status))
        .count();
    assert_eq!(replayed_pending, details.queue.len());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn store_matches_reference_state_machine_and_event_replay(
        ops in prop::collection::vec(op_strategy(), 1..=25)
    ) {
        let (_dir, mut store, tid) = open_fixture();
        let mut model = Model::new();
        for op in ops {
            apply_op(&mut store, &tid, &mut model, op);
            assert_invariants(&store, &tid, &model);
        }
    }
}
