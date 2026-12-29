use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::stream::{self, Stream};
use kratos_protocol::{
    ActiveHook, AskedIn, ContinuationId, HookId, HookState, LiveUpdate, ReplySoFar, Seq,
    ThreadEvent, ThreadEventBody, ThreadId, TurnId,
};
use kratos_store::{Store, StoreError, ThreadWrite};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::time::Instant;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;

use crate::store_thread::StoreThread;

pub(crate) const PAGE_BYTES: usize = 64 * 1024;
const LIVE_BACKLOG: usize = 256;
const DELTA_WINDOW: Duration = Duration::from_millis(6);

pub type EventPages = Pin<Box<dyn Stream<Item = Result<Vec<ThreadEvent>, StoreError>> + Send>>;

#[derive(Clone)]
pub struct Hub {
    store: StoreThread,
    channels: Channels,
    listeners: Listeners,
}

#[derive(Clone, Default)]
struct Listeners(Arc<Mutex<Vec<mpsc::UnboundedSender<ThreadEvent>>>>);

impl Listeners {
    fn tell(&self, events: &[ThreadEvent]) {
        self.lock().retain(|listener| {
            events
                .iter()
                .all(|event| listener.send(event.clone()).is_ok())
        });
    }

    fn lock(&self) -> MutexGuard<'_, Vec<mpsc::UnboundedSender<ThreadEvent>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug)]
pub struct Written<T> {
    pub value: T,
    pub events: Vec<ThreadEvent>,
}

pub struct LiveWatch {
    receiver: broadcast::Receiver<LiveUpdate>,
    guard: WatchGuard,
}

impl LiveWatch {
    pub(crate) fn into_stream(self) -> LiveStream {
        LiveStream {
            stream: BroadcastStream::new(self.receiver),
            _guard: self.guard,
        }
    }
}

impl Deref for LiveWatch {
    type Target = broadcast::Receiver<LiveUpdate>;

    fn deref(&self) -> &Self::Target {
        &self.receiver
    }
}

impl DerefMut for LiveWatch {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.receiver
    }
}

pub(crate) struct LiveStream {
    stream: BroadcastStream<LiveUpdate>,
    _guard: WatchGuard,
}

impl Stream for LiveStream {
    type Item = Result<LiveUpdate, BroadcastStreamRecvError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.stream).poll_next(cx)
    }
}

struct WatchGuard {
    channels: Channels,
    thread_id: ThreadId,
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        self.channels.release_live(&self.thread_id);
    }
}

impl Hub {
    pub fn new(store: StoreThread) -> Hub {
        Hub {
            store,
            channels: Channels::default(),
            listeners: Listeners::default(),
        }
    }

    pub(crate) fn listen_to_every_thread(&self) -> mpsc::UnboundedReceiver<ThreadEvent> {
        let (listener, events) = mpsc::unbounded_channel();
        self.listeners.lock().push(listener);
        events
    }

    pub async fn write<T, F>(&self, thread_id: ThreadId, job: F) -> Result<Written<T>, StoreError>
    where
        F: FnOnce(&mut ThreadWrite<'_>) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        let hub = self.clone();
        self.store
            .call(move |store| write_and_notify(&hub, store, &thread_id, job))
            .await
    }

    pub(crate) async fn write_for_continuation<T, F>(
        &self,
        continuation_id: ContinuationId,
        job: F,
    ) -> Result<Option<Written<T>>, StoreError>
    where
        F: FnOnce(&mut ThreadWrite<'_>) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        let hub = self.clone();
        self.store
            .call(move |store| {
                let Some((thread_id, _)) = store.continuation(&continuation_id)? else {
                    return Ok(None);
                };
                write_and_notify(&hub, store, &thread_id, job).map(Some)
            })
            .await
    }

    pub async fn append(
        &self,
        thread_id: ThreadId,
        body: ThreadEventBody,
    ) -> Result<ThreadEvent, StoreError> {
        let written = self
            .write(thread_id, move |write| {
                write.append(body)?;
                Ok(())
            })
            .await?;
        Ok(written
            .events
            .into_iter()
            .next()
            .expect("the write appended one event"))
    }

