mod confirm;
mod connections;

use super::page_edits::Field;
use super::*;
use crate::catalog::ai::{AI_SERVICE, AiConnection, AiEdit, AiPluginIdentity};
use crate::library::{AiSettingsCommand, RuntimeCommand};
use crate::main_style;
use gpui_kit::{App, Div, Focusable, component::input::InputEvent};
use lesportal_protocol::AI_CAPABILITY;
use lesportal_ui::{design, zh};

#[derive(Clone, Copy)]
enum EditFocus {
    Name,
    Model,
    Key,
}

pub(super) struct AiEditor {
    original_name: String,
    original_endpoint: String,
    original_model: String,
    existing: Option<(String, i64)>,
    name: Entity<InputState>,
    endpoint: Entity<InputState>,
    model: Entity<InputState>,
    key: Entity<InputState>,
    has_key: bool,
    clear_key: bool,
    pub(super) saving: Option<u64>,
    invalid: Vec<(Entity<InputState>, &'static str)>,
    error: Option<String>,
}

impl AiEditor {
    fn dirty(&self, cx: &App) -> bool {
        let address = self.endpoint.read(cx).value();
        self.clear_key
            || !self.key.read(cx).value().is_empty()
            || self.name.read(cx).value().trim() != self.original_name
            || self.model.read(cx).value().trim() != self.original_model
            || (address.trim() != self.original_endpoint
                && crate::catalog::ai::endpoint(address.as_ref())
                    .ok()
                    .as_deref()
                    != Some(self.original_endpoint.as_str()))
    }

    fn clears_old_key(&self, cx: &App) -> bool {
        self.has_key
            && !self.clear_key
            && self.key.read(cx).value().is_empty()
            && crate::catalog::ai::endpoint(self.endpoint.read(cx).value().as_ref())
                .is_ok_and(|address| address != self.original_endpoint)
    }

