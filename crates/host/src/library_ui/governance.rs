use super::*;
use crate::library::GovernanceCommand;
use crate::main_style;
use gpui_kit::{App, Focusable, component::input::InputEvent};
use lesportal_ui::{design, zh};

fn setting_hint(kind: &str, secret: bool) -> Option<String> {
    match kind {
        "array" => Some(format!(
            zh!("host.governance.structuredInput"),
            zh!("host.governance.array")
        )),
        "object" => Some(format!(
            zh!("host.governance.structuredInput"),
            zh!("host.governance.object")
        )),
        "number" => Some(zh!("host.governance.numberInput").to_owned()),
        "integer" => Some(zh!("host.governance.intInput").to_owned()),
        "boolean" => Some(zh!("host.governance.boolInput").to_owned()),
        _ if secret => Some(zh!("host.governance.secretInput").to_owned()),
        _ => None,
    }
}

pub(super) struct SettingEditor {
    plugin: String,
    hash: String,
    source: String,
    key: String,
    input: Entity<InputState>,
    pub(super) saving: Option<u64>,
    error: Option<String>,
}

impl SettingEditor {
    fn matches(&self, package: &InstalledPackage) -> bool {
        package.manifest.plugin_id == self.plugin
            && package.content_hash == self.hash
            && package.source == self.source
    }

    fn command(&self, package: Option<&InstalledPackage>, cx: &App) -> Result<Command, String> {
        let field = package
            .filter(|p| self.matches(p))
            .and_then(|p| p.manifest.settings.iter().find(|f| f.key == self.key))
            .ok_or_else(|| {
                crate::platform_log::record("plugin_setting_changed", None, None);
                lesportal_ui::zh!("host.governance.changedSetting").to_owned()
            })?;
        let text = self.input.read(cx).value();
        let value = if field.schema.type_name() == "string" {
            Value::String(text.to_string())
        } else {
            serde_json::from_str::<Value>(&text).map_err(|_| {
                crate::platform_log::record("plugin_setting_type", None, None);
                setting_hint(field.schema.type_name(), false)
                    .unwrap_or_else(|| zh!("host.governance.invalidType").to_owned())
            })?
        };
        field.schema.validate(&value).map_err(|reason| {
            crate::platform_log::record("plugin_setting_invalid", None, None);
            let reason = reason.to_string();
            crate::library::public_error("field_validation", reason.trim_start_matches("$："))
        })?;
        Ok(Command::Governance(GovernanceCommand::SaveSetting {
            plugin: self.plugin.clone(),
            hash: self.hash.clone(),
            source: self.source.clone(),
            key: self.key.clone(),
            value,
        }))
    }
}

impl LibraryWindow {
    pub(super) fn governance_fields(&self, p: &InstalledPackage) -> gpui_kit::Div {
        let m = &p.manifest;
        let mut panel = design::field();
        for line in self.state.dependency_details(m) {
            panel = panel.child(
                design::auxiliary(Label::new(line), self.manager.text_scale).whitespace_normal(),
            );
        }
        for capability in &m.capabilities {
            panel = panel.child(
                design::auxiliary(
                    Label::new(format!(
                        lesportal_ui::zh!("host.governance.capability"),
                        capability.capability_id, capability.version, capability.action_id
                    )),
                    self.manager.text_scale,
                )
                .whitespace_normal(),
            );
        }
        panel
    }