    pub(crate) fn publish(&self, thread_id: &ThreadId, update: LiveUpdate) {
        self.channels.publish(thread_id, update);
    }

    pub fn watch_live(&self, thread_id: &ThreadId) -> (Option<LiveUpdate>, LiveWatch) {
        self.channels.watch(thread_id)
    }

    pub async fn follow(&self, thread_id: ThreadId, after: Seq) -> Result<EventPages, FollowError> {
        let lookup = thread_id.clone();
        let last = self
            .store
            .call(move |store| store.last_seq(&lookup))
            .await?;
        if after > last {
            return Err(FollowError::CursorAhead {
                thread_id,
                after,
                last,
            });
        }
        let doorbell = self.channels.listen(&thread_id);
        let follower = Follower {
            hub: self.clone(),
            thread_id,
            cursor: after,
            doorbell,
        };
        Ok(Box::pin(stream::unfold(
            follower,
            |mut follower| async move {
                let page = follower.next_page().await;
                Some((page, follower))
            },
        )))
    }
}

#[allow(
    clippy::disallowed_methods,
    reason = "the engine's one call to Store::write_thread; clippy.toml bans every other"
)]
fn write_and_notify<T, F>(
    hub: &Hub,
    store: &mut Store,
    thread_id: &ThreadId,
    job: F,
) -> Result<Written<T>, StoreError>
where
    F: FnOnce(&mut ThreadWrite<'_>) -> Result<T, StoreError>,
{
    let measure =
        |turn: &TurnId, pending: &[ThreadEvent]| hub.channels.thought_ms(thread_id, turn, pending);
    let mut write = store.write_thread(thread_id)?;
    write.set_thought_ms(&measure);
    let value = job(&mut write)?;
    let events = write.commit()?;
    hub.channels.after_commit(thread_id, &events);
    hub.listeners.tell(&events);
    Ok(Written { value, events })
}

#[derive(Debug, thiserror::Error)]
pub enum FollowError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(
        "Cursor {} is ahead of thread {thread_id}, which ends at {}",
        .after.get(), .last.get()
    )]
    CursorAhead {
        thread_id: ThreadId,
        after: Seq,
        last: Seq,
    },
}

#[derive(Clone, Default)]
struct Channels(Arc<Mutex<HashMap<ThreadId, ThreadChannel>>>);

struct ThreadChannel {
    bell: watch::Sender<()>,
    followers: usize,
    live: Option<LiveState>,
    timing: TurnTiming,
}

enum TurnTiming {
    Idle,
    Active {
        turn_id: TurnId,
        started_at: Instant,
        frozen: Option<u64>,
    },
}

impl TurnTiming {
    fn first_output(&mut self, turn: &TurnId) {
        if let Self::Active {
            turn_id,
            started_at,
            frozen,
        } = self
            && turn_id == turn
        {
            frozen.get_or_insert_with(|| elapsed_ms(*started_at));
        }
    }

    fn committed(&mut self, event: &ThreadEventBody) {
        match event {
            ThreadEventBody::TurnStarted { turn_id, .. } => {
                *self = Self::Active {
                    turn_id: turn_id.clone(),
                    started_at: Instant::now(),
                    frozen: None,
                };
            }
            ThreadEventBody::ItemCompleted { turn_id, .. } => self.first_output(turn_id),
            ThreadEventBody::TurnCompleted { turn_id, .. } if matches!(self, Self::Active { turn_id: active, .. } if active == turn_id) =>
            {
                *self = Self::Idle;
            }
            _ => {}
        }
    }
}

fn elapsed_ms(started_at: Instant) -> u64 {
    started_at.elapsed().as_millis().min(u64::MAX as u128) as u64
}

impl Default for ThreadChannel {
    fn default() -> ThreadChannel {
        ThreadChannel {
            bell: watch::channel(()).0,
            followers: 0,
            live: None,
            timing: TurnTiming::Idle,
        }
    }
}

impl ThreadChannel {
    fn has_activity(&self) -> bool {
        self.followers > 0
            || matches!(self.timing, TurnTiming::Active { .. })
            || self
                .live
                .as_ref()
                .is_some_and(|live| live.watchers > 0 || live.running.is_some())
    }
}

