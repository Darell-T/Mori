use gpui::{Context, Entity, Focusable as _, SharedString, Task, Window};
use gpui_base::input::TextareaState;

use super::Shell;
use crate::{
    composer::Microphone,
    dictation::{Event, dictated_suffix},
};

pub(super) enum Dictation {
    Idle,
    Listening {
        input: Entity<TextareaState>,
        preview: SharedString,
        _stop: async_channel::Sender<()>,
        _task: Task<()>,
    },
    Trouble(Entity<TextareaState>, &'static str),
}

impl Dictation {
    pub(super) fn input(&self) -> Option<&Entity<TextareaState>> {
        match self {
            Self::Idle => None,
            Self::Listening { input, .. } | Self::Trouble(input, _) => Some(input),
        }
    }

    pub(super) fn is_listening(&self) -> bool {
        matches!(self, Self::Listening { .. })
    }

    pub(super) fn edited(&mut self, input: &Entity<TextareaState>) {
        if matches!(self, Self::Trouble(target, _) if target == input) {
            *self = Self::Idle;
        }
    }
}

impl Shell {
    pub(super) fn stop_dictation_on_escape(
        &mut self,
        keystroke: &gpui::Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        if keystroke.key != "escape" || !self.dictation.is_listening() {
            return false;
        }
        self.dictation = Dictation::Idle;
        cx.stop_propagation();
        cx.notify();
        true
    }

    pub(super) fn microphone(
        &self,
        input: &Entity<TextareaState>,
        cx: &Context<Self>,
    ) -> Microphone {
        if !self.speech.available() {
            return Microphone::Hidden;
        }
        let target = input.clone();
        let toggle = Self::action(cx, move |shell, window, cx| {
            shell.toggle_dictation(&target, window, cx);
        });
        match &self.dictation {
            Dictation::Listening {
                input: target,
                preview,
                ..
            } if target == input => Microphone::Listening(toggle, preview.clone()),
            Dictation::Trouble(target, error) if target == input => {
                Microphone::Trouble(toggle, error)
            }
            _ => Microphone::Ready(toggle),
        }
    }

    pub(super) fn settle_dictation(&mut self, window: &Window, cx: &Context<Self>) {
        let Some(input) = self.dictation.input() else {
            return;
        };
        let visible = if input == &self.side_reply {
            self.shows_side_chat() || self.helper_chat_on_screen().is_some()
        } else {
            input == self.active_input() && !self.is_chat_covered(window)
        };
        if !visible || !input.focus_handle(cx).is_focused(window) {
            self.dictation = Dictation::Idle;
        }
    }

    fn toggle_dictation(
        &mut self,
        input: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stopping = self.dictation.is_listening() && self.dictation.input() == Some(input);
        self.dictation = Dictation::Idle;
        if stopping {
            return;
        }
        crate::text_box::type_in(input, window, cx);
        let (events, stop) = self.speech.start();
        let task = cx.spawn_in(window, async move |shell, cx| {
            loop {
                let event = events.recv().await.unwrap_or(Event::Stopped);
                let listening = shell.update_in(cx, |shell, window, cx| {
                    shell.settle_dictation(window, cx);
                    shell.hear_dictation(event, window, cx);
                    cx.notify();
                    shell.dictation.is_listening()
                });
                if !matches!(listening, Ok(true)) {
                    break;
                }
            }
        });
        self.dictation = Dictation::Listening {
            input: input.clone(),
            preview: "Starting…".into(),
            _stop: stop,
            _task: task,
        };
    }

    fn hear_dictation(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        let Dictation::Listening { input, preview, .. } = &mut self.dictation else {
            return;
        };
        match event {
            Event::Listening => *preview = "Listening…".into(),
            Event::Interim(text) => *preview = text.into(),
            Event::Final(text) => {
                *preview = "Listening…".into();
                input.update(cx, |state, cx| {
                    let draft = state.value();
                    let suffix = dictated_suffix(&draft, &text);
                    if !suffix.is_empty() {
                        let end = draft.len();
                        state.set_selected_range(end..end, cx);
                        state.insert(suffix, window, cx);
                    }
                });
            }
            Event::Stopped => self.dictation = Dictation::Idle,
            Event::Failed(message) => self.dictation = Dictation::Trouble(input.clone(), message),
        }
    }
}