    fn fields(&self) -> [(&'static str, &Entity<InputState>); 4] {
        [
            (zh!("host.ai.name"), &self.name),
            (zh!("host.ai.endpoint"), &self.endpoint),
            (zh!("host.ai.model"), &self.model),
            (zh!("host.ai.key"), &self.key),
        ]
    }
}

impl LibraryWindow {
    fn edit_ai(
        &mut self,
        profile: Option<&AiConnection>,
        deepseek: bool,
        focus: EditFocus,
        model: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ai_editor.is_some()
            || self.page != ShellPage::Ai
            || !self.state.writable
            || self.state.activity.closing
        {
            return;
        }
        let field = |text: &str, masked: bool, w: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut field = InputState::new(w, cx);
                field.set_masked(masked, w, cx);
                field.set_value(text.to_owned(), w, cx);
                field
            })
        };
        let (name, address, default_model) = if let Some(p) = profile {
            (p.name.as_str(), p.endpoint.as_str(), p.model.as_str())
        } else if deepseek {
            ("DeepSeek", "https://api.deepseek.com", "deepseek-flash")
        } else {
            ("", "", "")
        };
        let editor = AiEditor {
            original_name: name.to_owned(),
            original_endpoint: address.to_owned(),
            original_model: default_model.to_owned(),
            existing: profile.map(|c| (c.id.clone(), c.revision)),
            name: field(name, false, w, cx),
            endpoint: field(address, false, w, cx),
            model: field(model.unwrap_or(default_model), false, w, cx),
            key: field("", true, w, cx),
            has_key: profile.is_some_and(|c| c.has_key),
            clear_key: false,
            saving: None,
            invalid: Vec::new(),
            error: None,
        };
        for (_, input) in editor.fields() {
            cx.subscribe_in(input, w, |view, changed, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(editor) = view.ai_editor.as_mut()
                    && editor.saving.is_none()
                    && editor
                        .fields()
                        .into_iter()
                        .any(|(_, input)| input == changed)
                {
                    editor.invalid.retain(|(field, _)| field != changed);
                    editor.error = None;
                    cx.notify();
                }
            })
            .detach();
        }
        let field = match focus {
            EditFocus::Name => &editor.name,
            EditFocus::Model => &editor.model,
            EditFocus::Key => &editor.key,
        };
        field.focus_handle(cx).focus(w, cx);
        self.ai_editor = Some(editor);
        cx.notify();
    }

    fn edit_ai_by_id(
        &mut self,
        id: &str,
        model: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = self
            .state
            .ai
            .connections
            .iter()
            .find(|p| p.id == id)
            .cloned();
        if let Some(p) = p {
            self.edit_ai(Some(&p), false, EditFocus::Model, model, w, cx);
        }
    }

    fn save_ai(&mut self, cx: &mut Context<Self>) {
        if self.pending.is_some() || !self.state.writable || self.state.activity.closing {
            return;
        }
        let Some(e) = self.ai_editor.as_mut().filter(|e| e.saving.is_none()) else {
            return;
        };
        let edit = AiEdit {
            existing: e.existing.clone(),
            name: e.name.read(cx).value().to_string(),
            endpoint: e.endpoint.read(cx).value().to_string(),
            model: e.model.read(cx).value().to_string(),
            key: if e.clear_key {
                String::new()
            } else {
                e.key.read(cx).value().to_string()
            },
            clear_key: e.clear_key,
        };
        e.error = None;
        e.invalid.clear();
        for (field, valid, message) in [
            (&e.name, edit.valid_name(), zh!("host.ai.invalidName")),
            (
                &e.endpoint,
                edit.valid_endpoint(),
                zh!("host.ai.endpointInvalid"),
            ),
            (&e.model, edit.valid_model(), zh!("host.ai.invalidModel")),
            (&e.key, edit.valid_key(), zh!("host.ai.invalidKey")),
        ] {
            if !valid {
                e.invalid.push((field.clone(), message));
            }
        }
        if !e.invalid.is_empty() {
            cx.notify();
            return;
        }
        let sent = self.send_form(Command::AiSettings(AiSettingsCommand::Save(edit)), cx);
        if let Some(e) = self.ai_editor.as_mut() {
            match sent {
                Ok(id) => e.saving = Some(id),
                Err(message) => e.error = Some(message),
            }
            cx.notify();
        }
    }

    pub(super) fn settle_ai_editor(&mut self) {
        let Some(result) = self
            .ai_editor
            .as_ref()
            .and_then(|e| e.saving)
            .and_then(|id| self.form_result(id))
        else {
            return;
        };
        if let Err(message) = result {
            if let Some(e) = self.ai_editor.as_mut() {
                e.saving = None;
                e.error = Some(message);
            }
        } else if let Some((id, _)) = self.ai_editor.take().and_then(|e| e.existing) {
            // A saved connection has a new revision and no longer owns the previous probe.
            self.page_edits.clear_error(&Field::AiProbe(id));
        }
    }

    fn ai_form(&self, e: &AiEditor, cx: &mut Context<Self>) -> Div {
        let title = if e.existing.is_some() {
            zh!("host.ai.editConnection")
        } else {
            zh!("host.ai.newConnection")
        };
        let mut card = self.settings_card(cx).child(
            design::inline_row()
                .child(self.platform_title(title))
                .when(e.dirty(cx), |row| {
                    row.child(self.platform_hint(zh!("host.ai.dirty"), cx))
                }),
        );
        let saving = e.saving.is_some();
        for (label, field) in e.fields() {
            let error = e
                .invalid
                .iter()
                .find(|(input, _)| input == field)
                .map(|(_, message)| *message);
            card = card.child(
                design::field()
                    .child(
                        Label::new(label)
                            .id(label)
                            .map(|text| design::body(text, self.manager.text_scale)),
                    )
                    .child(
                        main_style::input(field)
                            .aria_label(label)
                            .disabled(saving || (e.clear_key && field == &e.key)),
                    )
                    .when_some(error, |d, message| {
                        d.child(design::error(message, self.manager.text_scale, cx))
                    }),
            );
        }
        if e.has_key {
            card = card
                .child(self.platform_hint(zh!("host.ai.keepKey"), cx))
                .when(e.clears_old_key(cx), |card| {
                    card.child(design::feedback_row(
                        design::FeedbackTone::Warning,
                        zh!("host.ai.keyWillClear"),
                        self.manager.text_scale,
                        cx,
                    ))
                })
                .child(
                    design::checkbox("ai-clear-key")
                        .label(zh!("host.ai.clearKey"))
                        .map(|check| design::auxiliary(check, self.manager.text_scale))
                        .checked(e.clear_key)
                        .disabled(saving)
                        .on_change(cx.listener(|v, on, _, cx| {
                            if let Some(e) = v.ai_editor.as_mut().filter(|e| e.saving.is_none()) {
                                e.clear_key = *on;
                                e.invalid.retain(|(input, _)| input != &e.key);
                                e.error = None;
                                cx.notify();
                            }
                        })),
                );
        }
        card.children(design::save_feedback(
            saving,
            e.error.as_deref(),
            self.manager.text_scale,
            cx,
        ))
        .child(
            design::actions()
                .justify_end()
                .child(
                    main_style::button("ai-cancel")
                        .outline()
                        .label(zh!("host.ai.cancel"))
                        .disabled(saving)
                        .on_click(cx.listener(|v, _, _, cx| {
                            if v.ai_editor.as_ref().is_some_and(|e| e.saving.is_none()) {
                                v.ai_editor = None;
                                cx.notify();
                            }
                        })),
                )
                .child(
                    main_style::button("ai-save")
                        .primary()
                        .label(zh!("host.ai.save"))
                        .disabled(
                            saving
                                || !self.state.writable
                                || self.pending.is_some()
                                || self.state.activity.closing,
                        )
                        .on_click(cx.listener(|v, _, _, cx| v.save_ai(cx))),
                ),
        )
    }

    pub(super) fn ai_cancel_button(&self, execution: &str, cx: &mut Context<Self>) -> Button {
        let execution = execution.to_owned();
        main_style::button(format!("ai-cancel-{execution}"))
            .outline()
            .label(zh!("host.ai.cancel"))
            .disabled(self.pending.is_some())
            .on_click(cx.listener(move |view, _, _, cx| {
                view.send(
                    Command::Runtime(RuntimeCommand::Cancel {
                        plugin: AI_SERVICE.into(),
                        execution: execution.clone(),
                    }),
                    cx,
                )
            }))
    }

    fn ai_probe_results(&self, p: &AiConnection, cx: &mut Context<Self>) -> Div {
        let mut box_ = design::field();
        let Some((execution, list, result)) = self.state.ai_probe.get(&p.id) else {
            return box_;
        };
        let result = match result {
            None => {
                let message = if *list {
                    zh!("host.ai.loadingModels")
                } else {
                    zh!("host.ai.verifying")
                };
                return box_.child(
                    design::actions()
                        .child(self.platform_hint(message, cx))
                        .child(self.ai_cancel_button(execution, cx)),
                );
            }
            Some(Err(error)) if error == "AI_CANCELLED" => {
                return box_.child(self.platform_hint(zh!("host.ai.cancelled"), cx));
            }
            Some(Err(error)) => {
                return box_.child(design::error(
                    crate::library::ai_error_hint(error),
                    self.manager.text_scale,
                    cx,
                ));
            }
            Some(Ok(_)) if !*list => {
                return box_.child(design::body(
                    Label::new(zh!("host.ai.verified")),
                    self.manager.text_scale,
                ));
            }
            Some(Ok(models)) if models.is_empty() => {
                return box_.child(self.platform_hint(zh!("host.ai.noModels"), cx));
            }
            Some(Ok(models)) => models,
        };
        const PAGE: usize = 12;
        let pages = result.len().div_ceil(PAGE);
        let page = self
            .ai_models_page
            .as_ref()
            .filter(|(id, _)| id == &p.id)
            .map_or(0, |v| v.1)
            .min(pages - 1);
        let mut choices = design::actions();
        for (n, model) in result.iter().enumerate().skip(page * PAGE).take(PAGE) {
            let id = p.id.clone();
            let model = model.clone();
            choices = choices.child(
                main_style::button((
                    gpui_kit::SharedString::from(format!("ai-model-{}", p.id)),
                    n,
                ))
                .outline()
                .max_w_full()
                .min_w_0()
                .tooltip(model.clone())
                .accessibility_label(model.clone())
                .h(lesportal_ui::CompactControlSize::new(self.manager.text_scale).face_height())
                .child(
                    design::auxiliary(div(), self.manager.text_scale)
                        .min_w_0()
                        .truncate()
                        .child(model.clone()),
                )
                .selected(model == p.model)
                .toggled(model == p.model)
                .on_click(
                    cx.listener(move |v, _, win, cx| v.edit_ai_by_id(&id, Some(&model), win, cx)),
                ),
            );
        }
        box_ = box_
            .child(design::body(
                Label::new(format!(zh!("host.ai.choices"), result.len())),
                self.manager.text_scale,
            ))
            .child(choices);
        if pages > 1 {
            let mut controls = design::actions();
            for (label, target) in [
                (zh!("host.ai.previous"), page.checked_sub(1)),
                (zh!("host.ai.next"), (page + 1 < pages).then_some(page + 1)),
            ] {
                let id = p.id.clone();
                controls = controls.child(
                    main_style::button(gpui_kit::SharedString::from(format!(
                        "ai-models-{label}-{id}"
                    )))
                    .outline()
                    .label(label)
                    .disabled(target.is_none())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if let Some(i) = target {
                            v.ai_models_page = Some((id.clone(), i));
                            cx.notify();
                        }
                    })),
                );
            }
            box_ = box_
                .child(controls.child(self.platform_hint(format!("{} / {pages}", page + 1), cx)));
        }
        box_
    }

    fn ai_switch(
        &self,
        id: &'static str,
        label: &'static str,
        description: &'static str,
        checked: bool,
        command: fn(bool) -> AiSettingsCommand,
        cx: &mut Context<Self>,
    ) -> Div {
        let field = Field::AiSwitch(id);
        let toggle = design::switch(id)
            .checked(checked)
            .disabled(
                !self.state.writable
                    || self.pending.is_some()
                    || self.state.activity.closing
                    || self.page_edits.saving(&field),
            )
            .on_change(cx.listener(move |view, checked: &bool, _, cx| {
                view.save_edit(
                    Field::AiSwitch(id),
                    Command::AiSettings(command(*checked)),
                    cx,
                );
            }));
        design::compact_field()
            .child(design::switch_row(
                id,
                label,
                description,
                toggle,
                self.manager.text_scale,
                cx,
            ))
            .children(self.edit_feedback(&field, cx))
    }

    pub(super) fn ai_background_hint(&self) -> &'static str {
        if self.state.ai.confirm {
            zh!("host.ai.backgroundBlocked")
        } else if !self.state.ai.enabled {
            zh!("host.ai.backgroundOff")
        } else {
            zh!("host.ai.backgroundHint")
        }
    }

    pub(super) fn ai_settings(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        if let Some(e) = &self.ai_editor {
            return self.ai_form(e, cx);
        }
        let status = self
            .settings_card(cx)
            .child(self.ai_switch(
                "ai-enabled",
                zh!("host.ai.title"),
                if self.state.ai.enabled {
                    zh!("host.ai.onHint")
                } else {
                    zh!("host.ai.offHint")
                },
                self.state.ai.enabled,
                AiSettingsCommand::Enabled,
                cx,
            ))
            .child(design::divided_group(cx).child(self.ai_switch(
                "ai-confirm",
                zh!("host.ai.confirm"),
                zh!("host.ai.confirmHint"),
                self.state.ai.confirm,
                AiSettingsCommand::Confirm,
                cx,
            )));
        let mut content = design::card_stack()
            .child(status)
            .child(self.ai_connections(window, cx));
        let mut background = self.settings_card(cx).map(design::inset_list);
        let mut count = 0;
        for (n, plugin) in self.state.packages.iter().enumerate().filter(|(_, p)| {
            p.manifest.roles.iter().any(|r| r == "backgroundServices")
                && p.manifest
                    .requested_permissions
                    .iter()
                    .any(|r| r == AI_CAPABILITY)
        }) {
            count += 1;
            let allowed = self.state.ai.background_allowed(plugin);
            let id = plugin.manifest.plugin_id.clone();
            let identity = AiPluginIdentity::from(plugin);
            let field = Field::AiBackground(id.clone());
            let disabled = !self.state.writable
                || self.pending.is_some()
                || self.state.activity.closing
                || self.page_edits.saving(&field)
                || (!allowed && !plugin.enabled);
            let name = super::activity::plugin_name(&self.state, &id);
            let grant = if self.state.ai.confirm {
                zh!("host.ai.grantedBlocked")
            } else if !self.state.ai.enabled {
                zh!("host.ai.grantedOff")
            } else {
                zh!("host.ai.authorized")
            };
            background = background
                .child(
                    design::check_surface(
                        ("ai-background", n),
                        allowed,
                        disabled,
                        design::CheckLayout::Standard,
                        cx,
                    )
                    .accessibility_label(if allowed {
                        format!("{name} · {grant}")
                    } else {
                        name.clone()
                    })
                    .child(
                        design::actions()
                            .flex_1()
                            .justify_between()
                            .child(
                                design::body(Label::new(name), self.manager.text_scale)
                                    .min_w_0()
                                    .whitespace_normal(),
                            )
                            .when(allowed, |row| row.child(self.platform_hint(grant, cx))),
                    )
                    .on_change(cx.listener(move |v, on, _, cx| {
                        v.save_edit(
                            Field::AiBackground(id.clone()),
                            Command::AiSettings(AiSettingsCommand::Background(
                                id.clone(),
                                identity.clone(),
                                *on,
                            )),
                            cx,
                        )
                    })),
                )
                .children(self.edit_feedback(&field, cx));
        }
        if count == 0 {
            background = background.child(
                self.platform_hint(zh!("host.ai.noBackground"), cx)
                    .px(design::LIST_INSET)
                    .py(design::LIST_INSET),
            );
        }
        content = content.child(
            design::field()
                .child(self.platform_title(zh!("host.ai.background")))
                .child(self.platform_hint(self.ai_background_hint(), cx))
                .child(background),
        );
        if let Some(failure) = &self.state.ai.recent_failure {
            content = content.child(
                self.detail_section(
                    "ai-diagnostics",
                    zh!("host.task.diagnostics"),
                    design::field()
                        .child(
                            Label::new(zh!("host.ai.lastFailure"))
                                .map(|text| design::body(text, self.manager.text_scale)),
                        )
                        .child(self.platform_hint(failure.clone(), cx)),
                    cx,
                ),
            );
        }
        content
    }
}
