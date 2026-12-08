use super::*;
use crate::{
    library::{ActivityCommand, GovernanceCommand},
    main_style,
};
use gpui_kit::Div;
use gpui_kit::component::{
    accordion::Accordion,
    menu::{DropdownMenu, PopupMenuItem},
    radio::{Radio, RadioGroup},
};
use lesportal_ui::zh;

fn card_title(text: &'static str) -> Label {
    Label::new(text)
        .text_size(main_style::CARD_TITLE)
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
}

fn fact(name: &'static str, value: impl Into<gpui_kit::SharedString>, cx: &gpui_kit::App) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .pr_4()
        .child(
            Label::new(name)
                .text_size(main_style::AUXILIARY)
                .text_color(cx.theme().muted_foreground),
        )
        .child(Label::new(value).text_size(main_style::BODY))
}

impl LibraryWindow {
    pub(super) fn details(&self, package: &InstalledPackage, cx: &mut Context<Self>) -> Div {
        let manifest = &package.manifest;
        let id = &manifest.plugin_id;
        let session = self.state.sessions.get(id);
        let status = self.manager_summary(package);
        let ready = self.state.runtime_discoverable(id);
        let disabling = self.state.pending_disables.contains(id);
        let waiting = self.state.pending_uninstalls.contains_key(id);
        let upgrade = self.state.upgrades.get(id);
        let blocking = upgrade.is_some_and(|p| p.phase.blocks());
        let confirmation = package
            .pending_uninstall
            .or(self.uninstall_delete_data.filter(|_| !blocking));
        let ordinary = !waiting && !blocking && confirmation.is_none() && !disabling;
        let can_upgrade = ordinary && self.detail_can_start_upgrade(id);
        let mut heading = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(card_title(zh!("detail.overview")));
        if !waiting && !blocking && confirmation.is_none() {
            heading = heading.child(self.detail_more_menu(package, can_upgrade, cx));
        }
        let mut facts = div()
            .flex()
            .flex_wrap()
            .gap_3()
            .child(fact(
                zh!("detail.version"),
                format!("v{}", manifest.version),
                cx,
            ))
            .child(fact(
                zh!("detail.enabledState"),
                if package.enabled {
                    zh!("detail.enabled")
                } else {
                    zh!("detail.disabled")
                },
                cx,
            ))
            .child(fact(zh!("detail.availability"), status.availability, cx))
            .child(fact(zh!("detail.sessionState"), status.session_state, cx));
        if let Some(operation) = status.operation {
            facts = facts.child(fact(zh!("detail.currentOperation"), operation, cx));
        }
        if !manifest.actions.is_empty() {
            let callable = if ready {
                manifest
                    .actions
                    .iter()
                    .filter(|a| {
                        self.state
                            .action_dependency_issue(id, &a.action_id)
                            .is_none()
                    })
                    .count()
            } else {
                0
            };
            facts = facts.child(fact(
                zh!("detail.callable"),
                format!("{callable} / {}", manifest.actions.len()),
                cx,
            ));
        }
        if let Some(background) = self.background_status(package) {
            facts = facts.child(fact(zh!("detail.background"), background, cx));
        }
        let mut summary = self.surfaces.card(cx).child(heading).child(facts);
        if let Some(reason) = self.state.issues.get(id) {
            summary = summary.child(Label::new(reason.clone()).text_color(cx.theme().danger));
        }
        if !package.unavailable_settings.is_empty() || !package.unavailable_configs.is_empty() {
            summary = summary.child(
                Label::new(format!(
                    zh!("detail.needsRepair"),
                    settings = package.unavailable_settings.len(),
                    configs = package.unavailable_configs.len(),
                ))
                .text_color(cx.theme().danger),
            );
        }
        if let Some(SessionPhase::Failed(reason)) = session.map(|s| &s.phase)
            && self.state.issues.get(id) != Some(reason)
        {
            summary = summary.child(Label::new(reason.clone()).text_color(cx.theme().danger));
        }
        if package.enabled
            && !ready
            && matches!(session.map(|s| &s.phase), Some(SessionPhase::Exited { .. }))
        {
            summary = summary.child(Label::new(self.package_status(package)));
        }
        if let Some(reason) = self.state.dependency_issue(id) {
            summary = summary.child(Label::new(reason).text_color(cx.theme().danger));
        } else {
            for action in &manifest.actions {
                if let Some(reason) = self.state.action_dependency_issue(id, &action.action_id) {
                    summary = summary.child(Label::new(reason).text_color(cx.theme().danger));
                }
            }
        }
        if waiting {
            if let Some(ForceStopState::Failed(reason)) =
                session.and_then(|s| s.force_stop.as_ref())
                && self.state.issues.get(id) != Some(reason)
            {
                summary = summary.child(Label::new(reason.clone()).text_color(cx.theme().danger));
            }
            if let Some(target) = self.state.force_uninstall_target(id) {
                summary = summary.child(self.force_uninstall(package, target, cx));
            }
        } else if let Some(delete_data) = confirmation {
            summary = summary.child(self.uninstall_confirmation(package, delete_data, cx));
        } else {
            if let Some(progress) = upgrade {
                summary = summary.child(self.upgrade_panel(id, progress, cx));
            }
            if disabling && !blocking && self.state.issues.contains_key(id) {
                let plugin = id.clone();
                summary = summary.child(
                    div().flex().child(
                        main_style::button("retry-disable")
                            .outline()
                            .label(zh!("host.library.retryDisable"))
                            .disabled(self.pending.is_some())
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.send(Command::Disable(plugin.clone()), cx)
                            })),
                    ),
                );
            }
        }
        if ordinary {
            if !ready {
                summary = summary.child(self.identity_details(package, true, cx));
            }
            summary = summary.child(self.detail_lifecycle(package, cx));
            if (!ready
                || !package.unavailable_configs.is_empty()
                || !package.named_configs.is_empty())
                && let Some(saved) = self.saved_parameters(package, false, cx)
            {
                summary = summary.child(saved);
            }
        }
        let mut body = div()
            .flex()
            .flex_col()
            .gap(main_style::CARD_GAP)
            .child(summary);
        if ordinary {
            let mut policies = self
                .surfaces
                .card(cx)
                .child(card_title(zh!("detail.policies")))
                .child(self.runtime_controls(package, cx))
                .child(self.risk_controls(package, cx));
            if !manifest.settings.is_empty()
                || !package.unavailable_settings.is_empty()
                || !manifest.dependencies.is_empty()
                || !manifest.capabilities.is_empty()
                || manifest.platform_issue().is_some()
            {
                let fields = self.governance_fields(package, cx);
                policies = policies.child(self.detail_section(
                    "plugin-fields",
                    zh!("detail.settings"),
                    fields,
                    cx,
                ));
            }
            if manifest.plugin_id == AI_PROVIDER {
                policies =
                    policies.child(div().flex().child(self.settings_link(ShellPage::Ai, cx)));
            }
            body = body.child(policies);
        }
        let plugin = id.clone();
        let mut diagnostics = self
            .surfaces
            .card(cx)
            .child(card_title(zh!("detail.diagnostics")))
            .child(self.runtime_diagnostics(package, cx))
            .child(
                div().flex().child(
                    main_style::button("plugin-task-history")
                        .link()
                        .label(zh!("detail.taskHistory"))
                        .disabled(self.pending.is_some())
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.send(
                                Command::Activity(ActivityCommand::Filter(Some(plugin.clone()))),
                                cx,
                            );
                            v.navigate(ShellPage::Tasks, cx);
                        })),
                ),
            );
        let process = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Label::new(self.package_status(package)).text_size(main_style::AUXILIARY))
            .when(ready || !ordinary, |d| {
                d.child(self.identity_details(package, false, cx))
            });
        diagnostics = diagnostics.child(self.detail_section(
            "plugin-process",
            zh!("detail.process"),
            process,
            cx,
        ));
        if ordinary {
            if manifest.plugin_id != AI_PROVIDER && ready && !manifest.actions.is_empty() {
                let editor = self.detail_action_editor(package, cx);
                diagnostics = diagnostics.child(self.detail_section(
                    "plugin-actions",
                    zh!("detail.actions"),
                    editor,
                    cx,
                ));
            }
            let preferences = div()
                .flex()
                .flex_col()
                .gap_4()
                .child(self.activity_controls(package, cx))
                .child(self.feedback_settings(package, cx));
            diagnostics = diagnostics.child(self.detail_section(
                "plugin-preferences",
                zh!("detail.preferences"),
                preferences,
                cx,
            ));
        }
        body.child(diagnostics.child(self.manager_history(package, cx)))
    }

    fn detail_more_menu(
        &self,
        package: &InstalledPackage,
        can_upgrade: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let view = cx.weak_entity();
        let id = package.manifest.plugin_id.clone();
        let hash = package.content_hash.clone();
        let source = package.source.clone();
        main_style::button("plugin-more")
            .ghost()
            .label(zh!("detail.more"))
            .dropdown_caret(true)
            .disabled(self.pending.is_some())
            .dropdown_menu(move |mut menu, window, cx| {
                if can_upgrade {
                    let id = id.clone();
                    let view = view.clone();
                    let hash = hash.clone();
                    let source = source.clone();
                    menu = menu
                        .submenu(zh!("detail.upgrade"), window, cx, move |mut sub, _, _| {
                            for (zip, label) in
                                [(true, zh!("detail.zip")), (false, zh!("detail.folder"))]
                            {
                                let view = view.clone();
                                let id = id.clone();
                                let hash = hash.clone();
                                let source = source.clone();
                                sub = sub.item(PopupMenuItem::new(label).on_click(
                                    move |_, window, cx| {
                                        let _ = view.update(cx, |v, cx| {
                                            if v.selected == id
                                                && v.package().is_some_and(|p| {
                                                    p.content_hash == hash && p.source == source
                                                })
                                                && v.detail_can_start_upgrade(&id)
                                            {
                                                v.pick_package_source(
                                                    Some(id.clone()),
                                                    zip,
                                                    window,
                                                    cx,
                                                );
                                            }
                                        });
                                    },
                                ));
                            }
                            sub
                        })
                        .separator();
                }
                let view = view.clone();
                let id = id.clone();
                let hash = hash.clone();
                let source = source.clone();
                menu.item(
                    PopupMenuItem::new(zh!("library.uninstall")).on_click(move |_, _, cx| {
                        let _ = view.update(cx, |v, cx| {
                            if v.selected == id
                                && v.pending.is_none()
                                && !v.state.pending_uninstalls.contains_key(&id)
                                && !v.state.upgrades.get(&id).is_some_and(|p| p.phase.blocks())
                                && v.package().is_some_and(|p| {
                                    p.content_hash == hash
                                        && p.source == source
                                        && p.pending_uninstall.is_none()
                                })
                            {
                                v.uninstall_delete_data = Some(false);
                                v.local_error = None;
                                cx.notify();
                            }
                        });
                    }),
                )
            })
    }

    fn detail_can_start_upgrade(&self, id: &str) -> bool {
        self.state.writable
            && self.pending.is_none()
            && !self.picking
            && self.uninstall_delete_data.is_none()
            && !self.state.pending_disables.contains(id)
            && !self.state.pending_uninstalls.contains_key(id)
            && self
                .package()
                .is_some_and(|p| p.pending_uninstall.is_none())
            && !self.state.upgrades.get(id).is_some_and(|p| {
                p.phase.blocks()
                    || matches!(p.phase, UpgradePhase::Preview | UpgradePhase::Inspecting)
            })
    }

    fn detail_section(
        &self,
        key: &'static str,
        title: &'static str,
        contents: Div,
        cx: &mut Context<Self>,
    ) -> Accordion {
        Accordion::new(key)
            .bordered(false)
            .item(|item| {
                item.open(self.detail_sections.contains(key))
                    .when(self.surfaces.glass, |item| item.bg(cx.theme().transparent))
                    .title(Label::new(title).text_size(main_style::BODY))
                    .child(contents)
            })
            .on_toggle_click(cx.listener(move |v, open: &[usize], _, cx| {
                if open.is_empty() {
                    v.detail_sections.remove(key);
                } else {
                    v.detail_sections.insert(key);
                }
                cx.notify();
            }))
    }

    fn identity_details(
        &self,
        package: &InstalledPackage,
        trust_notice: bool,
        cx: &Context<Self>,
    ) -> Div {
        let manifest = &package.manifest;
        let permissions = if manifest.requested_permissions.is_empty() {
            zh!("host.library.none").to_owned()
        } else {
            manifest.requested_permissions.join("、")
        };
        let mut pane = div()
            .flex()
            .flex_col()
            .gap_1()
            .text_size(main_style::AUXILIARY)
            .child(Label::new(format!(
                zh!("host.library.publisher"),
                manifest.publisher.name
            )))
            .child(Label::new(format!(
                zh!("host.library.pluginIdentifier"),
                manifest.plugin_id
            )))
            .child(Label::new(format!(
                zh!("host.library.source"),
                package.source
            )))
            .child(Label::new(format!(
                zh!("host.library.fingerprint"),
                package.content_hash.chars().take(16).collect::<String>()
            )))
            .child(Label::new(format!(
                zh!("host.library.permissions"),
                permissions = permissions
            )));
        if trust_notice {
            pane = pane.child(
                Label::new(zh!("host.library.trustNotice")).text_color(cx.theme().muted_foreground),
            );
        }
        pane
    }

    fn detail_lifecycle(&self, package: &InstalledPackage, cx: &mut Context<Self>) -> Div {
        let id = &package.manifest.plugin_id;
        let phase = self.state.sessions.get(id).map(|s| &s.phase);
        let busy = self.pending.is_some();
        let mut controls = div().flex().flex_wrap().gap_2();
        if matches!(
            phase,
            None | Some(SessionPhase::Failed(_) | SessionPhase::Exited { .. })
        ) {
            let id = id.clone();
            let hash = package.content_hash.clone();
            let source = package.source.clone();
            controls = controls.child(
                main_style::button("enable")
                    .primary()
                    .disabled(busy)
                    .label(if package.enabled {
                        zh!("host.library.reconnect")
                    } else {
                        zh!("library.trust")
                    })
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.send(
                            Command::Governance(GovernanceCommand::Trust {
                                plugin: id.clone(),
                                hash: hash.clone(),
                                source: source.clone(),
                            }),
                            cx,
                        );
                    })),
            );
        }
        if package.enabled {
            let id = id.clone();
            controls = controls.child(
                main_style::button("disable")
                    .outline()
                    .disabled(busy)
                    .label(zh!("library.disable"))
                    .on_click(
                        cx.listener(move |v, _, _, cx| v.send(Command::Disable(id.clone()), cx)),
                    ),
            );
        }
        controls
    }

    fn detail_action_editor(&self, package: &InstalledPackage, cx: &mut Context<Self>) -> Div {
        let manifest = &package.manifest;
        let busy = self.pending.is_some();
        let muted = cx.theme().muted_foreground;
        let ids: Vec<_> = manifest
            .actions
            .iter()
            .map(|a| a.action_id.clone())
            .collect();
        let selected = ids.iter().position(|id| id == &self.action);
        let plugin = manifest.plugin_id.clone();
        let actions = RadioGroup::horizontal("detail-action-choice")
            .selected_index(selected)
            .children(manifest.actions.iter().map(|a| {
                Radio::new(gpui_kit::SharedString::from(a.action_id.clone()))
                    .label(manifest.action_title(a).to_owned())
                    .text_size(main_style::BODY)
            }))
            .on_change(cx.listener(move |v, ix: &usize, win, cx| {
                if v.selected == plugin
                    && let Some(id) = ids.get(*ix)
                    && v.action != *id
                {
                    v.select_action(id.clone(), win, cx);
                }
            }));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(actions)
            .child(
                div().flex().child(
                    main_style::button("edit-parameters")
                        .ghost()
                        .label(lesportal_ui::zh!("library.form"))
                        .on_click(cx.listener(|v, _, window, cx| {
                            let target = crate::library::TargetId {
                                plugin: v.selected.clone(),
                                action: v.action.clone(),
                                config: None,
                            };
                            v.open_palette(
                                crate::desktop::TargetContext::capture(),
                                Some(target),
                                window,
                                cx,
                            );
                        })),
                ),
            )
            .child(
                Label::new(lesportal_ui::zh!("library.input"))
                    .text_size(main_style::AUXILIARY)
                    .text_color(muted),
            )
            .child(
                main_style::input(&self.input)
                    .aria_label(lesportal_ui::zh!("host.library.jsonLabel")),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        main_style::button("execute")
                            .primary()
                            .label(lesportal_ui::zh!("library.run"))
                            .disabled(
                                busy || self
                                    .state
                                    .action_dependency_issue(&self.selected, &self.action)
                                    .is_some(),
                            )
                            .on_click(cx.listener(|v, _, _, cx| v.submit(false, cx))),
                    )
                    .child(
                        main_style::button("save-config")
                            .outline()
                            .label(if package.unavailable_configs.contains_key(&self.action) {
                                lesportal_ui::zh!("host.library.replaceLegacy")
                            } else {
                                lesportal_ui::zh!("library.save")
                            })
                            .disabled(busy)
                            .on_click(cx.listener(|v, _, _, cx| v.submit(true, cx))),
                    ),
            )
    }
}
