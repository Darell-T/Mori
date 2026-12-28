use std::collections::{HashMap, HashSet};

use gpui::{AppContext as _, Context, SharedString, Task, Window};
use kratos_api_client::Followed;
use kratos_protocol::{GetReady, Seq};

use super::Shell;
use crate::{engine::Engine, sidebar::EngineLink, threads::ThreadId};

const CHATS_KEPT_WARM: usize = 8;

pub(super) enum EngineState {
    Checking,
    Restarting,
    Connected(Engine),
    Unavailable { problem: SharedString },
}

impl EngineState {
    pub(super) fn connected(&self) -> Option<&Engine> {
        match self {
            Self::Connected(engine) => Some(engine),
            Self::Checking | Self::Restarting | Self::Unavailable { .. } => None,
        }
    }

    pub(super) fn link_status(&self) -> EngineLink {
        match self {
            Self::Checking => EngineLink::Looking,
            Self::Connected(_) => EngineLink::On,
            Self::Restarting => EngineLink::Restarting,
            Self::Unavailable { problem } => EngineLink::Off(problem.clone()),
        }
    }
}

pub(super) struct EngineConnection {
    state: EngineState,
    following: HashMap<ThreadId, Task<()>>,
    reading: HashSet<ThreadId>,
    warm: Vec<ThreadId>,
    heard: HashMap<ThreadId, Seq>,
    got_ready: Option<GetReady>,
}

impl EngineConnection {
    pub(super) fn new() -> Self {
        Self {
            state: EngineState::Checking,
            following: HashMap::new(),
            reading: HashSet::new(),
            warm: Vec::new(),
            heard: HashMap::new(),
            got_ready: None,
        }
    }

    pub(super) fn state(&self) -> &EngineState {
        &self.state
    }

    pub(super) fn connected(&self) -> Option<&Engine> {
        self.state.connected()
    }

    pub(super) fn connect(&mut self, engine: Engine) {
        self.state = EngineState::Connected(engine);
        self.following.clear();
        self.reading.clear();
        self.got_ready = None;
    }

    pub(super) fn restart(&mut self) {
        self.state = EngineState::Restarting;
    }

    pub(super) fn give_up(&mut self, problem: SharedString) {
        self.state = EngineState::Unavailable { problem };
    }

    pub(super) fn follow(&mut self, id: ThreadId, task: Task<()>) {
        self.following.insert(id, task);
    }

    pub(super) fn stop_following(&mut self, id: ThreadId) {
        self.following.remove(&id);
        self.heard.remove(&id);
        self.warm.retain(|warm| *warm != id);
    }

    pub(super) fn heard(&self, id: ThreadId) -> Seq {
        self.heard.get(&id).copied().unwrap_or(Seq::BEFORE_FIRST)
    }

    pub(super) fn has_heard(&mut self, id: ThreadId, batch: &[Followed]) {
        let last = batch.iter().rev().find_map(|followed| match followed {
            Followed::Event(event) => Some(event.seq),
            Followed::Live(_) => None,
        });
        if let Some(last) = last {
            self.heard.insert(id, last);
        }
    }

    pub(super) fn start_reading(&mut self, id: ThreadId) -> bool {
        self.reading.insert(id)
    }

    pub(super) fn stop_reading(&mut self, id: ThreadId) {
        self.reading.remove(&id);
    }

    pub(super) fn is_warm(&self, id: ThreadId) -> bool {
        self.warm.contains(&id)
    }

    pub(super) fn warm_up(&mut self, id: ThreadId) {
        if !self.is_warm(id) {
            self.warm.insert(0, id);
        }
    }

    pub(super) fn keep_warm(
        &mut self,
        wanted: Vec<ThreadId>,
        exists: impl Fn(ThreadId) -> bool,
    ) -> Vec<ThreadId> {
        let most = wanted.len() + CHATS_KEPT_WARM;
        let before = std::mem::replace(&mut self.warm, wanted);
        let is_left = |id: &ThreadId| exists(*id) && !self.warm.contains(id);
        let left: Vec<_> = before.into_iter().filter(is_left).collect();
        self.warm.extend(left);
        self.warm.split_off(most.min(self.warm.len()))
    }

    pub(super) fn unfollow_cold_chats(&mut self) -> Vec<ThreadId> {
        self.following.retain(|id, _| self.warm.contains(id));
        let is_new = |id: &ThreadId| !self.following.contains_key(id);
        self.warm.iter().copied().filter(is_new).collect()
    }

    pub(super) fn forget_ready_agent(&mut self) {
        self.got_ready = None;
    }

    pub(super) fn agent_to_wake(&mut self, wanted: Option<GetReady>) -> Option<GetReady> {
        if wanted == self.got_ready {
            return None;
        }
        self.got_ready.clone_from(&wanted);
        wanted
    }
}

impl Shell {
    pub(super) fn spawn_engine<T: Send + 'static>(
        &self,
        cx: &mut Context<Self>,
        ask: impl FnOnce(&Engine) -> T + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) -> bool {
        let Some(engine) = self.engine.connected().cloned() else {
            return false;
        };
        let task = cx.background_spawn(async move { ask(&engine) });
        cx.spawn(async move |shell, cx| {
            let answer = task.await;
            shell
                .update(cx, |shell, cx| {
                    then(shell, answer, cx);
                    cx.notify();
                })
                .ok();
        })
        .detach();
        true
    }

    pub(super) fn spawn_engine_in<T: Send + 'static>(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        ask: impl FnOnce(&Engine) -> T + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) -> bool {
        let Some(engine) = self.engine.connected().cloned() else {
            return false;
        };
        let task = cx.background_spawn(async move { ask(&engine) });
        cx.spawn_in(window, async move |shell, cx| {
            let answer = task.await;
            shell
                .update_in(cx, |shell, window, cx| {
                    then(shell, answer, window, cx);
                    cx.notify();
                })
                .ok();
        })
        .detach();
        true
    }

    pub(super) fn spawn_for_chat<T: Send + 'static>(
        &self,
        chat: ThreadId,
        cx: &mut Context<Self>,
        ask: impl FnOnce(&Engine, &kratos_protocol::ThreadId) -> T + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) -> bool {
        let Some(remote) = self.remote_of(chat) else {
            return false;
        };
        self.spawn_engine(cx, move |engine| ask(engine, &remote), then)
    }
}
