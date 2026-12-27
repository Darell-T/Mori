use std::collections::HashMap;

use gpui::{SharedString, Task};
use kratos_protocol::GetReady;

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
