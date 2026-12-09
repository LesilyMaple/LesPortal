use super::*;
use crate::library::GovernanceCommand;
use crate::main_style::{self, AUXILIARY, CARD_TITLE};

pub(super) struct SettingEditor {
    plugin: String,
    hash: String,
    source: String,
    key: String,
    kind: String,
    input: Entity<InputState>,
    saving: Option<u64>,
}

impl LibraryWindow {
    pub(super) fn install_review(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let Some(review) = &self.state.install_review else {
            return div();
        };
        let pkg = &review.package;
        let m = &pkg.manifest;
        let token = review.token.clone();
        let mut panel = self.surfaces.card(cx)
            .child(
                Label::new(format!(lesportal_ui::zh!("library.installTitle"), m.name))
                    .text_size(CARD_TITLE),
            )
            .child(Label::new(format!(
                lesportal_ui::zh!("library.author"),
                m.plugin_id, m.version, m.publisher.name
            )))
            .child(
                Label::new(format!(lesportal_ui::zh!("library.origin"), pkg.source))
                    .text_size(AUXILIARY),
            )
            .child(
                Label::new(format!(
                    lesportal_ui::zh!("library.fingerprint"),
                    pkg.content_hash
                ))
                .text_size(AUXILIARY),
            )
            .child(
                Label::new(format!(
                    lesportal_ui::zh!("library.permissionList"),
                    if m.requested_permissions.is_empty() {
                        lesportal_ui::zh!("host.library.none").into()
                    } else {
                        m.requested_permissions.join("、")
                    }
                ))
                .text_size(AUXILIARY),
            )
            .child(Label::new(lesportal_ui::zh!("library.trustDetails")).text_size(AUXILIARY));
        if let Some(url) = &m.publisher.url {
            panel = panel.child(
                Label::new(format!(
                    lesportal_ui::zh!("host.governance.website"),
                    url = url
                ))
                .text_size(AUXILIARY),
            );
        }
        for line in self.state.dependency_details(m) {
            panel = panel.child(Label::new(line).text_size(AUXILIARY));
        }
        panel.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(
                    main_style::button("install-only")
                        .primary()
                        .label(lesportal_ui::zh!("library.installOnly"))
                        .disabled(self.pending.is_some())
                        .on_click({
                            let token = token.clone();
                            cx.listener(move |v, _, _, cx| {
                                v.send(
                                    Command::Governance(GovernanceCommand::Confirm {
                                        token: token.clone(),
                                        enable: false,
                                    }),
                                    cx,
                                )
                            })
                        }),
                )
                .child(
                    main_style::button("install-trust-enable")
                        .outline()
                        .label(lesportal_ui::zh!("library.installEnable"))
                        .disabled(self.pending.is_some())
                        .on_click({
                            let token = token.clone();
                            cx.listener(move |v, _, _, cx| {
                                v.send(
                                    Command::Governance(GovernanceCommand::Confirm {
                                        token: token.clone(),
                                        enable: true,
                                    }),
                                    cx,
                                )
                            })
                        }),
                )
                .child(
                    main_style::button("install-cancel")
                        .label(lesportal_ui::zh!("library.cancel"))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.send(
                                Command::Governance(GovernanceCommand::Dismiss(token.clone())),
                                cx,
                            )
                        })),
                ),
        )
    }
    pub(super) fn governance_fields(
        &self,
        p: &InstalledPackage,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let m = &p.manifest;
        let mut panel = div().flex().flex_col().gap_2();
        for line in self.state.dependency_details(m) {
            panel = panel.child(Label::new(line).text_size(AUXILIARY));
        }
        for capability in &m.capabilities {
            panel = panel.child(
                Label::new(format!(
                    lesportal_ui::zh!("host.governance.capability"),
                    capability.capability_id, capability.version, capability.action_id
                ))
                .text_size(AUXILIARY),
            );
        }
        if !m.settings.is_empty() || !p.unavailable_settings.is_empty() {
            panel = panel.child(self.plugin_setting_fields(p, false, cx));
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
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Label::new(lesportal_ui::zh!("library.settings")).text_size(CARD_TITLE));
        for line in &p.unavailable_settings {
            panel = panel.child(Label::new(line.clone()).text_size(AUXILIARY));
        }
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
            if f.schema.type_name() == "boolean" && !secret {
                panel = panel.child(
                    Checkbox::new(("plugin-setting-bool", n))
                        .label(f.title.clone())
                        .checked(p.settings.get(&key).and_then(Value::as_bool) == Some(true))
                        .disabled(read_only || self.pending.is_some())
                        .on_change(cx.listener(move |v, checked, _, cx| {
                            v.send(
                                Command::Governance(GovernanceCommand::SaveSetting {
                                    plugin: id.clone(),
                                    hash: hash.clone(),
                                    source: source.clone(),
                                    key: key.clone(),
                                    value: Value::Bool(*checked),
                                }),
                                cx,
                            )
                        })),
                );
                continue;
            }
            let mut row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(Label::new(format!("{} · {}", f.title, label)));
            if !read_only
                && let Some(editor) = self.setting_editor.as_ref().filter(|e| {
                    e.plugin == id && e.hash == hash && e.source == source && e.key == key
                })
            {
                row = row
                    .child(main_style::input(&editor.input).aria_label(f.title.clone()))
                    .child(
                        main_style::button(("plugin-setting-save", n))
                            .label(lesportal_ui::zh!("host.governance.save"))
                            .disabled(self.pending.is_some())
                            .on_click(cx.listener(|v, _, _, cx| v.submit_setting(cx))),
                    )
                    .child(
                        main_style::button(("plugin-setting-cancel", n))
                            .label(lesportal_ui::zh!("library.cancel"))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.setting_editor = None;
                                cx.notify();
                            })),
                    );
            } else {
                let kind = f.schema.type_name().to_owned();
                let initial = if secret || !p.settings.contains_key(&key) {
                    String::new()
                } else {
                    label
                };
                row = row.child(
                    main_style::button(("plugin-setting-edit", n))
                        .label(if secret {
                            lesportal_ui::zh!("host.governance.newValue")
                        } else {
                            lesportal_ui::zh!("host.governance.edit")
                        })
                        .disabled(read_only)
                        .on_click(cx.listener(move |v, _, w, cx| {
                            let input = cx.new(|cx| {
                                let mut state = InputState::new(w, cx);
                                state.set_masked(secret, w, cx);
                                state.set_value(initial.clone(), w, cx);
                                state
                            });
                            v.setting_editor = Some(SettingEditor {
                                plugin: id.clone(),
                                hash: hash.clone(),
                                source: source.clone(),
                                key: key.clone(),
                                kind: kind.clone(),
                                input,
                                saving: None,
                            });
                            cx.notify();
                        })),
                );
            }
            panel = panel.child(row);
        }
        panel
    }
    fn submit_setting(&mut self, cx: &mut Context<Self>) {
        let Some(e) = self.setting_editor.as_ref() else {
            return;
        };
        let text = e.input.read(cx).value();
        let value = if e.kind == "string" {
            Value::String(text.to_string())
        } else {
            match serde_json::from_str::<Value>(&text) {
                Ok(v) => v,
                Err(_) => {
                    self.local_error =
                        Some(lesportal_ui::zh!("host.governance.invalidType").into());
                    cx.notify();
                    return;
                }
            }
        };
        let field = self
            .package()
            .filter(|p| p.content_hash == e.hash && p.source == e.source)
            .and_then(|p| p.manifest.settings.iter().find(|f| f.key == e.key));
        let Some(field) = field else {
            self.setting_editor = None;
            self.local_error = Some(lesportal_ui::zh!("host.governance.changedSetting").into());
            cx.notify();
            return;
        };
        if let Err(reason) = field.schema.validate(&value) {
            self.local_error = Some(reason.to_string());
            cx.notify();
            return;
        }
        let cmd = GovernanceCommand::SaveSetting {
            plugin: e.plugin.clone(),
            hash: e.hash.clone(),
            source: e.source.clone(),
            key: e.key.clone(),
            value,
        };
        self.send(Command::Governance(cmd), cx);
        if let Some(e) = &mut self.setting_editor {
            e.saving = self.pending;
        }
    }
    pub(super) fn settle_setting(&mut self) {
        let Some(e) = &self.setting_editor else {
            return;
        };
        let current = self
            .package()
            .is_some_and(|p| p.content_hash == e.hash && p.source == e.source);
        let acknowledged = e.saving.is_some_and(|n| self.state.completed >= n);
        if !current || (acknowledged && self.state.notice.as_ref().is_some_and(Result::is_ok)) {
            self.setting_editor = None;
        } else if acknowledged && let Some(e) = &mut self.setting_editor {
            e.saving = None;
        }
    }
}
