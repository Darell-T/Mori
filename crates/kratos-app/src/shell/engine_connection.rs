use std::collections::HashMap;

use gpui::{AppContext as _, Context, SharedString, Task, Window};
use kratos_protocol::GetReady;

use super::Shell;
use crate::{engine::Engine, sidebar::EngineLink, threads::ThreadId};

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
    got_ready: Option<GetReady>,
}

impl EngineConnection {
    pub(super) fn new() -> Self {
        Self {
            state: EngineState::Checking,
            following: HashMap::new(),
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
