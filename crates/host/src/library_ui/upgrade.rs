use super::*;
use crate::library::UpgradeView;

impl LibraryWindow {
    fn can_cancel_upgrade(&self, id: &str, phase: &UpgradePhase) -> bool {
        let stop = self
            .state
            .sessions
            .get(id)
            .and_then(|s| s.force_stop.as_ref());
        *phase == UpgradePhase::Preview
            || (*phase == UpgradePhase::Draining
                && !matches!(
                    stop,
                    Some(
                        ForceStopState::Requested
                            | ForceStopState::Stopped
                            | ForceStopState::Exited
                    )
                ))
    }

    pub(super) fn upgrade_phase_title(&self, id: &str, phase: UpgradePhase) -> &'static str {
        match phase {
            UpgradePhase::Inspecting => lesportal_ui::zh!("host.upgrade.inspecting"),
            UpgradePhase::Preview => lesportal_ui::zh!("host.upgrade.preview"),
            UpgradePhase::Authorizing => lesportal_ui::zh!("host.upgrade.authorizing"),
            UpgradePhase::Draining
                if self
                    .state
                    .sessions
                    .get(id)
                    .is_some_and(|s| s.executions.iter().any(|e| e.state.active())) =>
            {
                lesportal_ui::zh!("host.upgrade.drainingCalls")
            }
            UpgradePhase::Draining => lesportal_ui::zh!("host.upgrade.drainingProcess"),
            UpgradePhase::Preparing => lesportal_ui::zh!("host.upgrade.preparing"),
            UpgradePhase::Checking => lesportal_ui::zh!("host.upgrade.validating"),
            UpgradePhase::Committing => lesportal_ui::zh!("host.upgrade.committing"),
            UpgradePhase::RollingBack => lesportal_ui::zh!("host.upgrade.rollingBack"),
            UpgradePhase::Restoring => lesportal_ui::zh!("host.upgrade.restoring"),
            UpgradePhase::Completed => lesportal_ui::zh!("host.upgrade.complete"),
            UpgradePhase::RolledBack => lesportal_ui::zh!("host.upgrade.rolledBack"),
            UpgradePhase::RecoveryFailed => lesportal_ui::zh!("host.upgrade.failed"),
        }
    }

    pub(super) fn upgrade_panel(
        &self,
        id: &str,
        progress: &UpgradeView,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let phase = &progress.phase;
        let stop = self
            .state
            .sessions
            .get(id)
            .and_then(|s| s.force_stop.as_ref());
        let can_cancel = self.can_cancel_upgrade(id, phase);
        let title = self.upgrade_phase_title(id, *phase);
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .child(Label::new(title).text_size(crate::main_style::CARD_TITLE));
        if let Some(preview) = &progress.preview {
            panel = panel.child(
                Label::new(format!(
                    "{}  ·  v{} → v{}",
                    preview.plugin_id, preview.old_version, preview.new_version
                ))
                .text_size(crate::main_style::AUXILIARY),
            );
            if *phase == UpgradePhase::Preview {
                let section = |group_id: &'static str,
                               heading: &str,
                               source: &str,
                               publisher: &str,
                               fingerprint: &str,
                               permissions: &[String],
                               schema: u32| {
                    div()
                        .id(group_id)
                        .flex()
                        .flex_col()
                        .gap_1()
                        .py_1()
                        .child(Label::new(heading.to_owned()))
                        .child(
                            Label::new(format!(
                                lesportal_ui::zh!("host.upgrade.source"),
                                source = source
                            ))
                            .text_size(crate::main_style::AUXILIARY),
                        )
                        .child(
                            Label::new(format!(
                                lesportal_ui::zh!("host.upgrade.publisher"),
                                publisher = publisher
                            ))
                            .text_size(crate::main_style::AUXILIARY),
                        )
                        .child(
                            Label::new(format!(
                                lesportal_ui::zh!("host.upgrade.fingerprint"),
                                fingerprint = fingerprint
                            ))
                            .text_size(crate::main_style::AUXILIARY),
                        )
                        .child(
                            Label::new(format!(
                                lesportal_ui::zh!("library.permissionList"),
                                list(permissions)
                            ))
                            .text_size(crate::main_style::AUXILIARY),
                        )
                        .child(
                            Label::new(format!(
                                lesportal_ui::zh!("host.upgrade.dataVersion"),
                                schema = schema
                            ))
                            .text_size(crate::main_style::AUXILIARY),
                        )
                };
                panel = panel
                    .child(section(
                        "upgrade-current-details",
                        lesportal_ui::zh!("host.upgrade.current"),
                        &preview.old_source,
                        &preview.old_publisher,
                        &preview.old_hash,
                        &preview.old_permissions,
                        preview.old_schema,
                    ))
                    .child(section(
                        "upgrade-candidate-details",
                        lesportal_ui::zh!("host.upgrade.candidate"),
                        &preview.new_source,
                        &preview.new_publisher,
                        &preview.new_hash,
                        &preview.new_permissions,
                        preview.new_schema,
                    ));
                let added = difference(&preview.new_permissions, &preview.old_permissions);
                let removed = difference(&preview.old_permissions, &preview.new_permissions);
                if !added.is_empty() {
                    panel = panel.child(
                        Label::new(format!(
                            lesportal_ui::zh!("host.upgrade.grantedPermissions"),
                            added.join("、")
                        ))
                        .text_size(crate::main_style::AUXILIARY)
                        .text_color(cx.theme().danger),
                    );
                }
                if !removed.is_empty() {
                    panel = panel.child(
                        Label::new(format!(
                            lesportal_ui::zh!("host.upgrade.removedPermissions"),
                            removed.join("、")
                        ))
                        .text_size(crate::main_style::AUXILIARY),
                    );
                }
                if preview.old_schema != preview.new_schema {
                    panel = panel.child(
                        Label::new(lesportal_ui::zh!("host.upgrade.migrationWarning"))
                            .text_size(crate::main_style::AUXILIARY)
                            .text_color(cx.theme().danger),
                    );
                }
                let after = if preview.was_enabled {
                    lesportal_ui::zh!("host.upgrade.keepEnabled")
                } else {
                    lesportal_ui::zh!("host.upgrade.stayDisabled")
                };
                panel = panel
                    .child(
                        Label::new(format!(
                            lesportal_ui::zh!("host.upgrade.trustNotice"),
                            after = after
                        ))
                        .text_size(crate::main_style::AUXILIARY),
                    )
                    .child(
                        Label::new(lesportal_ui::zh!("host.upgrade.rollbackNotice"))
                            .text_size(crate::main_style::AUXILIARY)
                            .text_color(cx.theme().muted_foreground),
                    );
            }
        } else {
            panel = panel.child(
                Label::new(format!(lesportal_ui::zh!("host.library.pluginId"), id = id))
                    .text_size(crate::main_style::AUXILIARY),
            );
        }
        if !progress.detail.is_empty() {
            let color = if *phase == UpgradePhase::RecoveryFailed {
                cx.theme().danger
            } else {
                cx.theme().muted_foreground
            };
            panel = panel.child(
                Label::new(progress.detail.clone())
                    .text_size(crate::main_style::AUXILIARY)
                    .text_color(color),
            );
        }
        if *phase == UpgradePhase::Draining {
            if let Some(stop) = stop {
                let message = match stop {
                    ForceStopState::Requested => {
                        lesportal_ui::zh!("host.upgrade.stopRequested").to_owned()
                    }
                    ForceStopState::Stopped => lesportal_ui::zh!("host.upgrade.stopped").to_owned(),
                    ForceStopState::Exited => lesportal_ui::zh!("host.upgrade.exited").to_owned(),
                    ForceStopState::Failed(reason) => format!(
                        lesportal_ui::zh!("host.upgrade.stopFailed"),
                        reason = reason
                    ),
                };
                panel = panel.child(Label::new(message).text_size(crate::main_style::AUXILIARY));
            }
            if let Some(target) = self.state.upgrade_force_target(id)
                && let Some(package) = self.package()
                && package.manifest.plugin_id == id
            {
                panel = panel.child(self.force_upgrade(package, target, cx));
            }
        }
        let mut buttons = div().flex().flex_wrap().gap_2();
        if can_cancel {
            let plugin = id.to_owned();
            let token = progress.token.clone();
            buttons = buttons.child(
                crate::main_style::button("cancel-upgrade")
                    .outline()
                    .label(lesportal_ui::zh!("host.upgrade.cancel"))
                    .disabled(self.pending.is_some())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if view.selected == plugin
                            && view.state.upgrades.get(&plugin).is_some_and(|u| {
                                u.token == token && view.can_cancel_upgrade(&plugin, &u.phase)
                            })
                        {
                            view.send(
                                Command::CancelUpgrade {
                                    plugin: plugin.clone(),
                                    token: token.clone(),
                                },
                                cx,
                            );
                        }
                    })),
            );
        }
        if *phase == UpgradePhase::Preview && progress.preview.is_some() {
            let plugin = id.to_owned();
            let token = progress.token.clone();
            buttons = buttons.child(
                crate::main_style::button("approve-upgrade")
                    .primary()
                    .label(lesportal_ui::zh!("host.upgrade.confirm"))
                    .disabled(self.pending.is_some())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if view.selected == plugin
                            && view.state.upgrades.get(&plugin).is_some_and(|u| {
                                u.token == token && u.phase == UpgradePhase::Preview
                            })
                        {
                            view.send(
                                Command::ApproveUpgrade {
                                    plugin: plugin.clone(),
                                    token: token.clone(),
                                },
                                cx,
                            );
                        }
                    })),
            );
        }
        if *phase == UpgradePhase::RecoveryFailed {
            let plugin = id.to_owned();
            let token = progress.token.clone();
            buttons = buttons.child(
                crate::main_style::button("retry-upgrade-recovery")
                    .outline()
                    .label(lesportal_ui::zh!("host.upgrade.retryRecovery"))
                    .disabled(self.pending.is_some())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        let visible = view.selected == plugin
                            || !view
                                .state
                                .packages
                                .iter()
                                .any(|p| p.manifest.plugin_id == plugin);
                        if visible
                            && view.state.upgrades.get(&plugin).is_some_and(|u| {
                                u.token == token && u.phase == UpgradePhase::RecoveryFailed
                            })
                        {
                            view.send(
                                Command::RetryUpgrade {
                                    plugin: plugin.clone(),
                                    token: token.clone(),
                                },
                                cx,
                            );
                        }
                    })),
            );
        }
        if can_cancel || *phase == UpgradePhase::RecoveryFailed || *phase == UpgradePhase::Preview {
            panel = panel.child(buttons);
        }
        panel
    }

    fn force_upgrade(
        &self,
        package: &InstalledPackage,
        target: UpgradeForceTarget,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let busy = self.pending.is_some();
        let Some(shown) = self
            .upgrade_force_confirmation
            .clone()
            .filter(|t| **t == target)
        else {
            return div().child(
                crate::main_style::button("show-upgrade-force-risk")
                    .outline()
                    .label(lesportal_ui::zh!("host.upgrade.forceReview"))
                    .disabled(busy)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if view.pending.is_none()
                            && view.state.upgrade_force_target(&view.selected).as_ref()
                                == Some(&target)
                        {
                            view.upgrade_force_confirmation = Some(Arc::new(target.clone()));
                            cx.notify();
                        }
                    })),
            );
        };
        let panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .child(
                Label::new(format!(
                    lesportal_ui::zh!("host.upgrade.forceTitle"),
                    package.manifest.name
                ))
                .text_size(crate::main_style::CARD_TITLE),
            )
            .child(
                Label::new(format!(
                    lesportal_ui::zh!("host.library.pluginProcess"),
                    target.plugin, target.pid
                ))
                .text_size(crate::main_style::AUXILIARY),
            )
            .child(
                Label::new(format!(
                    lesportal_ui::zh!("host.library.instanceGeneration"),
                    target.runtime_id, target.generation
                ))
                .text_size(crate::main_style::AUXILIARY),
            );
        let cancel = shown.clone();
        Self::stop_risks(panel, package, &target.active_executions, cx)
            .child(
                Label::new(lesportal_ui::zh!("host.upgrade.forceWarning"))
                    .text_size(crate::main_style::AUXILIARY),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        crate::main_style::button("continue-upgrade-wait")
                            .outline()
                            .label(lesportal_ui::zh!("host.library.continueWaiting"))
                            .disabled(busy)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if view
                                    .upgrade_force_confirmation
                                    .as_ref()
                                    .is_some_and(|open| Arc::ptr_eq(open, &cancel))
                                {
                                    view.upgrade_force_confirmation = None;
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        crate::main_style::button("confirm-force-upgrade")
                            .danger()
                            .label(lesportal_ui::zh!("host.upgrade.confirmForce"))
                            .disabled(busy)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if view.pending.is_none()
                                    && view
                                        .upgrade_force_confirmation
                                        .as_ref()
                                        .is_some_and(|open| Arc::ptr_eq(open, &shown))
                                    && view.state.upgrade_force_target(&view.selected).as_ref()
                                        == Some(shown.as_ref())
                                {
                                    view.upgrade_force_confirmation = None;
                                    view.send(Command::ForceUpgrade((*shown).clone()), cx);
                                }
                            })),
                    ),
            )
    }
}

fn list(items: &[String]) -> String {
    if items.is_empty() {
        lesportal_ui::zh!("host.library.none").into()
    } else {
        items.join("、")
    }
}

fn difference<'a>(from: &'a [String], other: &[String]) -> Vec<&'a str> {
    from.iter()
        .filter(|p| !other.contains(p))
        .map(String::as_str)
        .collect()
}
