use super::*;
use crate::catalog::ai::{AiConnection, AiEdit, AiProviderIdentity};
use crate::library::AiSettingsCommand;
use crate::main_style;
use gpui_kit::Div;
use lesportal_protocol::{AI_CAPABILITY, AI_PROVIDER};

pub(super) struct AiEditor {
    existing: Option<(String, i64)>,
    name: Entity<InputState>,
    endpoint: Entity<InputState>,
    model: Entity<InputState>,
    key: Entity<InputState>,
    has_key: bool,
    clear_key: bool,
    provider: Option<AiProviderIdentity>,
    saving: Option<u64>,
}

fn hint(text: impl Into<gpui_kit::SharedString>, cx: &gpui_kit::App) -> Label {
    Label::new(text)
        .text_size(main_style::AUXILIARY)
        .text_color(cx.theme().muted_foreground)
}

impl LibraryWindow {
    fn ai_provider(&self) -> Option<AiProviderIdentity> {
        self.state
            .packages
            .iter()
            .find(|p| {
                p.enabled
                    && p.manifest.plugin_id == AI_PROVIDER
                    && p.pending_uninstall.is_none()
                    && !self.state.pending_disables.contains(AI_PROVIDER)
                    && !self
                        .state
                        .upgrades
                        .get(AI_PROVIDER)
                        .is_some_and(|s| s.phase.blocks())
            })
            .map(AiProviderIdentity::from)
    }