struct LiveState {
    sender: broadcast::Sender<LiveUpdate>,
    watchers: usize,
    running: Option<RunningTurn>,
}

struct RunningTurn {
    turn_id: TurnId,
    replies: Vec<ReplySoFar>,
    hooks: Vec<ActiveHook>,
    stream: Option<ReplyStream>,
}

struct ReplyStream {
    index: usize,
    pending: Option<(Instant, usize)>,
}

impl RunningTurn {
    fn start_stream(&mut self, item_id: &str, delta: &str) {
        let index = self
            .replies
            .iter()
            .position(|reply| reply.item_id == item_id)
            .unwrap_or_else(|| {
                self.replies.push(ReplySoFar {
                    item_id: item_id.to_owned(),
                    text: String::new(),
                });
                self.replies.len() - 1
            });
        self.replies[index].text.push_str(delta);
        self.stream = Some(ReplyStream {
            index,
            pending: None,
        });
    }

    fn new(turn_id: &TurnId) -> RunningTurn {
        RunningTurn {
            turn_id: turn_id.clone(),
            replies: Vec::new(),
            hooks: Vec::new(),
            stream: None,
        }
    }
}

impl Channels {
    fn thought_ms(&self, id: &ThreadId, turn: &TurnId, pending: &[ThreadEvent]) -> u64 {
        let channels = self.lock();
        let Some(TurnTiming::Active {
            turn_id,
            started_at,
            frozen,
        }) = channels.get(id).map(|channel| &channel.timing)
        else {
            return 0;
        };
        if turn_id != turn {
            return 0;
        }
        if let Some(ms) = frozen {
            return *ms;
        }
        if pending.iter().any(|event| {
            matches!(&event.event, ThreadEventBody::ItemCompleted { turn_id, .. } if turn_id == turn)
        }) {
            return elapsed_ms(*started_at);
        }
        0
    }

    fn publish(&self, thread_id: &ThreadId, update: LiveUpdate) {
        let mut channels = self.lock();
        let channel = channels.entry(thread_id.clone()).or_default();
        match &update {
            LiveUpdate::ReplyDelta { turn_id, delta, .. } if !delta.is_empty() => {
                channel.timing.first_output(turn_id);
            }
            LiveUpdate::ItemStarted { turn_id, .. } => channel.timing.first_output(turn_id),
            _ => {}
        }
        let live = channel.live.get_or_insert_with(LiveState::new);
        if let Some(deadline) = live.publish(update) {
            self.flush_at(thread_id.clone(), deadline);
        }
        if !channel.has_activity() {
            channels.remove(thread_id);
        }
    }

