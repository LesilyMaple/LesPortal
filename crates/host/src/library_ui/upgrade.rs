use super::*;
use crate::library::UpgradeView;
use lesportal_ui::design;

impl LibraryWindow {
    fn can_cancel_upgrade(&self, id: &str, phase: &UpgradePhase) -> bool {
        let stop = self
            .state
            .sessions
            .get(id)
            .and_then(|s| s.force_stop.as_ref());
        *phase == UpgradePhase::Queued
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
            UpgradePhase::Inspecting
            | UpgradePhase::Registering
            | UpgradePhase::Preparing
            | UpgradePhase::Checking
            | UpgradePhase::Committing => lesportal_ui::zh!("host.upgrade.progress"),
            UpgradePhase::Queued => lesportal_ui::zh!("host.upgrade.queued"),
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
        // Both installed and orphaned upgrades already sit in a recovery card.
        let mut panel = design::field().child(
            design::card_title(Label::new(title), self.manager.text_scale).whitespace_normal(),
        );
        if let Some(preview) = &progress.preview {
            panel = panel.child(design::auxiliary(
                Label::new(format!(
                    "v{} → v{}",
                    preview.old_version, preview.new_version
                )),
                self.manager.text_scale,
            ));
        }
        if *phase == UpgradePhase::RecoveryFailed {
            panel = panel.child(design::error(
                lesportal_ui::zh!("host.upgrade.recoveryHelp"),
                self.manager.text_scale,
                cx,
            ));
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
                        reason = crate::library::public_error("plugin_runtime", reason)
                    ),
                };
                panel = panel.child(design::auxiliary(
                    Label::new(message),
                    self.manager.text_scale,
                ));
            }
            if let Some(target) = self.state.upgrade_force_target(id)
                && let Some(package) = self.package()
                && package.manifest.plugin_id == id
            {
                panel = panel.child(self.force_upgrade(package, target, cx));
            }
        }
        let mut buttons = design::actions();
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
        if can_cancel || *phase == UpgradePhase::RecoveryFailed {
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
        let panel = design::divided_group(cx).child(
            design::section_title(
                format!(
                    lesportal_ui::zh!("host.upgrade.forceTitle"),
                    package.manifest.name
                ),
                self.manager.text_scale,
            )
            .whitespace_normal(),
        );
        let cancel = shown.clone();
        self.stop_risks(panel, package, &target.active_executions, cx)
            .child(design::auxiliary(
                Label::new(lesportal_ui::zh!("host.upgrade.forceWarning")),
                self.manager.text_scale,
            ))
            .child(
                design::actions()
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
