use std::time::Duration;

use alacritty_terminal::{grid::Dimensions as _, index::Column};
use gpui::{Context, Task, Window};

use super::{TerminalEvent, TerminalPanel};
use crate::{
    agent_check::Step,
    connect::SetUp,
    terminal::{Session, ShellKind},
};

const PROMPT_SETTLES: Duration = Duration::from_millis(350);

pub(super) enum Work {
    Yours,
    WaitingForPrompt { set_up: SetUp, _type_soon: Task<()> },
    Typed { set_up: SetUp, prompt: String },
    Running { set_up: SetUp, prompt: String },
}

impl TerminalPanel {
    pub(crate) fn begin(&mut self, set_up: SetUp, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shell) = self.shell_for(set_up) else {
            self.failed = Some(
                format!(
                    "None of the shells here can {} {}.",
                    set_up.step.name().to_lowercase(),
                    set_up.connection.provider.name()
                )
                .into(),
            );
            cx.notify();
            return;
        };
        let before = self.tabs.len();
        self.start(&shell, cx);
        if self.tabs.len() > before {
            self.type_soon(self.active, set_up, cx);
        }
        self.focus.focus(window, cx);
    }

    fn shell_for(&self, set_up: SetUp) -> Option<ShellKind> {
        self.shells
            .get(self.default)
            .into_iter()
            .chain(&self.shells)
            .find(|shell| {
                let command = set_up.connection.command(set_up.step, shell.family);
                command.is_some()
            })
            .cloned()
    }

    fn type_soon(&mut self, index: usize, set_up: SetUp, cx: &mut Context<Self>) {
        let id = self.tabs[index].id;
        let soon = cx.spawn(async move |panel, cx| {
            cx.background_executor().timer(PROMPT_SETTLES).await;
            panel
                .update(cx, |panel, cx| panel.type_command(id, cx))
                .ok();
        });
        self.tabs[index].work = Work::WaitingForPrompt {
            set_up,
            _type_soon: soon,
        };
    }

    fn type_command(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        let Work::WaitingForPrompt { set_up, .. } = self.tabs[index].work else {
            return;
        };
        let prompt = cursor_row(&self.tabs[index].session.borrow());
        if prompt.is_empty() {
            self.type_soon(index, set_up, cx);
            return;
        }
        let Some(command) = self.command_in(index, set_up) else {
            return;
        };
        self.tabs[index].session.borrow().paste(command);
        self.tabs[index].work = Work::Typed { set_up, prompt };
        cx.notify();
    }

    fn command_in(&self, index: usize, set_up: SetUp) -> Option<&'static str> {
        let name = self.tabs[index].shell;
        let shell = self.shells.iter().find(|shell| shell.name == name)?;
        set_up.connection.command(set_up.step, shell.family)
    }

    pub(super) fn follow_set_up(&mut self, index: usize, cx: &mut Context<Self>) {
        match &self.tabs[index].work {
            Work::Yours | Work::Typed { .. } => {}
            Work::WaitingForPrompt { set_up, .. } => {
                let set_up = *set_up;
                self.type_soon(index, set_up, cx);
            }
            Work::Running { set_up, prompt } => {
                let is_back = cursor_row(&self.tabs[index].session.borrow()) == *prompt;
                if is_back {
                    let ended = *set_up;
                    self.tabs[index].work = Work::Yours;
                    cx.emit(TerminalEvent::SetUpEnded(ended));
                }
            }
        }
    }

    pub(super) fn run_set_up(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        if let Work::Typed { set_up, prompt } = &tab.work {
            tab.work = Work::Running {
                set_up: *set_up,
                prompt: prompt.clone(),
            };
        }
    }

    pub(crate) fn set_up_hint(&self) -> Option<&'static str> {
        let tab = self.tabs.get(self.active)?;
        if tab.folder != self.folder {
            return None;
        }
        match &tab.work {
            Work::Yours | Work::WaitingForPrompt { .. } => None,
            Work::Typed { set_up, .. } => Some(match set_up.step {
                Step::SignIn => "Press Enter to sign in",
                Step::Install => "Press Enter to install",
            }),
            Work::Running { set_up, .. } => Some(match set_up.step {
                Step::SignIn => "Finish in your browser",
                Step::Install => "Installing",
            }),
        }
    }
}

fn cursor_row(session: &Session) -> String {
    let term = session.term.lock();
    let line = &term.grid()[term.grid().cursor.point.line];
    let text: String = (0..term.columns())
        .map(|column| line[Column(column)].c)
        .collect();
    text.trim().to_owned()
}