    fn flush_at(&self, thread_id: ThreadId, deadline: Instant) {
        let channels = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep_until(deadline).await;
            if let Some(live) = channels
                .lock()
                .get_mut(&thread_id)
                .and_then(|c| c.live.as_mut())
            {
                live.flush(Some(deadline));
            }
        });
    }

    fn after_commit(&self, thread_id: &ThreadId, events: &[ThreadEvent]) {
        if events.is_empty() {
            return;
        }
        let mut channels = self.lock();
        let channel = channels.entry(thread_id.clone()).or_default();
        for event in events {
            channel.timing.committed(&event.event);
        }
        if let Some(live) = &mut channel.live {
            live.finish_stream();
            for event in events {
                match &event.event {
                    ThreadEventBody::TurnCompleted { turn_id, .. } => live.end_turn(turn_id),
                    ThreadEventBody::QuestionAsked { question } => {
                        live.drop_question_copy(&question.asked_in);
                    }
                    _ => {}
                }
            }
            if !live.is_active() {
                channel.live = None;
            }
        }
        if channel.followers > 0 {
            channel.bell.send_replace(());
        }
        if !channel.has_activity() {
            channels.remove(thread_id);
        }
    }

    fn watch(&self, thread_id: &ThreadId) -> (Option<LiveUpdate>, LiveWatch) {
        let mut channels = self.lock();
        let live = channels
            .entry(thread_id.clone())
            .or_default()
            .live
            .get_or_insert_with(LiveState::new);
        live.flush(None);
        live.watchers += 1;
        let snapshot = live.running.as_ref().map(|running| LiveUpdate::Snapshot {
            turn_id: running.turn_id.clone(),
            replies: running.replies.clone(),
            hooks: running.hooks.clone(),
        });
        let watch = LiveWatch {
            receiver: live.sender.subscribe(),
            guard: WatchGuard {
                channels: self.clone(),
                thread_id: thread_id.clone(),
            },
        };
        (snapshot, watch)
    }

    fn release_live(&self, thread_id: &ThreadId) {
        let mut channels = self.lock();
        let Some(channel) = channels.get_mut(thread_id) else {
            return;
        };
        if let Some(live) = &mut channel.live {
            live.watchers = live.watchers.saturating_sub(1);
            if !live.is_active() {
                channel.live = None;
            }
        }
        if !channel.has_activity() {
            channels.remove(thread_id);
        }
    }

    fn listen(&self, thread_id: &ThreadId) -> watch::Receiver<()> {
        let mut channels = self.lock();
        let channel = channels.entry(thread_id.clone()).or_default();
        channel.followers += 1;
        channel.bell.subscribe()
    }

    fn release_follower(&self, thread_id: &ThreadId) {
        let mut channels = self.lock();
        let Some(channel) = channels.get_mut(thread_id) else {
            return;
        };
        channel.followers = channel.followers.saturating_sub(1);
        if !channel.has_activity() {
            channels.remove(thread_id);
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<ThreadId, ThreadChannel>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl LiveState {
    fn new() -> LiveState {
        LiveState {
            sender: broadcast::channel(LIVE_BACKLOG).0,
            watchers: 0,
            running: None,
        }
    }

    fn is_active(&self) -> bool {
        self.watchers > 0 || self.running.is_some()
    }

    fn end_turn(&mut self, turn_id: &TurnId) {
        if self
            .running
            .as_ref()
            .is_some_and(|running| &running.turn_id == turn_id)
        {
            self.running = None;
        }
    }

    fn drop_question_copy(&mut self, asked_in: &AskedIn) {
        if let (Some(running), AskedIn::Reply { item_id }) = (&mut self.running, asked_in) {
            running.replies.retain(|reply| reply.item_id != *item_id);
        }
    }

    fn publish(&mut self, update: LiveUpdate) -> Option<Instant> {
        if let LiveUpdate::ReplyDelta {
            turn_id,
            item_id,
            delta,
        } = &update
            && let Some(turn) = &mut self.running
            && turn.turn_id == *turn_id
            && let Some(stream) = &mut turn.stream
            && turn.replies[stream.index].item_id == *item_id
        {
            let text = &mut turn.replies[stream.index].text;
            let start = text.len();
            text.push_str(delta);
            if self.watchers == 0 || stream.pending.is_some() {
                return None;
            }
            let deadline = Instant::now() + DELTA_WINDOW;
            stream.pending = Some((deadline, start));
            return Some(deadline);
        }
        self.finish_stream();
        self.remember(&update);
        let _ = self.sender.send(update);
        None
    }

    fn remember(&mut self, update: &LiveUpdate) {
        match update {
            LiveUpdate::ReplyDelta {
                turn_id,
                item_id,
                delta,
            } => self.running_turn(turn_id).start_stream(item_id, delta),
            LiveUpdate::Hook {
                turn_id,
                hook_id,
                state: HookState::Running { label },
            } => self.hook_started(turn_id, hook_id, label),
            LiveUpdate::Hook {
                turn_id,
                hook_id,
                state: HookState::Finished,
            } => self.hook_finished(turn_id, hook_id),
            _ => {}
        }
    }

    fn finish_stream(&mut self) {
        self.flush(None);
        if let Some(turn) = &mut self.running {
            turn.stream = None;
        }
    }

    fn flush(&mut self, deadline: Option<Instant>) {
        let Some(turn) = &mut self.running else {
            return;
        };
        let Some(stream) = &mut turn.stream else {
            return;
        };
        if let Some((_, start)) = stream
            .pending
            .take_if(|(due, _)| deadline.is_none_or(|d| d == *due))
        {
            let reply = &turn.replies[stream.index];
            let _ = self.sender.send(LiveUpdate::ReplyDelta {
                turn_id: turn.turn_id.clone(),
                item_id: reply.item_id.clone(),
                delta: reply.text[start..].to_owned(),
            });
        }
    }

    fn running_turn(&mut self, turn_id: &TurnId) -> &mut RunningTurn {
        if self
            .running
            .as_ref()
            .is_some_and(|running| running.turn_id != *turn_id)
        {
            self.running = None;
        }
        self.running
            .get_or_insert_with(|| RunningTurn::new(turn_id))
    }

    fn hook_started(&mut self, turn_id: &TurnId, hook_id: &HookId, label: &str) {
        let hooks = &mut self.running_turn(turn_id).hooks;
        hooks.retain(|hook| hook.hook_id != *hook_id);
        hooks.push(ActiveHook {
            hook_id: hook_id.clone(),
            label: label.to_owned(),
        });
    }

    fn hook_finished(&mut self, turn_id: &TurnId, hook_id: &HookId) {
        if let Some(running) = &mut self.running
            && running.turn_id == *turn_id
        {
            running.hooks.retain(|hook| hook.hook_id != *hook_id);
        }
    }
}

struct Follower {
    hub: Hub,
    thread_id: ThreadId,
    cursor: Seq,
    doorbell: watch::Receiver<()>,
}

impl Follower {
    async fn next_page(&mut self) -> Result<Vec<ThreadEvent>, StoreError> {
        loop {
            self.doorbell.mark_unchanged();
            let (thread_id, after) = (self.thread_id.clone(), self.cursor);
            let page = self
                .hub
                .store
                .call(move |store| store.events_after(&thread_id, after, PAGE_BYTES))
                .await?;
            if let Some(last) = page.last() {
                self.cursor = last.seq;
                return Ok(page);
            }
            self.doorbell
                .changed()
                .await
                .expect("the hub keeps a doorbell while it has followers");
        }
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.hub.channels.release_follower(&self.thread_id);
    }
}

#[cfg(test)]
mod tests {
    use std::future::{Future, poll_fn};
    use std::pin::Pin;
    use std::task::Poll;
    use std::time::Duration;

    use futures_util::StreamExt;
    use kratos_protocol::{
        AgentItem, CreateThread, CreateWorkspace, TurnChanges, TurnOrigin, TurnOutcome,
    };
    use kratos_store::{NewPlace, Store};
    use serde_json::json;

    use super::*;
    use crate::store_thread;

    fn delta(turn: &str, item: &str, text: &str) -> LiveUpdate {
        LiveUpdate::ReplyDelta {
            turn_id: TurnId::new(turn.into()),
            item_id: item.into(),
            delta: text.into(),
        }
    }

    #[tokio::test]
    async fn first_delta_is_immediate_and_a_burst_flushes_without_another_event() {
        let channels = Channels::default();
        let id = ThreadId::new("chat".into());
        let (_, mut watch) = channels.watch(&id);
        let reply = |text| delta("turn", "reply", text);
        channels.publish(&id, reply("first"));
        assert_eq!(watch.try_recv().unwrap(), reply("first"));
        for _ in 0..512 {
            channels.publish(&id, reply("é"));
        }
        assert!(matches!(
            watch.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        let batch = tokio::time::timeout(Duration::from_secs(1), watch.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(batch, reply(&"é".repeat(512)));
        assert!(watch.is_empty());
    }

    #[tokio::test]
    async fn a_new_item_turn_or_hook_never_overtakes_pending_text() {
        let channels = Channels::default();
        let id = ThreadId::new("chat".into());
        let (_, mut watch) = channels.watch(&id);
        let updates = [
            delta("one", "a", "1"),
            delta("one", "a", "2"),
            delta("one", "b", "3"),
            delta("one", "b", "4"),
            delta("two", "b", "5"),
            delta("two", "b", "6"),
            LiveUpdate::Hook {
                turn_id: TurnId::new("two".into()),
                hook_id: HookId::new("hook".into()),
                state: HookState::Finished,
            },
        ];
        for update in &updates {
            channels.publish(&id, update.clone());
        }
        for expected in updates {
            assert_eq!(watch.try_recv().unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn a_snapshot_includes_pending_text_once_and_commit_flushes_the_rest() {
        let home = tempfile::tempdir().unwrap();
        let (hub, id) = hub_with_a_thread(home.path());
        let (_, mut first) = hub.watch_live(&id);
        let reply = |text| delta("turn", "reply", text);
        hub.publish(&id, reply("a"));
        hub.publish(&id, reply("b"));
        let (snapshot, mut joined) = hub.watch_live(&id);
        assert!(
            matches!(snapshot, Some(LiveUpdate::Snapshot { replies, .. }) if replies[0].text == "ab")
        );
        assert_eq!(first.try_recv().unwrap(), reply("a"));
        assert_eq!(first.try_recv().unwrap(), reply("b"));
        hub.publish(&id, reply("c"));
        hub.publish(&id, reply("d"));
        hub.append(
            id.clone(),
            ThreadEventBody::TurnCompleted {
                turn_id: TurnId::new("turn".into()),
                outcome: kratos_protocol::TurnOutcome::Completed,
                changes: kratos_protocol::TurnChanges::default(),
                context: None,
                thought_ms: 0,
            },
        )
        .await
        .unwrap();
        assert_eq!(joined.try_recv().unwrap(), reply("cd"));
        assert!(hub.watch_live(&id).0.is_none());
        tokio::time::sleep(DELTA_WINDOW * 2).await;
        assert!(joined.is_empty());
    }

    fn hub_with_a_thread(home: &std::path::Path) -> (Hub, ThreadId) {
        let mut store = Store::open(home).unwrap();
        let workspace: CreateWorkspace =
            serde_json::from_value(json!({ "name": "repo", "path": home })).unwrap();
        let workspace = store.create_workspace(&workspace).unwrap();
        let thread: CreateThread = serde_json::from_value(
            json!({ "workspaceId": workspace.id, "title": "chat", "provider": "codex" }),
        )
        .unwrap();
        let thread = store
            .create_thread(
                &thread,
                &NewPlace::ProjectFolder {
                    folder: workspace.path,
                },
            )
            .unwrap();
        let (store_thread, store_jobs) = store_thread::channel();
        std::thread::spawn(move || store_jobs.run(store));
        (Hub::new(store_thread), thread.id)
    }

    #[tokio::test]
    async fn first_reply_freezes_thought_time_for_listeners_and_history() {
        let home = tempfile::tempdir().unwrap();
        let (hub, id) = hub_with_a_thread(home.path());
        let turn = TurnId::new("turn".into());
        let started = turn.clone();
        hub.write(id.clone(), move |write| {
            write.start_turn(started, TurnOrigin::Messages)
        })
        .await
        .unwrap();
        hub.publish(&id, delta("turn", "reply", ""));
        tokio::time::sleep(DELTA_WINDOW).await;
        hub.publish(&id, delta("turn", "reply", "first"));
        let first = hub.channels.thought_ms(&id, &turn, &[]);
        assert!(first > 0);
        tokio::time::sleep(DELTA_WINDOW).await;
        hub.publish(&id, delta("turn", "reply", " more"));
        let mut listener = hub.listen_to_every_thread();
        hub.write(id.clone(), move |write| {
            write.complete_turn(turn, TurnOutcome::Completed, TurnChanges::default(), None)
        })
        .await
        .unwrap();
        let event = listener.try_recv().unwrap();
        assert!(
            matches!(event.event, ThreadEventBody::TurnCompleted { thought_ms, .. } if thought_ms == first)
        );
        let history = hub
            .store
            .call(move |store| store.events_after(&id, Seq::BEFORE_FIRST, PAGE_BYTES))
            .await
            .unwrap();
        assert_eq!(history.last(), Some(&event));
        assert!(hub.channels.lock().is_empty());
    }

    #[tokio::test]
    async fn an_item_and_completion_in_one_write_record_thought_time() {
        let home = tempfile::tempdir().unwrap();
        let (hub, id) = hub_with_a_thread(home.path());
        let turn_id = TurnId::new("turn".into());
        hub.append(
            id.clone(),
            ThreadEventBody::TurnStarted {
                turn_id: turn_id.clone(),
                origin: TurnOrigin::Messages,
            },
        )
        .await
        .unwrap();
        tokio::time::sleep(DELTA_WINDOW).await;
        let written = hub
            .write(id, move |write| {
                write.append(ThreadEventBody::ItemCompleted {
                    turn_id,
                    item: AgentItem::Message {
                        id: "reply".into(),
                        text: "done".into(),
                    },
                    reason: None,
                })?;
                write.append(ThreadEventBody::TurnCompleted {
                    turn_id: TurnId::new("turn".into()),
                    outcome: TurnOutcome::Completed,
                    changes: TurnChanges::default(),
                    context: None,
                    thought_ms: 0,
                })?;
                Ok(())
            })
            .await
            .unwrap();
        assert!(
            matches!(written.events[1].event, ThreadEventBody::TurnCompleted { thought_ms, .. } if thought_ms > 0)
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_committed_completion_clears_its_live_reply_even_if_the_writer_is_cancelled() {
        let home = tempfile::tempdir().unwrap();
        let (hub, thread_id) = hub_with_a_thread(home.path());
        hub.publish(
            &thread_id,
            LiveUpdate::ReplyDelta {
                turn_id: TurnId::new("finished".into()),
                item_id: "reply".into(),
                delta: "hello".into(),
            },
        );
        let mut append = Box::pin(hub.append(
            thread_id.clone(),
            ThreadEventBody::TurnCompleted {
                turn_id: TurnId::new("finished".into()),
                outcome: kratos_protocol::TurnOutcome::Completed,
                changes: kratos_protocol::TurnChanges::default(),
                context: None,
                thought_ms: 0,
            },
        ));
        assert!(poll_once(&mut append).await.is_pending());
        drop(append);

        let live = hub.clone();
        let snapshot = hub.store.call(move |_| live.watch_live(&thread_id).0).await;
        assert!(
            snapshot.is_none(),
            "completion must be visible after live state is cleared"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_append_that_lands_after_a_follower_reads_but_before_it_waits_is_not_lost() {
        let home = tempfile::tempdir().unwrap();
        let (hub, thread_id) = hub_with_a_thread(home.path());
        let mut pages = hub
            .follow(thread_id.clone(), Seq::BEFORE_FIRST)
            .await
            .unwrap();
        let mut next = pages.next();
        assert!(poll_once(&mut next).await.is_pending());

        let body = ThreadEventBody::UserMessage { text: "one".into() };
        hub.append(thread_id, body).await.unwrap();

        let page = tokio::time::timeout(Duration::from_secs(10), next)
            .await
            .expect("the follower slept on an event it had not read")
            .expect("a follow never ends")
            .unwrap();
        assert_eq!(
            page.iter().map(|event| event.seq.get()).collect::<Vec<_>>(),
            [1]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_append_whose_request_is_dropped_after_it_queues_still_wakes_the_followers() {
        let home = tempfile::tempdir().unwrap();
        let (hub, thread_id) = hub_with_a_thread(home.path());
        let mut pages = hub
            .follow(thread_id.clone(), Seq::BEFORE_FIRST)
            .await
            .unwrap();
        let mut next = pages.next();
        assert!(poll_once(&mut next).await.is_pending());

        let body = ThreadEventBody::UserMessage { text: "one".into() };
        let mut append = Box::pin(hub.append(thread_id, body));
        assert!(poll_once(&mut append).await.is_pending());
        drop(append);

        let page = tokio::time::timeout(Duration::from_secs(10), next)
            .await
            .expect("the follower slept on an event that was committed")
            .expect("a follow never ends")
            .unwrap();
        assert_eq!(
            page.iter().map(|event| event.seq.get()).collect::<Vec<_>>(),
            [1]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn idle_and_finished_live_watches_clean_up_channel_entries_on_drop() {
        let home = tempfile::tempdir().unwrap();
        let (hub, thread_id) = hub_with_a_thread(home.path());

        let (snapshot, watch) = hub.watch_live(&thread_id);
        assert!(snapshot.is_none());
        assert_eq!(hub.channels.lock().len(), 1);
        drop(watch);
        assert_eq!(
            hub.channels.lock().len(),
            0,
            "dropping an idle watch must remove the channel entry"
        );

        let watch = hub.watch_live(&thread_id).1.into_stream();
        hub.publish(
            &thread_id,
            LiveUpdate::ReplyDelta {
                turn_id: TurnId::new("t1".into()),
                item_id: "r1".into(),
                delta: "hi".into(),
            },
        );
        hub.append(
            thread_id.clone(),
            ThreadEventBody::TurnCompleted {
                turn_id: TurnId::new("t1".into()),
                outcome: kratos_protocol::TurnOutcome::Completed,
                changes: kratos_protocol::TurnChanges::default(),
                context: None,
                thought_ms: 0,
            },
        )
        .await
        .unwrap();
        assert_eq!(hub.channels.lock().len(), 1);
        drop(watch);
        assert_eq!(
            hub.channels.lock().len(),
            0,
            "dropping the last watcher after turn completion must remove the channel entry"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_reconnect_shows_every_hook_still_running_and_none_that_finished() {
        let home = tempfile::tempdir().unwrap();
        let (hub, thread_id) = hub_with_a_thread(home.path());
        let hook = |hook_id: &str, state| LiveUpdate::Hook {
            turn_id: TurnId::new("t1".into()),
            hook_id: HookId::new(hook_id.into()),
            state,
        };
        let running = |label: &str| HookState::Running {
            label: label.into(),
        };
        let shown = || -> Option<Vec<String>> {
            match hub.watch_live(&thread_id).0 {
                Some(LiveUpdate::Snapshot { hooks, .. }) => {
                    Some(hooks.into_iter().map(|hook| hook.label).collect())
                }
                _ => None,
            }
        };
        let labels = |labels: &[&str]| Some(labels.iter().map(ToString::to_string).collect());

        hub.publish(&thread_id, hook("a", running("Lint")));
        hub.publish(&thread_id, hook("b", running("Test")));
        assert_eq!(shown(), labels(&["Lint", "Test"]));

        hub.publish(&thread_id, hook("a", HookState::Finished));
        assert_eq!(shown(), labels(&["Test"]));

        hub.publish(&thread_id, hook("b", HookState::Finished));
        assert_eq!(
            shown(),
            labels(&[]),
            "a late follower is told that no hook runs any more"
        );

        hub.append(thread_id.clone(), interrupted("t1"))
            .await
            .unwrap();
        assert_eq!(shown(), None);
        assert_eq!(
            hub.channels.lock().len(),
            0,
            "an ended turn keeps no channel"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_end_of_a_turn_clears_a_hook_that_never_reported_its_end() {
        let home = tempfile::tempdir().unwrap();
        let (hub, thread_id) = hub_with_a_thread(home.path());
        hub.publish(
            &thread_id,
            LiveUpdate::Hook {
                turn_id: TurnId::new("t1".into()),
                hook_id: HookId::new("lost".into()),
                state: HookState::Running {
                    label: "Lint".into(),
                },
            },
        );
        assert!(hub.watch_live(&thread_id).0.is_some());

        hub.append(thread_id.clone(), interrupted("t1"))
            .await
            .unwrap();

        assert!(hub.watch_live(&thread_id).0.is_none());
    }

    fn interrupted(turn_id: &str) -> ThreadEventBody {
        ThreadEventBody::TurnCompleted {
            turn_id: TurnId::new(turn_id.into()),
            outcome: kratos_protocol::TurnOutcome::Interrupted,
            changes: kratos_protocol::TurnChanges::default(),
            context: None,
            thought_ms: 0,
        }
    }

    async fn poll_once<F: Future + Unpin>(future: &mut F) -> Poll<F::Output> {
        poll_fn(|cx| Poll::Ready(Pin::new(&mut *future).poll(cx))).await
    }
}
