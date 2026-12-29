use std::{ffi::OsStr, path::PathBuf};

use gpui::{AppContext as _, Context, Entity, SharedString, Window};

use super::Shell;
use crate::{
    agent_check::Readiness,
    antigravity_models,
    connect::{ConnectAgents, ConnectEvent, SetUp},
    provider::{Model, Provider},
    saved::Saved,
    threads::Place,
};

pub(super) const MESSAGE_HINT: &str = "Ask anything";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ModelPick {
    Automatic,
    Yours,
}

impl ModelPick {
    pub(super) fn of(saved: &Saved) -> Self {
        let is_untouched =
            saved.recent_models.is_empty() && saved.defaults.model == Model::default();
        if is_untouched {
            Self::Automatic
        } else {
            Self::Yours
        }
    }
}

impl Shell {
    pub(super) fn hear_connect(
        &mut self,
        agents: &Entity<ConnectAgents>,
        event: &ConnectEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ConnectEvent::Start(set_up) => {
                let provider = set_up.connection.provider;
                let current = self.defaults.model.subscription;
                if current != provider && agents.read(cx).needs_set_up(current) {
                    self.defaults.set_model(provider.default_model());
                }
                self.model_pick = ModelPick::Yours;
                self.begin_set_up(*set_up, window, cx);
            }
            ConnectEvent::Looked(connection) => {
                self.engine.forget_ready_agent();
                let is_connected = agents
                    .read(cx)
                    .readiness()
                    .contains(&(connection.provider, Readiness::Connected));
                if connection.provider == Provider::Antigravity && is_connected {
                    self.list_antigravity_models(connection.find, cx);
                }
                self.use_an_agent_that_works(agents, cx);
                self.get_agent_ready(cx);
            }
        }
        cx.notify();
    }

    fn list_antigravity_models(&self, find: fn(&OsStr) -> Option<PathBuf>, cx: &mut Context<Self>) {
        let cache = self
            .persistence
            .as_ref()
            .map(|persistence| antigravity_models::cache_path(&persistence.path));
        cx.spawn(async move |shell, cx| {
            let refreshed = cx
                .background_spawn(async move {
                    find(&kratos_process::search_path())
                        .map(|agy| antigravity_models::refresh(&agy, cache.as_deref()))
                })
                .await;
            if let Some(Err(error)) = refreshed {
                eprintln!("kratos: Antigravity did not list its models: {error}");
            }
            shell
                .update(cx, |shell, cx| shell.use_listed_models(cx))
                .ok();
        })
        .detach();
    }

    pub(super) fn use_listed_models(&mut self, cx: &mut Context<Self>) {
        if self.defaults.model == antigravity_models::AGY_PICKS {
            self.defaults.set_model(antigravity_models::usual());
        }
        self.defaults.use_listed_model();
        for thread in self.threads.iter_mut() {
            thread.defaults.use_listed_model();
        }
        self.picker.update(cx, |picker, _| {
            for model in picker.favorites.iter_mut().chain(&mut picker.recent) {
                *model = model.as_listed();
            }
        });
        self.schedule_save(cx);
        cx.notify();
    }

    fn begin_set_up(&mut self, set_up: SetUp, window: &mut Window, cx: &mut Context<Self>) {
        self.panes.dock.open_terminal();
        self.panes
            .terminal
            .update(cx, |terminal, cx| terminal.begin(set_up, window, cx));
    }

    fn use_an_agent_that_works(&mut self, agents: &Entity<ConnectAgents>, cx: &mut Context<Self>) {
        if self.model_pick == ModelPick::Yours {
            return;
        }
        let picked = self.defaults.model.subscription;
        if let Some(works) = agents.read(cx).instead_of(picked) {
            self.defaults.set_model(works.default_model());
        }
    }

    pub(super) fn message_hint(&self, cx: &Context<Self>) -> SharedString {
        self.connect
            .read(cx)
            .hint()
            .unwrap_or_else(|| MESSAGE_HINT.into())
    }

    pub(super) fn is_on_connect_cards(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.place() == Place::Home && self.connect.read(cx).keeps_focus(window)
    }
}
