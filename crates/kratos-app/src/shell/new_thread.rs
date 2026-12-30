use gpui::{App, Entity, SharedString};
use gpui_base::input::TextareaState;
use kratos_protocol::ContextLimit;

use crate::{home_tips::TipTurn, provider::Model, threads::QueuedMessage};

#[derive(Debug, Default)]
enum Sending {
    #[default]
    NotWaiting,
    WhenProjectIsChecked(QueuedMessage),
    OnlyWorksInAChat {
        command: &'static str,
        typed: QueuedMessage,
    },
}

pub(super) struct NewThread {
    pub(super) message: Entity<TextareaState>,
    pub(super) files: Vec<SharedString>,
    pub(super) tip: TipTurn,
    sending: Sending,
    pub(super) limit: Option<(Model, ContextLimit)>,
}

impl NewThread {
    pub(super) fn new(message: Entity<TextareaState>) -> Self {
        Self {
            message,
            files: Vec::new(),
            tip: TipTurn::by_the_clock(),
            sending: Sending::default(),
            limit: None,
        }
    }

    pub(super) fn limit_for(&self, model: Model) -> Option<ContextLimit> {
        self.limit
            .filter(|(chosen, _)| *chosen == model)
            .map(|(_, limit)| limit)
    }

    pub(super) fn send_when_project_is_checked(&mut self, cx: &App) {
        self.sending = Sending::WhenProjectIsChecked(self.written(cx));
    }

    pub(super) fn stop_waiting(&mut self) {
        self.sending = Sending::NotWaiting;
    }

    pub(super) fn is_waiting(&self, cx: &App) -> bool {
        match &self.sending {
            Sending::NotWaiting | Sending::OnlyWorksInAChat { .. } => false,
            Sending::WhenProjectIsChecked(submitted) => *submitted == self.written(cx),
        }
    }

    pub(super) fn keep_command(&mut self, command: &'static str, cx: &App) {
        self.sending = Sending::OnlyWorksInAChat {
            command,
            typed: self.written(cx),
        };
    }

    pub(super) fn kept_command(&self, cx: &App) -> Option<&'static str> {
        match &self.sending {
            Sending::OnlyWorksInAChat { command, typed } if *typed == self.written(cx) => {
                Some(command)
            }
            Sending::OnlyWorksInAChat { .. }
            | Sending::NotWaiting
            | Sending::WhenProjectIsChecked(_) => None,
        }
    }

    fn written(&self, cx: &App) -> QueuedMessage {
        (self.message.read(cx).value(), self.files.clone())
    }
}
