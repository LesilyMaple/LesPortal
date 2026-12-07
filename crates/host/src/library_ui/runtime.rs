use super::*;
use crate::{library::RuntimeCommand, main_style};
use gpui_kit::component::radio::{Radio, RadioGroup};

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

    pub(super) fn runtime_status_line(&self, package: &InstalledPackage) -> Option<Label> {
        let background = self.background_status(package)?;
        let id = &package.manifest.plugin_id;
        let active = self.active_tasks(id);
        let actions = if self.state.runtime_discoverable(id) {
            lesportal_ui::zh!("host.runtime.accepting")
        } else {
            lesportal_ui::zh!("host.runtime.paused")
        };
        Some(
            Label::new(format!(
                lesportal_ui::zh!("host.runtime.overview"),
                actions = actions,
                background = background,
                active = active
            ))
            .id("runtime-service"),
        )
    }

    fn active_tasks(&self, id: &str) -> usize {
        self.state.sessions.get(id).map_or(0, |s| {
            s.executions.iter().filter(|e| e.state.active()).count()
        })
    }

    pub(super) fn runtime_controls(
        &self,
        package: &InstalledPackage,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let id = &package.manifest.plugin_id;
        let mut pane = div().flex().flex_col().gap_3();
        if !package.enabled {
            return pane;
        }
        if let Some(policy) = &package.manifest.runtime {
            let label = match policy.mode.as_str() {
                "resident" => lesportal_ui::zh!("host.runtime.resident"),
                "scheduled" => lesportal_ui::zh!("host.runtime.scheduled"),
                _ => lesportal_ui::zh!("host.runtime.onDemand"),
            };
            pane = pane.child(
                Label::new(format!(
                    lesportal_ui::zh!("host.runtime.mode"),
                    label = label
                ))
                .id("runtime-mode"),
            );
            if self.background_status(package).is_some() {
                let grant = self
                    .state
                    .runtime
                    .choices
                    .get(&(id.clone(), "background".into()))
                    .is_some_and(|v| v == "true");
                let plugin = id.clone();
                let hash = package.content_hash.clone();
                let source = package.source.clone();
                pane = pane.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(Label::new(format!(
                            lesportal_ui::zh!("detail.policyCurrent"),
                            label = lesportal_ui::zh!("detail.backgroundPermission"),
                            current = if grant {
                                lesportal_ui::zh!("detail.granted")
                            } else {
                                lesportal_ui::zh!("detail.notGranted")
                            }
                        )))
                        .child(
                            main_style::button("runtime-background")
                                .ghost()
                                .label(if grant {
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
                                                enabled: !grant,
                                            }),
                                            cx,
                                        );
                                    }
                                })),
                        ),
                );
            }
        }
        if let Some(action) = package
            .manifest
            .actions
            .iter()
            .find(|a| a.action_id == self.action)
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
            let current_label =
                index.map_or(lesportal_ui::zh!("detail.unknownPolicy"), |i| choices[i].1);
            let plugin = id.clone();
            let action_id = action.action_id.clone();
            let hash = package.content_hash.clone();
            let policies =
                RadioGroup::horizontal("runtime-policy")
                    .selected_index(index)
                    .children(choices.iter().map(|(key, title)| {
                        Radio::new(*key).label(*title).text_size(main_style::BODY)
                    }))
                    .on_change(cx.listener(move |v, next: &usize, _, cx| {
                        if v.selected == plugin
                            && v.action == action_id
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
            pane = pane.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        Label::new(format!(
                            lesportal_ui::zh!("host.runtime.concurrency"),
                            current = current_label
                        ))
                        .id("runtime-policy-label"),
                    )
                    .child(
                        Label::new(format!(
                            lesportal_ui::zh!("detail.scope"),
                            name = package.manifest.action_title(action)
                        ))
                        .text_size(main_style::AUXILIARY)
                        .text_color(cx.theme().muted_foreground),
                    )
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
            && self.uninstall_delete_data.is_none()
            && package.pending_uninstall.is_none()
            && !self.state.pending_disables.contains(id)
            && !self.state.pending_uninstalls.contains_key(id)
            && !self
                .state
                .upgrades
                .get(id)
                .is_some_and(|s| s.phase.blocks());
        let status = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_2()
            .child(Label::new(format!(
                lesportal_ui::zh!("detail.tasks"),
                count = self.active_tasks(id)
            )))
            .when(can_control, |row| {
                row.child(
                    main_style::button("runtime-resync")
                        .ghost()
                        .label(lesportal_ui::zh!("host.runtime.sync"))
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.send(Command::Runtime(RuntimeCommand::Resync), cx)
                        })),
                )
            });
        let mut pane = div().flex().flex_col().gap_2().child(status);
        if let Some(reason) = session.and_then(|s| s.health.as_ref()) {
            pane = pane.child(
                Label::new(reason.clone())
                    .id("runtime-health")
                    .text_color(cx.theme().danger),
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
                        reason = reason
                    )
                }
            };
            pane = pane.child(Label::new(text).id("runtime-force-result"));
        }

        if !can_control {
            return pane;
        }
        if let Some(session) = session {
            for e in session.executions.iter().filter(|e| e.state.active()) {
                let plugin = id.clone();
                let execution = e.id.clone();
                pane = pane.child(
                    main_style::button(gpui_kit::SharedString::from(format!(
                        "runtime-cancel-{}",
                        e.id
                    )))
                    .outline()
                    .label(format!(
                        lesportal_ui::zh!("host.runtime.cancelExecution"),
                        e.action_id, e.id
                    ))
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
                    .map(|(e, a)| format!("{a} · {e}"))
                    .collect::<Vec<_>>()
                    .join("，");
                pane = pane
                    .child(
                        Label::new(format!(
                            lesportal_ui::zh!("host.runtime.forceImpact"),
                            target.pid,
                            details = details
                        ))
                        .id("task-force-impact")
                        .text_color(cx.theme().danger),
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
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if v.task_force_confirmation.as_ref() == Some(&target)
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
            let plugin = id.clone();
            pane = pane.child(
                main_style::button("runtime-recover")
                    .outline()
                    .label(lesportal_ui::zh!("host.runtime.resume"))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if v.selected == plugin {
                            v.send(Command::Enable(plugin.clone()), cx);
                        }
                    })),
            );
        }

        pane
    }
}