    fn edit_ai(
        &mut self,
        profile: Option<&AiConnection>,
        deepseek: bool,
        model: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        self.ai_delete = None;
        self.ai_editor = Some(AiEditor {
            existing: profile.map(|c| (c.id.clone(), c.revision)),
            name: field(name, false, w, cx),
            endpoint: field(address, false, w, cx),
            model: field(model.unwrap_or(default_model), false, w, cx),
            key: field("", true, w, cx),
            has_key: profile.is_some_and(|c| c.has_key),
            clear_key: false,
            provider: self.ai_provider(),
            saving: None,
        });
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
            self.edit_ai(Some(&p), false, model, w, cx);
        }
    }

    fn save_ai(&mut self, cx: &mut Context<Self>) {
        let Some(e) = self.ai_editor.as_ref() else {
            return;
        };
        let edit = AiEdit {
            existing: e.existing.clone(),
            name: e.name.read(cx).value().to_string(),
            endpoint: e.endpoint.read(cx).value().to_string(),
            model: e.model.read(cx).value().to_string(),
            key: e.key.read(cx).value().to_string(),
            clear_key: e.clear_key,
            provider: e.provider.clone(),
        };
        self.send(Command::AiSettings(AiSettingsCommand::Save(edit)), cx);
        if let Some(e) = self.ai_editor.as_mut() {
            e.saving = self.pending;
        }
    }

    pub(super) fn settle_ai_editor(&mut self) {
        if let Some(e) = self.ai_editor.as_mut() {
            if e.saving.is_some_and(|n| n <= self.state.completed) {
                if self.state.notice.as_ref().is_some_and(Result::is_ok) {
                    self.ai_editor = None;
                } else {
                    e.saving = None;
                }
            }
        }
    }

    fn ai_form(&self, e: &AiEditor, cx: &mut Context<Self>) -> Div {
        let mut card = self.surfaces.card(cx).child(
            Label::new(if e.existing.is_some() {
                lesportal_ui::zh!("host.ai.editConnection")
            } else {
                lesportal_ui::zh!("host.ai.newConnection")
            })
            .text_size(main_style::CARD_TITLE),
        );
        for (label, field) in [
            (lesportal_ui::zh!("host.ai.name"), &e.name),
            (lesportal_ui::zh!("host.ai.endpoint"), &e.endpoint),
            (lesportal_ui::zh!("host.ai.model"), &e.model),
            (lesportal_ui::zh!("host.ai.key"), &e.key),
        ] {
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(Label::new(label))
                    .child(
                        main_style::input(field)
                            .aria_label(label)
                            .disabled(e.clear_key && field == &e.key),
                    ),
            );
        }
        if let Some(identity) = e.provider.as_ref() {
            card = card.child(hint(
                format!(
                    lesportal_ui::zh!("host.ai.newKeyProvider"),
                    identity.source, identity.hash
                ),
                cx,
            ));
        } else {
            card = card.child(hint(lesportal_ui::zh!("host.ai.unboundDraft"), cx));
        }
        if e.has_key {
            card = card
                .child(hint(lesportal_ui::zh!("host.ai.keepKey"), cx))
                .child(
                    Checkbox::new("ai-clear-key")
                        .label(lesportal_ui::zh!("host.ai.clearKey"))
                        .checked(e.clear_key)
                        .on_change(cx.listener(|v, on, _, cx| {
                            if let Some(e) = v.ai_editor.as_mut() {
                                e.clear_key = *on;
                            }
                            cx.notify();
                        })),
                );
        }
        card.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(
                    main_style::button("ai-save")
                        .primary()
                        .label(lesportal_ui::zh!("host.ai.save"))
                        .disabled(self.pending.is_some())
                        .on_click(cx.listener(|v, _, _, cx| v.save_ai(cx))),
                )
                .child(
                    main_style::button("ai-cancel")
                        .outline()
                        .label(lesportal_ui::zh!("host.ai.cancel"))
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.ai_editor = None;
                            cx.notify();
                        })),
                ),
        )
    }

    fn ai_probe_results(&self, p: &AiConnection, cx: &mut Context<Self>) -> Div {
        let mut box_ = div().flex().flex_col().gap_2();
        let Some((execution, list, result)) = self.state.ai_probe.get(&p.id) else {
            return box_;
        };
        let result = match result {
            None => {
                return box_.child(hint(
                    if *list {
                        lesportal_ui::zh!("host.ai.loadingModels")
                    } else {
                        lesportal_ui::zh!("host.ai.verifying")
                    },
                    cx,
                ));
            }
            Some(Err(error)) => {
                return box_.child(
                    Label::new(format!(
                        lesportal_ui::zh!("host.ai.executionFailure"),
                        crate::library::ai_error_hint(error),
                        error = error,
                        execution = execution
                    ))
                    .text_color(cx.theme().danger),
                );
            }
            Some(Ok(_)) if !*list => {
                return box_.child(Label::new(lesportal_ui::zh!("host.ai.verified")));
            }
            Some(Ok(models)) if models.is_empty() => {
                return box_.child(hint(lesportal_ui::zh!("host.ai.noModels"), cx));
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
        let mut choices = div().flex().flex_wrap().gap_2();
        for (n, model) in result.iter().enumerate().skip(page * PAGE).take(PAGE) {
            let id = p.id.clone();
            let model = model.clone();
            choices = choices.child(
                main_style::button((
                    gpui_kit::SharedString::from(format!("ai-model-{}", p.id)),
                    n,
                ))
                .outline()
                .label(model.clone())
                .selected(model == p.model)
                .toggled(model == p.model)
                .on_click(
                    cx.listener(move |v, _, win, cx| v.edit_ai_by_id(&id, Some(&model), win, cx)),
                ),
            );
        }
        box_ = box_
            .child(Label::new(format!(
                lesportal_ui::zh!("host.ai.choices"),
                result.len()
            )))
            .child(choices);
        if pages > 1 {
            let mut controls = div().flex().items_center().gap_2();
            for (label, target) in [
                (lesportal_ui::zh!("host.ai.previous"), page.checked_sub(1)),
                (
                    lesportal_ui::zh!("host.ai.next"),
                    (page + 1 < pages).then_some(page + 1),
                ),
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
            box_ = box_.child(controls.child(hint(format!("{} / {pages}", page + 1), cx)));
        }
        box_
    }

    fn ai_profile(&self, p: &AiConnection, n: usize, cx: &mut Context<Self>) -> Div {
        let mut card = self.surfaces.card(cx);
        let status = if p.key_ready {
            lesportal_ui::zh!("host.ai.bound")
        } else if p.has_key {
            lesportal_ui::zh!("host.ai.unbound")
        } else {
            lesportal_ui::zh!("host.ai.missingKey")
        };
        let model = if p.model.is_empty() {
            lesportal_ui::zh!("host.ai.emptyModel")
        } else {
            &p.model
        };
        let title = if p.is_default {
            format!(lesportal_ui::zh!("host.ai.defaultTitle"), p.name)
        } else {
            p.name.clone()
        };
        card = card
            .child(Label::new(title).text_size(main_style::CARD_TITLE))
            .child(Label::new(p.endpoint.clone()))
            .child(hint(format!("{model} · {status}"), cx));
        let mut row = div().flex().flex_wrap().gap_2();
        let id = p.id.clone();
        let rev = p.revision;
        row = row.child(
            main_style::button(("ai-edit", n))
                .outline()
                .label(lesportal_ui::zh!("host.ai.edit"))
                .on_click(cx.listener(move |v, _, w, cx| v.edit_ai_by_id(&id, None, w, cx))),
        );
        if !p.is_default {
            let id = p.id.clone();
            row = row.child(
                main_style::button(("ai-default", n))
                    .outline()
                    .label(lesportal_ui::zh!("host.ai.makeDefault"))
                    .disabled(self.pending.is_some())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.send(
                            Command::AiSettings(AiSettingsCommand::Default(id.clone(), rev)),
                            cx,
                        )
                    })),
            );
        }
        if p.has_key
            && !p.key_ready
            && let Some(identity) = self.ai_provider()
        {
            let id = p.id.clone();
            card = card.child(hint(
                format!(
                    lesportal_ui::zh!("host.ai.bindIdentity"),
                    identity.source, identity.hash
                ),
                cx,
            ));
            row = row.child(
                main_style::button(("ai-bind", n))
                    .outline()
                    .label(lesportal_ui::zh!("host.ai.bind"))
                    .disabled(self.pending.is_some())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.send(
                            Command::AiSettings(AiSettingsCommand::Bind(
                                id.clone(),
                                rev,
                                identity.clone(),
                            )),
                            cx,
                        )
                    })),
            );
        }
        let busy = self.pending.is_some()
            || self
                .state
                .ai_probe
                .get(&p.id)
                .is_some_and(|(_, _, outcome)| outcome.is_none());
        for (key, label, list) in [
            ("ai-models", lesportal_ui::zh!("host.ai.listModels"), true),
            ("ai-verify", lesportal_ui::zh!("host.ai.verify"), false),
        ] {
            let id = p.id.clone();
            row = row.child(
                main_style::button((key, n))
                    .outline()
                    .label(label)
                    .disabled(!p.key_ready || busy || (!list && p.model.is_empty()))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.ai_models_page = None;
                        v.send(
                            Command::AiSettings(AiSettingsCommand::Probe(id.clone(), rev, list)),
                            cx,
                        )
                    })),
            );
        }
        let id = p.id.clone();
        row = row.child(
            main_style::button(("ai-delete", n))
                .ghost()
                .label(lesportal_ui::zh!("host.ai.delete"))
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.ai_delete = Some((id.clone(), rev));
                    cx.notify();
                })),
        );
        card = card.child(row);
        if self
            .ai_delete
            .as_ref()
            .is_some_and(|(id, r)| id == &p.id && *r == rev)
        {
            let id = p.id.clone();
            card = card
                .child(Label::new(lesportal_ui::zh!("host.ai.deleteNote")))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            main_style::button(("ai-delete-confirm", n))
                                .outline()
                                .label(lesportal_ui::zh!("host.ai.confirmDelete"))
                                .disabled(self.pending.is_some())
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.ai_delete = None;
                                    v.send(
                                        Command::AiSettings(AiSettingsCommand::Delete(
                                            id.clone(),
                                            rev,
                                        )),
                                        cx,
                                    )
                                })),
                        )
                        .child(
                            main_style::button(("ai-delete-cancel", n))
                                .ghost()
                                .label(lesportal_ui::zh!("host.ai.cancel"))
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.ai_delete = None;
                                    cx.notify();
                                })),
                        ),
                );
        }
        card.child(self.ai_probe_results(p, cx))
    }

    pub(super) fn ai_settings(&self, cx: &mut Context<Self>) -> Div {
        if let Some(e) = &self.ai_editor {
            return self.ai_form(e, cx);
        }
        let mut content = div().flex().flex_col().gap(main_style::CARD_GAP);
        let mut header = self.surfaces.card(cx).child(
            Label::new(lesportal_ui::zh!("host.ai.connections")).text_size(main_style::CARD_TITLE),
        );
        if self.ai_provider().is_none() {
            header = header
                .child(hint(lesportal_ui::zh!("host.ai.installHint"), cx))
                .child(
                    main_style::button("ai-manage-provider")
                        .outline()
                        .label(lesportal_ui::zh!("host.ai.manage"))
                        .on_click(cx.listener(|v, _, _, cx| v.navigate(ShellPage::Manage, cx))),
                );
        }
        if self.state.ai.default_connection().is_none() {
            header = header.child(hint(lesportal_ui::zh!("host.ai.pickDefault"), cx));
        }
        let mut actions = div().flex().flex_wrap().gap_2();
        for (key, label, preset) in [
            (
                "ai-deepseek",
                lesportal_ui::zh!("host.ai.addDeepSeek"),
                true,
            ),
            (
                "ai-custom",
                lesportal_ui::zh!("host.ai.addCompatible"),
                false,
            ),
        ] {
            actions = actions.child(
                main_style::button(key)
                    .outline()
                    .label(label)
                    .disabled(!self.state.writable)
                    .on_click(cx.listener(move |v, _, w, cx| v.edit_ai(None, preset, None, w, cx))),
            );
        }
        content = content.child(header.child(actions));
        for (n, p) in self.state.ai.connections.iter().enumerate() {
            content = content.child(self.ai_profile(p, n, cx));
        }
        let mut background = self.surfaces.card(cx)
            .child(
                Label::new(lesportal_ui::zh!("host.ai.background"))
                    .text_size(main_style::CARD_TITLE),
            )
            .child(hint(lesportal_ui::zh!("host.ai.backgroundHint"), cx));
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
            let identity = AiProviderIdentity::from(plugin);
            background = background.child(
                Checkbox::new(("ai-background", n))
                    .label(format!("{} · {id}", plugin.manifest.name))
                    .checked(allowed)
                    .disabled(self.pending.is_some() || (!allowed && !plugin.enabled))
                    .on_change(cx.listener(move |v, on, _, cx| {
                        v.send(
                            Command::AiSettings(AiSettingsCommand::Background(
                                id.clone(),
                                identity.clone(),
                                *on,
                            )),
                            cx,
                        )
                    })),
            );
        }
        if count == 0 {
            background = background.child(hint(lesportal_ui::zh!("host.ai.noBackground"), cx));
        }
        content = content.child(background);
        if let Some(failure) = &self.state.ai.recent_failure {
            content = content.child(
                self.surfaces.card(cx)
                    .child(Label::new(lesportal_ui::zh!("host.ai.lastFailure")))
                    .child(hint(failure.clone(), cx)),
            );
        }
        content
    }
}
