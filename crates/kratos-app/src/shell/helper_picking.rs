use gpui::{AppContext as _, Context, Entity, Window};
use kratos_api_client::ClientError;
use kratos_protocol::{HelperKind, HelperModel, HelperModels, SetHelperModel};

use super::Shell;
use crate::{
    helper_models::{HelperSettings, SavedModels, picked},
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
        saved: SavedModels::Unavailable,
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
            Ok(models) => self.settings.helpers.saved = SavedModels::Loaded(models),
            Err(error) => self.settings.helpers.saved.fail(&error.to_string()),
        }
    }

    pub(super) fn save_helper_model(
        &mut self,
        kind: HelperKind,
        model: HelperModel,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.engine.connected().cloned() else {
            return;
        };
        let before = self.settings.helpers.saved.clone();
        self.settings.helpers.saved.expect(kind, &model);
        let request = SetHelperModel { kind, model };
        cx.spawn(async move |shell, cx| {
            let models = cx
                .background_spawn(async move { engine.set_helper_model(&request) })
                .await;
            shell
                .update(cx, |shell, cx| {
                    if models.is_err() {
                        shell.settings.helpers.saved = before;
                    }
                    shell.show_helper_models(models);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }
}
