use super::{
    app_picker::{AppCatalog, AppPicker},
    *,
};
use crate::catalog::wheel::{WheelApp, WheelScene};
use crate::main_style;
use gpui_kit::{
    App, Div, WeakEntity,
    component::{WindowExt, input::InputEvent},
    px,
};
use lesportal_ui::{design, zh};

pub(super) struct SceneForm {
    owner: WeakEntity<LibraryWindow>,
    original: Option<WheelScene>,
    picker: AppPicker,
    name: Entity<InputState>,
    saving: bool,
    error: Option<String>,
}

impl LibraryWindow {
    pub(super) fn open_scene_form(
        &mut self,
        edit: bool,
        at: gpui_kit::Point<gpui_kit::Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.state.writable || self.state.activity.closing || w.has_active_dialog(cx) {
            return;
        }
        let original = if edit {
            let Some(scene) = self
                .state
                .wheel
                .scene(&self.preview_scope)
                .filter(|s| !s.is_builtin())
            else {
                return;
            };
            Some(scene.clone())
        } else {
            None
        };
        let owner = cx.weak_entity();
        let known = self
            .state
            .wheel
            .scenes
            .iter()
            .flat_map(|s| s.apps.iter().cloned());
        let form = cx.new(|cx| SceneForm::new(owner, original, known, w, cx));
        self.scene_form = Some(form.downgrade());
        modal::open_editor(
            form,
            if edit {
                zh!("host.wheelScene.edit")
            } else {
                zh!("host.wheelScene.add")
            },
            px(470.),
            at,
            SceneForm::footer,
            w,
            cx,
        );
    }

    pub(super) fn finish_scene_form(
        &mut self,
        error: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self
            .scene_form
            .as_ref()
            .and_then(WeakEntity::upgrade)
            .filter(|form| form.read(cx).saving)
        else {
            // Deleting a scene has no editor. Keep edit errors in the dialog only.
            if self.page == ShellPage::Wheel && error.is_some() {
                self.local_error = error;
            }
            return;
        };
        if let Some(error) = error {
            form.update(cx, |form, cx| {
                form.saving = false;
                form.error = Some(error);
                cx.notify();
            });
        } else {
            self.scene_form = None;
            modal::close(form.entity_id(), w, cx);
        }
    }
}

impl modal::Editor for SceneForm {
    fn dirty(&self, cx: &App) -> bool {
        let original = self.original.as_ref();
        let name = original
            .and_then(|s| s.manual_name.as_deref())
            .unwrap_or_default();
        let apps = original.map(|s| s.apps.as_slice()).unwrap_or_default();
        self.name.read(cx).value().trim() != name || self.picker.selected != apps
    }

    fn saving(&self) -> bool {
        self.saving
    }
}

impl SceneForm {
    fn new(
        owner: WeakEntity<LibraryWindow>,
        original: Option<WheelScene>,
        known: impl Iterator<Item = WheelApp>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder(zh!("host.wheelScene.namePlaceholder"))
                .default_value(
                    original
                        .as_ref()
                        .and_then(|s| s.manual_name.clone())
                        .unwrap_or_default(),
                )
        });
        cx.subscribe_in(&name, w, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let catalog = AppCatalog::load(known, w, cx);
        let selected = original
            .as_ref()
            .map(|s| s.apps.clone())
            .unwrap_or_default();
        Self {
            owner,
            picker: AppPicker::new(catalog, selected, w, cx),
            original,
            name,
            saving: false,
            error: None,
        }
    }

    fn toggle(&mut self, app: &WheelApp, checked: bool, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.picker.toggle(app, checked, cx);
        self.error = None;
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || modal::closing(cx.entity_id(), cx) {
            return;
        }
        if self.picker.selected.is_empty() {
            self.error = Some(zh!("host.wheelScene.required").into());
            cx.notify();
            return;
        }
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let mut layout = (*owner.read(cx).state.wheel).clone();
        let raw_name = self.name.read(cx).value();
        let manual_name = (!raw_name.trim().is_empty()).then(|| raw_name.trim().to_owned());
        let scene = if let Some(original) = &self.original {
            if layout.scene(&original.id) != Some(original) {
                self.error = Some(zh!("host.wheelScene.changed").into());
                cx.notify();
                return;
            }
            WheelScene {
                apps: self.picker.selected.clone(),
                manual_name,
                ..original.clone()
            }
        } else {
            WheelScene::new(self.picker.selected.clone(), manual_name)
        };
        let id = scene.id.clone();
        if let Err(reason) = layout.upsert_scene(scene) {
            crate::platform_log::record("wheel_scene_invalid", None, None);
            self.error = Some(crate::library::public_error("wheel_command", &reason));
            cx.notify();
            return;
        }
        self.error = None;
        self.saving = true;
        cx.notify();
        // The command may fail synchronously and deliver its error back to this form.
        window.defer(cx, move |w, cx| {
            owner.update(cx, |main, cx| main.persist_scene_layout(layout, id, w, cx));
        });
    }

    fn footer(form: &Entity<Self>, cx: &App) -> Div {
        let saving = form.read(cx).saving;
        let cancel = form.clone();
        let save = form.clone();
        design::actions()
            .justify_end()
            .child(
                main_style::button("cancel-wheel-scene")
                    .outline()
                    .label(zh!("library.cancel"))
                    .disabled(saving)
                    .on_click(move |_, w, cx| {
                        if !cancel.read(cx).saving {
                            modal::close(cancel.entity_id(), w, cx);
                        }
                    }),
            )
            .child(
                main_style::button("save-wheel-scene")
                    .primary()
                    .label(zh!("host.wheelScene.save"))
                    .disabled(saving)
                    .on_click(move |_, w, cx| save.update(cx, |v, cx| v.save(w, cx))),
            )
    }
}

impl Render for SceneForm {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let automatic = self.name.read(cx).value().trim().is_empty();
        let auto_name = self.picker.selected.first().filter(|_| automatic);
        let scale = lesportal_ui::system_text_scale();
        design::field()
            .w_full()
            .map(|text| design::body(text, scale))
            .child(design::body(Label::new(zh!("host.wheelScene.apps")), scale))
            .when_some(self.error.clone(), |d, message| {
                d.child(design::error(message, scale, cx))
            })
            .child(self.picker.render(self.saving, None, w, cx, Self::toggle))
            .child(
                design::body(Label::new(zh!("host.wheelScene.name")), scale).mt(design::FIELD_GAP),
            )
            .child(
                main_style::input(&self.name)
                    .aria_label(zh!("host.wheelScene.name"))
                    .disabled(self.saving),
            )
            .when_some(auto_name, |d, app| {
                d.child(design::muted(
                    format!(zh!("host.wheelScene.currentName"), app.name),
                    scale,
                    cx,
                ))
            })
    }
}
