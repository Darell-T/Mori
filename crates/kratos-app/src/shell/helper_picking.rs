use gpui::{AppContext as _, Context, Entity, Window};
use kratos_api_client::ClientError;
use kratos_protocol::{HelperKind, HelperModel, HelperModels, SetHelperModel};

use super::Shell;
use crate::{
    helper_models::{HelperSettings, picked},
    kept::Kept,
    picker::{Choice, ModelPicker, PickerEvent},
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

impl Shell {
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
            PickerEvent::SavedModelsChanged => {
                let favorites = picker.read(cx).favorites.clone();
                self.picker
                    .update(cx, |picker, _| picker.favorites = favorites);
                self.schedule_save(cx);
            }
            PickerEvent::Closed => {}
        }
        cx.notify();
    }

    pub(super) fn sync_helper_pickers(&self, cx: &mut Context<Self>) {
        let usual = (self.defaults.model, self.defaults.effort());
        let main = self.picker.read(cx);
        let (favorites, recent) = (main.favorites.clone(), main.recent.clone());
        let colors = self.appearance.effort_colors;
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
        let before = self.settings.helpers.models.clone();
        let request = SetHelperModel {
            kind,
            model: model.clone(),
        };
        let started = self.spawn_engine(
            cx,
            move |engine| engine.set_helper_model(&request),
            move |shell, models, cx| {
                if models.is_err() {
                    shell.settings.helpers.models = before;
                }
                shell.show_helper_models(models);
                cx.notify();
            },
        );
        if started
            && let Kept::Read(saved) | Kept::NotSaved { saved, .. } =
                &mut self.settings.helpers.models
        {
            *saved.of_mut(kind) = model;
        }
    }
}