    pub(super) fn plugin_setting_fields(
        &self,
        p: &InstalledPackage,
        read_only: bool,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let m = &p.manifest;
        let scale = self.manager.text_scale;
        let mut panel = design::field().child(design::card_title(
            Label::new(lesportal_ui::zh!("library.settings")),
            scale,
        ));
        for line in &p.unavailable_settings {
            panel = panel.child(design::feedback_row(
                design::FeedbackTone::Warning,
                line.clone(),
                scale,
                cx,
            ));
        }
        let mut fields = div().flex().flex_col().min_w_0();
        for (n, f) in m.settings.iter().enumerate() {
            let secret = f.schema.has_sensitive_fields();
            let label = if secret {
                if p.saved_secrets.contains(&f.key) {
                    lesportal_ui::zh!("host.governance.secretStored").into()
                } else {
                    lesportal_ui::zh!("host.governance.unset").into()
                }
            } else {
                p.settings
                    .get(&f.key)
                    .map(|v| {
                        v.as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| v.to_string())
                    })
                    .unwrap_or_else(|| lesportal_ui::zh!("host.governance.unset").into())
            };
            let id = m.plugin_id.clone();
            let hash = p.content_hash.clone();
            let source = p.source.clone();
            let key = f.key.clone();
            let kind = f.schema.type_name();
            let field = design::field()
                .min_h(main_style::ROW_MIN_HEIGHT)
                .justify_center()
                .py(design::ROW_PADDING_Y)
                .when(n != 0, |d| {
                    d.border_t(design::HAIRLINE.pixels())
                        .border_color(cx.theme().border)
                });
            if kind == "boolean" && !secret {
                fields = fields.child(
                    field
                        .child(
                            design::form_row()
                                .child(
                                    design::medium_body(Label::new(f.title.clone()), scale)
                                        .whitespace_normal()
                                        .min_w_0()
                                        .flex_1(),
                                )
                                .child(
                                    design::switch(("plugin-setting-bool", n))
                                        .accessibility_label(f.title.clone())
                                        .tab_stop(true)
                                        .checked(
                                            p.settings.get(&key).and_then(Value::as_bool)
                                                == Some(true),
                                        )
                                        .disabled(
                                            read_only
                                                || self.pending.is_some()
                                                || self.state.activity.closing,
                                        )
                                        .on_change(cx.listener(move |v, checked: &bool, _, cx| {
                                            let _ = v.send_form(
                                                Command::Governance(
                                                    GovernanceCommand::SaveSetting {
                                                        plugin: id.clone(),
                                                        hash: hash.clone(),
                                                        source: source.clone(),
                                                        key: key.clone(),
                                                        value: Value::Bool(*checked),
                                                    },
                                                ),
                                                cx,
                                            );
                                        })),
                                ),
                        )
                        .children(self.setting_feedback(p, &f.key, cx)),
                );
                continue;
            }
            let description = design::compact_field()
                .child(design::medium_body(Label::new(f.title.clone()), scale).whitespace_normal())
                .child(design::muted(label.clone(), scale, cx));
            if let Some(editor) = self
                .setting_editor
                .as_ref()
                .filter(|e| e.matches(p) && e.key == key)
            {
                let saving = editor.saving.is_some();
                let row = field
                    .child(description)
                    .child(
                        main_style::input(&editor.input)
                            .aria_label(f.title.clone())
                            .disabled(read_only || saving),
                    )
                    .children(design::save_feedback(
                        saving,
                        editor.error.as_deref(),
                        scale,
                        cx,
                    ))
                    .child(
                        design::actions()
                            .justify_end()
                            .child(
                                main_style::button(("plugin-setting-save", n))
                                    .primary()
                                    .label(lesportal_ui::zh!("host.governance.save"))
                                    .disabled(
                                        read_only
                                            || saving
                                            || self.pending.is_some()
                                            || self.state.activity.closing,
                                    )
                                    .on_click(cx.listener(|v, _, _, cx| v.submit_setting(cx))),
                            )
                            .child(
                                main_style::button(("plugin-setting-cancel", n))
                                    .outline()
                                    .label(lesportal_ui::zh!("library.cancel"))
                                    .disabled(saving)
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        if v.setting_editor
                                            .as_ref()
                                            .is_some_and(|e| e.saving.is_none())
                                        {
                                            v.setting_editor = None;
                                            cx.notify();
                                        }
                                    })),
                            ),
                    );
                fields = fields.child(row);
            } else {
                let initial = if secret || !p.settings.contains_key(&key) {
                    String::new()
                } else {
                    label
                };
                let edit = if secret {
                    zh!("host.governance.newValue")
                } else {
                    zh!("host.governance.edit")
                };
                let row = design::form_row()
                    .flex_wrap()
                    .child(
                        description
                            .flex_1()
                            .min_w(gpui_kit::px(148.) * scale)
                            .max_w_full(),
                    )
                    .child(
                        main_style::button(("plugin-setting-edit", n))
                            .accessibility_label(format!("{} · {edit}", f.title))
                            .outline()
                            .label(edit)
                            .disabled(read_only || self.setting_editor.is_some())
                            .on_click(cx.listener(move |v, _, w, cx| {
                                if v.setting_editor.is_some() {
                                    return;
                                }
                                v.clear_setting_feedback(&id, &key);
                                let input = cx.new(|cx| {
                                    let mut state = InputState::new(w, cx);
                                    if let Some(hint) = setting_hint(kind, secret) {
                                        state = state.placeholder(hint);
                                    }
                                    state.set_masked(secret, w, cx);
                                    state.set_value(initial.clone(), w, cx);
                                    state
                                });
                                cx.subscribe_in(
                                    &input,
                                    w,
                                    |v, input, event: &InputEvent, _, cx| {
                                        if matches!(event, InputEvent::Change)
                                            && let Some(editor) = v.setting_editor.as_mut()
                                            && &editor.input == input
                                            && editor.saving.is_none()
                                            && editor.error.take().is_some()
                                        {
                                            cx.notify();
                                        }
                                    },
                                )
                                .detach();
                                input.focus_handle(cx).focus(w, cx);
                                v.setting_editor = Some(SettingEditor {
                                    plugin: id.clone(),
                                    hash: hash.clone(),
                                    source: source.clone(),
                                    key: key.clone(),
                                    input,
                                    saving: None,
                                    error: None,
                                });
                                cx.notify();
                            })),
                    );
                fields = fields.child(
                    field
                        .child(row)
                        .children(self.setting_feedback(p, &f.key, cx)),
                );
            }
        }
        panel.when(!m.settings.is_empty(), |d| d.child(fields))
    }
    fn submit_setting(&mut self, cx: &mut Context<Self>) {
        if self.pending.is_some()
            || self.state.activity.closing
            || self
                .package()
                .is_some_and(|p| self.settings_blocked_reason(p).is_some())
        {
            return;
        }
        let Some(e) = self.setting_editor.as_ref().filter(|e| e.saving.is_none()) else {
            return;
        };
        let sent = e
            .command(self.package(), cx)
            .and_then(|command| self.send_form(command, cx));
        if let Some(e) = &mut self.setting_editor {
            match sent {
                Ok(id) => {
                    e.error = None;
                    e.saving = Some(id);
                }
                Err(message) => e.error = Some(message),
            }
            cx.notify();
        }
    }
    pub(super) fn settle_setting(&mut self) {
        let Some(e) = &self.setting_editor else {
            return;
        };
        if !self.package().is_some_and(|p| e.matches(p)) {
            self.setting_editor = None;
            return;
        }
        let Some(result) = e.saving.and_then(|id| self.form_result(id)) else {
            return;
        };
        if let Err(message) = result
            && let Some(e) = &mut self.setting_editor
        {
            e.saving = None;
            e.error = Some(message);
        } else {
            self.setting_editor = None;
        }
    }
}
