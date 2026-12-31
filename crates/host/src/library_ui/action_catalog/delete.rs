use super::super::plugin_actions::TargetField;
use super::*;
use crate::library::ConfigDeletion;
use gpui_kit::{App, component::WindowExt};

struct DeleteConfig {
    owner: Entity<LibraryWindow>,
    deletion: ConfigDeletion,
    source: String,
    keys: Vec<String>,
    slots: usize,
    wheel_revision: i64,
    expired: bool,
    show_changed: bool,
}

impl LibraryWindow {
    fn can_delete_config(&self, deletion: &ConfigDeletion) -> bool {
        let target = &deletion.target;
        self.page == ShellPage::Catalog
            && self.catalog.current.as_ref() == Some(target)
            && !self.exit_requested
            && self.pending.is_none()
            && !self.target_edits.saving_target(target)
            && self.state.packages.iter().any(|p| {
                p.manifest.plugin_id == target.plugin
                    && !self.target_edit_blocked(Some(p))
                    && deletion.matches(p)
            })
    }

    pub(super) fn catalog_delete_config(
        &self,
        row: &Entry,
        package: &InstalledPackage,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        // Existing configurations can still be removed after a change to the
        // action's input schema, including when the form is no longer offered.
        let deletion = ConfigDeletion::new(package, &row.target)?;
        let source = format!("{} · {}", row.plugin, row.source);
        let button = main_style::button("catalog-delete-config")
            .ghost()
            .icon(lesportal_ui::kit_icon(gpui_kit::assets::IconName::Trash))
            .label(zh!("host.catalog.deleteConfig"))
            .disabled(!self.can_delete_config(&deletion))
            .on_click(cx.listener(move |view, event, window, cx| {
                if window.has_active_dialog(cx)
                    || !window.is_window_active()
                    || !view.can_delete_config(&deletion)
                {
                    return;
                }
                let owner = cx.entity();
                let form = cx.new(|cx: &mut Context<DeleteConfig>| {
                    cx.observe(&owner, |form, owner, cx| {
                        if !form.current(owner.read(cx)) {
                            form.expired = true;
                        }
                        cx.notify();
                    })
                    .detach();
                    DeleteConfig {
                        owner,
                        deletion: deletion.clone(),
                        source: source.clone(),
                        keys: DeleteConfig::keys(view, &deletion),
                        slots: view
                            .state
                            .wheel
                            .slots
                            .values()
                            .flat_map(|slots| slots.values().flatten())
                            .filter(|binding| binding.target == deletion.target)
                            .count(),
                        wheel_revision: view.state.wheel.revision,
                        expired: false,
                        show_changed: false,
                    }
                });
                modal::open_confirm(
                    form,
                    zh!("host.catalog.deleteTitle"),
                    px(500.),
                    modal::origin(event),
                    DeleteConfig::footer,
                    |_, _, _| true,
                    window,
                    cx,
                );
            }));
        Some(
            design::field()
                .child(design::actions().child(button))
                .when_some(
                    self.target_edit_error(&row.target, TargetField::DeleteConfig),
                    |group, reason| {
                        group.child(design::error(
                            reason.to_owned(),
                            self.manager.text_scale,
                            cx,
                        ))
                    },
                ),
        )
    }
}

impl DeleteConfig {
    fn keys(view: &LibraryWindow, deletion: &ConfigDeletion) -> Vec<String> {
        let mut keys: Vec<_> = view
            .state
            .activity
            .bindings
            .iter()
            .filter(|binding| deletion.removes_binding(binding))
            .map(|binding| binding.key.clone())
            .collect();
        keys.sort_unstable();
        keys
    }

    fn current(&self, view: &LibraryWindow) -> bool {
        !self.expired
            && view.can_delete_config(&self.deletion)
            && self.wheel_revision == view.state.wheel.revision
            && self.keys == Self::keys(view, &self.deletion)
    }

    fn footer(form: &Entity<Self>, cx: &App) -> Div {
        let state = form.read(cx);
        let id = form.entity_id();
        let confirm = form.clone();
        design::actions()
            .justify_end()
            .child(
                main_style::button("cancel-config-delete")
                    .outline()
                    .label(zh!("library.cancel"))
                    .on_click(move |_, window, cx| {
                        modal::close(id, window, cx);
                    }),
            )
            .child(
                main_style::button("confirm-config-delete")
                    .danger()
                    .label(zh!("host.catalog.deleteConfig"))
                    .disabled(!state.current(state.owner.read(cx)))
                    .on_click(move |_, window, cx| {
                        let state = confirm.read(cx);
                        if !state.current(state.owner.read(cx)) {
                            return;
                        }
                        let owner = state.owner.clone();
                        let deletion = state.deletion.clone();
                        let wheel_revision = state.wheel_revision;
                        let keys = state.keys.clone();
                        if !modal::close(id, window, cx) {
                            return;
                        }
                        owner.update(cx, |view, cx| {
                            view.save_target_edit(
                                deletion.target.clone(),
                                TargetField::DeleteConfig,
                                |reply| PanelCommand::DeleteConfig {
                                    deletion,
                                    wheel_revision,
                                    keys,
                                    reply: Some(reply),
                                },
                                cx,
                            );
                            cx.notify();
                        });
                    }),
            )
    }
}

impl Render for DeleteConfig {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let owner = self.owner.read(cx);
        if !modal::closing(cx.entity_id(), cx) {
            self.show_changed = !self.current(owner);
        }
        let scale = owner.manager.text_scale;
        design::group()
            .child(
                design::compact_field()
                    .child(
                        design::section_title(self.deletion.name.clone(), scale)
                            .whitespace_normal(),
                    )
                    .child(design::muted(self.source.clone(), scale, cx)),
            )
            .when(!self.keys.is_empty(), |body| {
                body.child(
                    design::body(
                        Label::new(format!(
                            zh!("host.catalog.deleteKeys"),
                            keys = self.keys.join("、")
                        )),
                        scale,
                    )
                    .whitespace_normal(),
                )
            })
            .when(self.slots > 0, |body| {
                body.child(
                    design::body(
                        Label::new(format!(zh!("host.catalog.deleteSlots"), count = self.slots)),
                        scale,
                    )
                    .whitespace_normal(),
                )
            })
            .child(design::feedback_row(
                design::FeedbackTone::Warning,
                zh!("host.catalog.deleteScope"),
                scale,
                cx,
            ))
            .when(self.show_changed, |body| {
                body.child(design::error(zh!("host.catalog.deleteChanged"), scale, cx))
            })
    }
}
