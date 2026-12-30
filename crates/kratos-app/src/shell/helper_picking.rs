use gpui::{AppContext as _, Context, Entity, Window};
use kratos_api_client::ClientError;
use kratos_protocol::{
    CodeWriter, HelperKind, HelperModel, HelperModels, SetCodeWriter, SetHelperModel,
};

use super::Shell;
use crate::{
    engine::Engine,
    helper_models::{HelperSettings, picked},
    kept::Kept,
    picker::{Chip, Choice, ModelPicker, PickerEvent},
};

pub(super) fn helper_settings(window: &mut Window, cx: &mut Context<Shell>) -> HelperSettings {
    let pickers = HelperKind::ALL.map(|kind| {
        let picker = cx.new(|cx| ModelPicker::new(window, cx));
        cx.subscribe(&picker, move |shell, picker, event, cx| {
            shell.hear_helper_picker(kind, &picker, *event, cx);
        })
        .detach();
        (kind, picker)
    });
    HelperSettings {
        models: Kept::NotRead,
        pickers,
    }
}

pub(super) fn helper_handoff(window: &mut Window, cx: &mut Context<Shell>) -> Entity<ModelPicker> {
    let picker = cx.new(|cx| ModelPicker::new(window, cx));
    cx.subscribe(&picker, |shell, picker, event, cx| {
        match *event {
            PickerEvent::Chose(choice) => shell.hand_helper_to(choice, cx),
            PickerEvent::SavedModelsChanged => shell.keep_favorites_of(&picker, cx),
            PickerEvent::Closed => {}
        }
        cx.notify();
    })
    .detach();
    picker
}

impl Shell {
    fn hand_helper_to(&mut self, choice: Choice, cx: &mut Context<Self>) {
        let Some(id) = self.helper_chat_on_screen().map(|chat| chat.id) else {
            return;
        };
        if let Some(chat) = self.thread_mut(id) {
            chat.defaults.choose(choice);
        }
        if matches!(choice, Choice::Model(_)) {
            self.continue_now(id, cx);
        }
    }

    fn keep_favorites_of(&mut self, picker: &Entity<ModelPicker>, cx: &mut Context<Self>) {
        let favorites = picker.read(cx).favorites.clone();
        self.picker
            .update(cx, |picker, _| picker.favorites = favorites);
        self.schedule_save(cx);
    }

    fn hear_helper_picker(
        &mut self,
        kind: HelperKind,
        picker: &Entity<ModelPicker>,
        event: PickerEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            PickerEvent::Chose(choice) => {
                let (model, effort) = picker.read(cx).current;
                let wanted = match choice {
                    Choice::Model(model) => (model, effort),
                    Choice::Effort(effort) => (model, effort),
                };
                if let Some(model) = picked(wanted) {
                    self.save_helper_model(kind, model, cx);
                }
            }
            PickerEvent::SavedModelsChanged => self.keep_favorites_of(picker, cx),
            PickerEvent::Closed => {}
        }
        cx.notify();
    }

    pub(super) fn sync_helper_pickers(&self, cx: &mut Context<Self>) {
        let usual = (self.defaults.model, self.defaults.effort());
        let main = self.picker.read(cx);
        let (favorites, recent) = (main.favorites.clone(), main.recent.clone());
        let colors = self.appearance.effort_colors;
        if let Some(chat) = self.helper_chat_on_screen() {
            let current = (chat.defaults.model, chat.defaults.effort());
            let used_up = vec![chat.in_charge().model.subscription];
            let (favorites, recent) = (favorites.clone(), recent.clone());
            self.helper_handoff.update(cx, |picker, _| {
                picker.chip = Chip::Says("Pick another builder");
                picker.current = current;
                picker.used_up = used_up;
                picker.colors = colors;
                picker.favorites = favorites;
                picker.recent = recent;
            });
        }
        self.settings
            .helpers
            .sync(usual, colors, (favorites, recent), cx);
    }

    pub(super) fn show_helper_models(&mut self, models: Result<HelperModels, ClientError>) {
        match models {
            Ok(models) => self.settings.helpers.models = Kept::Read(models),
            Err(error) => self.settings.helpers.models.fail(error.to_string().into()),
        }
    }

    pub(super) fn save_helper_model(
        &mut self,
        kind: HelperKind,
        model: HelperModel,
        cx: &mut Context<Self>,
    ) {
        let request = SetHelperModel {
            kind,
            model: model.clone(),
        };
        self.save_helper_models(
            cx,
            move |engine| engine.set_helper_model(&request),
            |saved| *saved.of_mut(kind) = model,
        );
    }

    pub(super) fn save_code_writer(&mut self, code_writer: CodeWriter, cx: &mut Context<Self>) {
        self.save_helper_models(
            cx,
            move |engine| engine.set_code_writer(&SetCodeWriter { code_writer }),
            |saved| saved.code_writer = code_writer,
        );
    }

    fn save_helper_models(
        &mut self,
        cx: &mut Context<Self>,
        ask: impl FnOnce(&Engine) -> Result<HelperModels, ClientError> + Send + 'static,
        change: impl FnOnce(&mut HelperModels),
    ) {
        let before = self.settings.helpers.models.clone();
        let started = self.spawn_engine(cx, ask, move |shell, models, cx| {
            if models.is_err() {
                shell.settings.helpers.models = before;
            }
            shell.show_helper_models(models);
            cx.notify();
        });
        if started
            && let Kept::Read(saved) | Kept::NotSaved { saved, .. } =
                &mut self.settings.helpers.models
        {
            change(saved);
        }
    }
}
