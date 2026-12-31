use super::*;
use gpui_kit::{App, Point, WeakEntity, component::WindowExt};

struct AddForm {
    owner: WeakEntity<LibraryWindow>,
    picker: AppPicker,
    existing: Rules,
    blocked: BlockedEntries,
    pending: Option<u64>,
    error: Option<String>,
}

impl LibraryWindow {
    pub(super) fn add_blacklist_apps(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.blacklist_editable() || window.has_active_dialog(cx) {
            return;
        }
        let Some(page) = self.app_blacklist.as_ref() else {
            return;
        };
        self.forms.open_blacklist();
        let owner = cx.entity();
        let existing = self.state.activity.desktop.app_blacklist.clone();
        let form = cx.new(|cx: &mut Context<AddForm>| {
            cx.observe_in(&owner, window, AddForm::settle).detach();
            cx.observe(&page.catalog, |_, _, cx| cx.notify()).detach();
            AddForm {
                owner: owner.downgrade(),
                picker: AppPicker::new(page.catalog.clone(), Vec::new(), window, cx),
                existing,
                blocked: BlockedEntries::ALL,
                pending: None,
                error: None,
            }
        });
        modal::open_editor(
            form,
            zh!("host.blacklist.add"),
            px(500.),
            at,
            AddForm::footer,
            window,
            cx,
        );
    }
}

impl modal::Editor for AddForm {
    fn dirty(&self, _: &App) -> bool {
        !self.picker.selected.is_empty() || self.blocked != BlockedEntries::ALL
    }

    fn saving(&self) -> bool {
        self.pending.is_some()
    }
}

impl AddForm {
    fn toggle(&mut self, app: &WheelApp, checked: bool, cx: &mut Context<Self>) {
        if self.pending.is_none() && !self.existing.contains_key(&app.exe) {
            self.picker.toggle(app, checked, cx);
            self.error = None;
            cx.notify();
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.pending.is_some() || modal::closing(cx.entity_id(), cx) {
            return;
        }
        if self.picker.selected.is_empty() {
            self.error = Some(zh!("host.blacklist.required").into());
            cx.notify();
            return;
        }
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        self.error = None;
        let dialog = cx.weak_entity();
        owner.update(cx, |view, cx| {
            if !view.blacklist_editable() {
                self.error = Some(zh!("platform.busy").into());
                return;
            }
            let mut additions = Rules::new();
            for app in &self.picker.selected {
                let name = app.name.trim();
                additions.entry(app.exe.clone()).or_insert_with(|| AppRule {
                    name: if name.is_empty() || name.chars().any(char::is_control) {
                        app.exe.clone()
                    } else {
                        name.to_owned()
                    },
                    blocked: self.blocked,
                });
            }
            let command =
                Command::Activity(ActivityCommand::Blacklist(BlacklistChange::Add(additions)));
            match view.send_dialog(command, dialog, cx) {
                Ok(id) => self.pending = Some(id),
                Err(message) => self.error = Some(message),
            }
        });
        cx.notify();
    }

    fn settle(
        &mut self,
        owner: Entity<LibraryWindow>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = owner.read(cx);
        let Some(result) = self.pending.and_then(|id| view.form_result(id)) else {
            return;
        };
        self.pending = None;
        if let Err(message) = result {
            self.error = Some(message);
            cx.notify();
        } else {
            owner.update(cx, |view, cx| {
                if let Some(page) = &mut view.app_blacklist {
                    page.reset(window, cx);
                }
            });
            modal::close(cx.entity_id(), window, cx);
        }
    }

    fn footer(form: &Entity<Self>, cx: &App) -> Div {
        let pending = form.read(cx).pending.is_some();
        let cancel = form.clone();
        let save = form.clone();
        design::actions()
            .justify_end()
            .child(
                main_style::button("cancel-blacklist")
                    .outline()
                    .label(zh!("library.cancel"))
                    .disabled(pending)
                    .on_click(move |_, w, cx| {
                        if cancel.read(cx).pending.is_none() {
                            modal::close(cancel.entity_id(), w, cx);
                        }
                    }),
            )
            .child(
                main_style::button("save-blacklist")
                    .primary()
                    .label(zh!("host.blacklist.confirm"))
                    .disabled(pending)
                    .on_click(move |_, _, cx| save.update(cx, |view, cx| view.submit(cx))),
            )
    }
}

impl Render for AddForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scale = lesportal_ui::system_text_scale();
        let disabled = self.pending.is_some();
        design::field()
            .w_full()
            .map(|text| design::body(text, scale))
            .child(design::muted(zh!("host.blacklist.match"), scale, cx))
            .child(
                self.picker
                    .render(disabled, Some(&self.existing), window, cx, Self::toggle),
            )
            .child(
                design::form_row()
                    .flex_wrap()
                    .mt(design::FIELD_GAP)
                    .child(design::section_title(zh!("host.blacklist.options"), scale))
                    .child(design::muted(
                        format!(zh!("host.blacklist.chosen"), self.picker.selected.len()),
                        scale,
                        cx,
                    )),
            )
            .child(choices(
                "",
                self.blocked,
                None,
                |_| disabled,
                scale,
                cx,
                |v, field, checked, cx| {
                    if v.pending.is_none() {
                        *v.blocked.field_mut(field) = checked;
                        if !v.picker.selected.is_empty() {
                            v.error = None;
                        }
                        cx.notify();
                    }
                },
            ))
            .when(self.blocked == BlockedEntries::default(), |row| {
                row.child(design::muted(zh!("host.blacklist.pausedHint"), scale, cx))
            })
            .children(design::save_feedback(
                disabled,
                self.error.as_deref(),
                scale,
                cx,
            ))
    }
}
