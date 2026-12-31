use super::*;
use gpui_kit::{App, Point, component::WindowExt};

struct DeleteScene {
    owner: Entity<LibraryWindow>,
    scene: WheelScene,
    revision: i64,
    overrides: usize,
    expired: bool,
}

impl LibraryWindow {
    fn can_remove_scene(&self, id: &str, revision: i64) -> bool {
        self.page == ShellPage::Wheel
            && !self.exit_requested
            && !self.wheel_overview.saving
            && self.state.writable
            && !self.state.activity.closing
            && self.preview_scope == id
            && self.state.wheel.revision == revision
            && self.state.wheel.scene(id).is_some_and(|s| !s.is_builtin())
    }

    pub(super) fn confirm_scene_removal(
        &mut self,
        at: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let revision = self.state.wheel.revision;
        if w.has_active_dialog(cx) || !self.can_remove_scene(&self.preview_scope, revision) {
            return;
        }
        let Some(scene) = self.state.wheel.scene(&self.preview_scope).cloned() else {
            return;
        };
        let overrides = self
            .state
            .wheel
            .slots
            .get(&scene.id)
            .map_or(0, |slots| slots.len());
        let owner = cx.entity();
        let form = cx.new(|cx: &mut Context<DeleteScene>| {
            cx.observe(&owner, |form, owner, cx| {
                if !form.expired
                    && !owner
                        .read(cx)
                        .can_remove_scene(&form.scene.id, form.revision)
                {
                    form.expired = true;
                    cx.notify();
                }
            })
            .detach();
            DeleteScene {
                owner,
                scene,
                revision,
                overrides,
                expired: false,
            }
        });
        modal::open_confirm(
            form,
            zh!("host.wheelScene.deleteTitle"),
            gpui_kit::px(460.),
            at,
            DeleteScene::footer,
            |_, _, _| true,
            w,
            cx,
        );
    }
}

impl DeleteScene {
    fn footer(form: &Entity<Self>, cx: &App) -> Div {
        let state = form.read(cx);
        let id = form.entity_id();
        let confirm = form.clone();
        design::actions()
            .justify_end()
            .child(
                main_style::button("wheel-delete-cancel")
                    .outline()
                    .label(zh!("library.cancel"))
                    .on_click(move |_, w, cx| {
                        modal::close(id, w, cx);
                    }),
            )
            .child(
                main_style::button("wheel-delete-confirm")
                    .danger()
                    .label(zh!("host.wheelScene.delete"))
                    .disabled(
                        state.expired
                            || !state
                                .owner
                                .read(cx)
                                .can_remove_scene(&state.scene.id, state.revision),
                    )
                    .on_click(move |_, w, cx| {
                        let dialog = confirm.read(cx);
                        if dialog.expired
                            || !dialog
                                .owner
                                .read(cx)
                                .can_remove_scene(&dialog.scene.id, dialog.revision)
                        {
                            return;
                        }
                        let owner = dialog.owner.clone();
                        if modal::close(id, w, cx) {
                            owner.update(cx, |v, cx| v.delete_selected_scene(w, cx));
                        }
                    }),
            )
    }
}

impl Render for DeleteScene {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scale = lesportal_ui::system_text_scale();
        design::group()
            .child(design::medium_body(
                Label::new(format!(
                    zh!("host.wheelScene.deleteApps"),
                    self.scene.name(),
                    self.scene.apps.len()
                ))
                .whitespace_normal(),
                scale,
            ))
            .child(
                design::compact_field().children(self.scene.apps.iter().map(|app| {
                    design::inline_row()
                        .child(
                            lesportal_ui::kit_icon(IconName::AppWindow)
                                .size_4()
                                .flex_shrink_0(),
                        )
                        .child(design::body(
                            Label::new(app.name.clone())
                                .min_w_0()
                                .flex_1()
                                .whitespace_normal(),
                            scale,
                        ))
                        .child(
                            design::muted(app.exe.clone(), scale, cx)
                                .min_w_0()
                                .flex_1()
                                .whitespace_normal(),
                        )
                })),
            )
            .when(self.overrides > 0, |body| {
                body.child(design::body(
                    Label::new(format!(zh!("host.wheelScene.deleteSlots"), self.overrides))
                        .whitespace_normal(),
                    scale,
                ))
            })
            .child(design::muted(zh!("host.wheelScene.deleteNote"), scale, cx).whitespace_normal())
            .when(self.expired, |body| {
                body.child(design::error(zh!("host.wheelScene.changed"), scale, cx))
            })
    }
}
