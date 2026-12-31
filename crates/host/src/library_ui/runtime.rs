use super::page_edits::{Field, PluginAction};
use super::plugin_settings_header::Installation;
use super::*;
use crate::{library::RuntimeCommand, main_style};

use lesportal_ui::design;

impl LibraryWindow {
    pub(super) fn background_status(&self, package: &InstalledPackage) -> Option<&'static str> {
        if !package
            .manifest
            .roles
            .iter()
            .any(|role| role == "backgroundServices")
        {
            return None;
        }
        Some(match self.state.sessions.get(&package.manifest.plugin_id) {
            Some(s) if matches!(s.phase, SessionPhase::Failed(_)) => {
                lesportal_ui::zh!("host.runtime.unknown")
            }
            Some(s) if s.background && !matches!(s.phase, SessionPhase::Exited { .. }) => {
                lesportal_ui::zh!("host.runtime.running")
            }
            _ => lesportal_ui::zh!("host.runtime.stopped"),
        })
    }

    fn active_tasks(&self, id: &str) -> usize {
        self.state.sessions.get(id).map_or(0, |s| {
            s.executions.iter().filter(|e| e.state.active()).count()
        })
    }

    pub(super) fn runtime_controls(
        &self,
        package: &InstalledPackage,
        policy_action: Option<&str>,
        policy_selector: Option<gpui_kit::Div>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let id = &package.manifest.plugin_id;
        let mut pane = design::group();
        if !package.enabled {
            return pane;
        }
        let busy = self.pending.is_some();
        if package.manifest.runtime.is_some() && self.background_status(package).is_some() {
            let enabled = self.state.runtime.background_enabled(package);
            let plugin = id.clone();
            let hash = package.content_hash.clone();
            let source = package.source.clone();
            pane = pane.child(
                design::form_row()
                    .flex_wrap()
                    .child(
                        design::body(
                            Label::new(format!(
                                lesportal_ui::zh!("detail.policyCurrent"),
                                label = lesportal_ui::zh!("detail.backgroundPermission"),
                                current = if enabled {
                                    lesportal_ui::zh!("detail.granted")
                                } else {
                                    lesportal_ui::zh!("detail.notGranted")
                                }
                            )),
                            self.manager.text_scale,
                        )
                        .whitespace_normal(),
                    )
                    .child(
                        main_style::button("runtime-background")
                            .ghost()
                            .disabled(busy)
                            .label(if enabled {
                                lesportal_ui::zh!("host.runtime.revokeBackground")
                            } else {
                                lesportal_ui::zh!("host.runtime.allowBackground")
                            })
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if v.selected == plugin {
                                    v.send(
                                        Command::Runtime(RuntimeCommand::SetBackground {
                                            plugin: plugin.clone(),
                                            hash: hash.clone(),
                                            source: source.clone(),
                                            enabled: !enabled,
                                        }),
                                        cx,
                                    );
                                }
                            })),
                    ),
            );
        }
        if let Some(action) = package
            .manifest
            .actions
            .iter()
            .find(|a| Some(a.action_id.as_str()) == policy_action)
        {
            let choices = [
                ("queue", lesportal_ui::zh!("host.runtime.queue")),
                ("parallel", lesportal_ui::zh!("host.runtime.parallel")),
                (
                    "rejectDuplicate",
                    lesportal_ui::zh!("host.runtime.rejectDuplicate"),
                ),
                ("safeReplace", lesportal_ui::zh!("host.runtime.safeReplace")),
            ];
            let current = self
                .state
                .runtime
                .choices
                .get(&(id.clone(), format!("concurrency/{}", action.action_id)))
                .unwrap_or(&action.concurrency);
            let index = choices.iter().position(|(key, _)| *key == current.as_str());
            let plugin = id.clone();
            let action_id = action.action_id.clone();
            let hash = package.content_hash.clone();
            let policies = design::radio_group("runtime-policy")
                .selected_index(index)
                .disabled(busy)
                .children(choices.iter().map(|(key, title)| {
                    design::radio_with_disabled(*key, *title, self.manager.text_scale, busy)
                }))
                .on_change(cx.listener(move |v, next: &usize, _, cx| {
                    if v.selected == plugin
                        && v.package().is_some_and(|p| p.content_hash == hash)
                        && index != Some(*next)
                        && let Some((key, _)) = choices.get(*next)
                    {
                        v.send(
                            Command::Runtime(RuntimeCommand::SetConcurrency {
                                plugin: plugin.clone(),
                                hash: hash.clone(),
                                action: action_id.clone(),
                                policy: (*key).into(),
                            }),
                            cx,
                        );
                    }
                }));
            // Keep the selector beside its policies, after any plugin-wide
            // background permission. Changing action never changes that grant.
            let scope = policy_selector.unwrap_or_else(|| {
                div().child(
                    design::body(
                        Label::new(format!(
                            lesportal_ui::zh!("host.runtime.concurrency"),
                            action = package.manifest.action_title(action)
                        )),
                        self.manager.text_scale,
                    )
                    .whitespace_normal(),
                )
            });
            pane = pane.child(
                design::field()
                    .child(scope.id("runtime-policy-label"))
                    .when(index.is_none(), |d| {
                        d.child(design::body(
                            Label::new(lesportal_ui::zh!("detail.unknownPolicy")),
                            self.manager.text_scale,
                        ))
                    })
                    .child(policies),
            );
        }
        pane
    }

    pub(super) fn runtime_diagnostics(
        &self,
        package: &InstalledPackage,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let id = &package.manifest.plugin_id;
        let session = self.state.sessions.get(id);
        let can_control = package.enabled
            && self.state.writable
            && self.uninstall_delete_data.is_none()
            && package.pending_uninstall.is_none()
            && !self.state.pending_disables.contains(id)
            && !self.state.pending_uninstalls.contains_key(id)
            && !self
                .state
                .upgrades
                .get(id)
                .is_some_and(|s| s.phase.blocks());
        let count = self.active_tasks(id);
        let status = design::form_row()
            .flex_wrap()
            .when(count > 0, |row| {
                row.child(design::body(
                    Label::new(format!(lesportal_ui::zh!("detail.tasks"), count = count)),
                    self.manager.text_scale,
                ))
            })
            .when(can_control, |row| {
                row.child(
                    main_style::button("runtime-resync")
                        .ghost()
                        .label(lesportal_ui::zh!("host.runtime.sync"))
                        .disabled(self.pending.is_some())
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.send(Command::Runtime(RuntimeCommand::Resync), cx)
                        })),
                )
            });
        let mut pane = design::field().when(count > 0 || can_control, |d| d.child(status));
        if let Some(reason) = session.and_then(|s| s.health.as_ref()) {
            pane = pane.child(
                design::error(
                    crate::library::public_error("plugin_runtime", reason),
                    self.manager.text_scale,
                    cx,
                )
                .id("runtime-health"),
            );
        }
        if let Some(result) = session.and_then(|s| s.task_force_result()) {
            let text = match result {
                ForceStopState::Requested => lesportal_ui::zh!("host.runtime.stopRequested").into(),
                ForceStopState::Stopped => {
                    lesportal_ui::zh!("host.runtime.stoppedConfirmed").into()
                }
                ForceStopState::Exited => lesportal_ui::zh!("host.runtime.exitedConfirmed").into(),
                ForceStopState::Failed(reason) => {
                    format!(
                        lesportal_ui::zh!("host.runtime.stopFailed"),
                        reason = crate::library::public_error("plugin_runtime", reason)
                    )
                }
            };
            pane = pane.child(
                design::body(Label::new(text), self.manager.text_scale).id("runtime-force-result"),
            );
        }

        if !can_control {
            return pane;
        }
        if let Some(session) = session {
            for e in session.executions.iter().filter(|e| e.state.active()) {
                let plugin = id.clone();
                let execution = e.id.clone();
                let mut label = super::activity::task_names(&self.state, id, &e.action_id);
                if session.executions.iter().any(|other| {
                    other.state.active() && other.id != e.id && other.action_id == e.action_id
                }) {
                    label.push_str(" · ");
                    label.push_str(&e.id.chars().take(8).collect::<String>());
                }
                pane = pane.child(
                    main_style::button(gpui_kit::SharedString::from(format!(
                        "runtime-cancel-{}",
                        e.id
                    )))
                    .outline()
                    .label(format!(
                        lesportal_ui::zh!("host.runtime.cancelExecution"),
                        label
                    ))
                    .disabled(self.pending.is_some())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if v.selected == plugin {
                            v.send(
                                Command::Runtime(RuntimeCommand::Cancel {
                                    plugin: plugin.clone(),
                                    execution: execution.clone(),
                                }),
                                cx,
                            );
                        }
                    })),
                );
            }
        }
        if let Some(target) = self.state.task_force_target(id) {
            if self.task_force_confirmation.as_ref() == Some(&target) {
                let details = target
                    .affected
                    .iter()
                    .map(|(_, a)| super::activity::task_names(&self.state, id, a))
                    .collect::<Vec<_>>()
                    .join("，");
                pane = pane
                    .child(
                        design::error(
                            format!(
                                lesportal_ui::zh!("host.runtime.forceImpact"),
                                details = details
                            ),
                            self.manager.text_scale,
                            cx,
                        )
                        .id("task-force-impact"),
                    )
                    .child(
                        main_style::button("task-keep-waiting")
                            .outline()
                            .label(lesportal_ui::zh!("host.library.continueWaiting"))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.task_force_confirmation = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        main_style::button("confirm-task-force")
                            .danger()
                            .label(lesportal_ui::zh!("host.runtime.confirmStop"))
                            .disabled(self.pending.is_some())
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if v.pending.is_none()
                                    && v.task_force_confirmation.as_ref() == Some(&target)
                                    && v.state.task_force_target(&v.selected).as_ref()
                                        == Some(&target)
                                {
                                    v.task_force_confirmation = None;
                                    v.send(
                                        Command::Runtime(RuntimeCommand::Force(target.clone())),
                                        cx,
                                    );
                                }
                            })),
                    );
            } else {
                pane = pane.child(
                    main_style::button("task-force-risk")
                        .outline()
                        .label(lesportal_ui::zh!("host.runtime.showForceImpact"))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if v.state.task_force_target(&v.selected).as_ref() == Some(&target) {
                                v.task_force_confirmation = Some(target.clone());
                                cx.notify();
                            }
                        })),
                );
            }
        }
        if self.state.runtime.blocked.contains(id) {
            let target = Installation::new(package);
            let field = Field::Plugin(target.clone(), PluginAction::Recover);
            pane = pane
                .child(
                    main_style::button("runtime-recover")
                        .outline()
                        .label(lesportal_ui::zh!("host.runtime.resume"))
                        .disabled(self.pending.is_some() || self.page_edits.saving(&field))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if v.selected == target.id && target.matches(v) {
                                v.save_edit(
                                    Field::Plugin(target.clone(), PluginAction::Recover),
                                    Command::Enable(target.id.clone()),
                                    cx,
                                );
                            }
                        })),
                )
                .children(self.edit_feedback(&field, cx));
        }

        pane
    }
}
