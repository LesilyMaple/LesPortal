use super::*;
use crate::catalog::activity::{PolicyChange, RiskPolicy};
use crate::library::{ActivityCommand, RuntimeCommand};
use gpui_kit::component::radio::{Radio, RadioGroup};

impl LibraryWindow {
    pub(super) fn notify_paste_failures(&self, state: &LibraryState) {
        let Some(desktop) = &self.desktop else { return };
        for (plugin, session) in &state.sessions {
            let previous = self
                .state
                .sessions
                .get(plugin)
                .filter(|prior| prior.runtime_id == session.runtime_id);
            for (id, status) in &session.paste_notices {
                if previous.is_some_and(|s| s.paste_notices.iter().any(|(seen, _)| seen == id)) {
                    continue;
                }
                let text = match *status {
                    "clipboardChanged" => lesportal_ui::zh!("clipboard.pasteChanged"),
                    "targetUnavailable" => lesportal_ui::zh!("clipboard.pasteNoTarget"),
                    _ => lesportal_ui::zh!("clipboard.pasteRejected"),
                };
                state.activity.notify_if_enabled(plugin, || {
                    if !desktop.show_notification(lesportal_ui::zh!("clipboard.pasteTitle"), text) {
                        crate::plugin_process::host_log(format_args!(
                            "event=clipboard_paste_notice_failed execution_id={id} system_error={:?}",
                            std::io::Error::last_os_error().raw_os_error()
                        ));
                    }
                });
            }
        }
    }

    pub(super) fn sync_interaction_prompt(
        &mut self,
        state: &LibraryState,
        show_risk: bool,
        window: &mut Window,
    ) {
        let prompt = state.activity.prompt.as_ref();
        if self
            .prompt_handoff
            .as_ref()
            .is_some_and(|s| !s.done() && !s.released())
            && !show_risk
        {
            return;
        }
        if self
            .prompt_presentation
            .as_ref()
            .is_some_and(|(token, _)| prompt.is_none_or(|p| &p.token != token))
            && let Some((_, old)) = self.prompt_presentation.take()
            && let Some(desktop) = &self.desktop
        {
            desktop.dismiss_prompt(old);
        }
        if self
            .prompt_origin
            .as_ref()
            .is_some_and(|(token, _)| prompt.is_none_or(|p| &p.token != token))
            && let Some((_, origin)) = self.prompt_origin.take()
            && origin.visible()
        {
            // GPUI calls next-frame callbacks before drawing. The second
            // frame proves the first one painted the updated prompt state.
            window.on_next_frame(move |w, _| {
                w.on_next_frame(move |_, _| drop(origin));
                w.refresh();
            });
            window.refresh();
        }
        if show_risk
            && let (Some(prompt), Some(desktop)) = (prompt, &self.desktop)
            && state.packages.iter().any(|p| {
                p.manifest.plugin_id == prompt.plugin
                    && (p.manifest.foreground_window(&prompt.action).is_some()
                        || p.manifest.foreground_chord(&prompt.action).is_some()
                        || p.manifest
                            .required_features
                            .iter()
                            .chain(&p.manifest.optional_features)
                            .any(|f| f == "desktop.interaction"))
            })
        {
            self.prompt_presentation = Some((
                prompt.token.clone(),
                desktop.before_prompt(prompt.windows.chord.clone()),
            ));
        }
    }

    fn confirm_from_window(&mut self, token: &str, w: &mut Window, cx: &mut Context<Self>) {
        if self.pending.is_some() {
            return;
        }
        let origin = crate::desktop::interaction::Origin::new(w);
        let previous = self
            .prompt_presentation
            .as_ref()
            .map(|(_, p)| p.previous())
            .unwrap_or_else(crate::desktop::foreground::Previous::current);
        let source = crate::desktop::foreground::Source::confirmation(previous, origin.hwnd());
        let confirm = Command::Activity(ActivityCommand::Confirm(token.into()));
        let scoped = Command::FromSurface(Arc::downgrade(&origin), Box::new(confirm));
        self.send(
            Command::FromForeground(source.clone(), Box::new(scoped)),
            cx,
        );
        if self.pending.is_none() {
            return;
        }
        self.prompt_origin = Some((token.into(), origin));
        self.prompt_handoff = Some(source.clone());
        cx.spawn_in(w, async move |view, cx| {
            source.wait_for_release_or_finish().await;
            let _ = cx.update(|w, app| {
                view.update(app, |v, _| {
                    if v.prompt_handoff
                        .as_ref()
                        .is_some_and(|s| Arc::ptr_eq(s, &source))
                    {
                        v.prompt_handoff = None;
                        let state = v.state.clone();
                        v.sync_interaction_prompt(&state, false, w);
                    }
                })
            });
        })
        .detach();
    }
    pub(super) fn request_exit(&mut self, cx: &mut Context<Self>) {
        if self.state.activity.closing {
            if let Some(desktop) = &self.desktop {
                desktop.reveal();
            }
        } else if !self.exit_requested {
            self.send_exit_command(ActivityCommand::RequestExit, cx);
        }
    }

    fn send_exit_command(&mut self, command: ActivityCommand, cx: &mut Context<Self>) {
        self.exit_requested = !matches!(command, ActivityCommand::KeepRunning);
        // 即使已有普通操作排队，退出请求仍应按顺序交给管理线程。
        if self.commands.send(Command::Activity(command)).is_err() {
            if self.exit_requested {
                cx.quit();
            } else {
                self.local_error = Some(lesportal_ui::zh!("library.serviceEnded").into());
            }
        }
        cx.notify();
    }

    pub(super) fn activity_header(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let mut box_ = div().flex().flex_col().gap_3();
        if self.exit_requested && !self.state.activity.closing {
            box_ = box_.child(
                Label::new(lesportal_ui::zh!("host.task.checkingExit"))
                    .text_size(crate::main_style::AUXILIARY),
            );
        }
        if self.state.activity.closing {
            let active = self
                .state
                .sessions
                .values()
                .flat_map(|s| &s.executions)
                .filter(|e| e.state.active())
                .count();
            let mut panel = div()
                .id("exit-check")
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .border_1()
                .border_color(cx.theme().border)
                .child(Label::new(format!(
                    lesportal_ui::zh!("host.task.exitTitle"),
                    active = active
                )))
                .child(
                    Label::new(lesportal_ui::zh!("host.task.exitExplanation"))
                        .text_size(crate::main_style::AUXILIARY),
                );
            if self.state.activity.choosing_exit {
                panel = panel.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            crate::main_style::button("exit-keep")
                                .outline()
                                .label(lesportal_ui::zh!("task.keep"))
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.send_exit_command(ActivityCommand::KeepRunning, cx);
                                })),
                        )
                        .child(
                            crate::main_style::button("exit-after-tasks")
                                .primary()
                                .label(lesportal_ui::zh!("task.quitWait"))
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.send_exit_command(
                                        ActivityCommand::BeginExit {
                                            cancel_tasks: false,
                                        },
                                        cx,
                                    );
                                })),
                        )
                        .when(active > 0, |buttons| {
                            buttons.child(
                                crate::main_style::button("cancel-tasks-exit")
                                    .outline()
                                    .label(lesportal_ui::zh!("task.quitCancel"))
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.send_exit_command(
                                            ActivityCommand::BeginExit { cancel_tasks: true },
                                            cx,
                                        )
                                    })),
                            )
                        }),
                );
            } else if active > 0 {
                panel = panel.child(
                    Label::new(lesportal_ui::zh!("host.task.waitingForTasks"))
                        .text_size(crate::main_style::AUXILIARY),
                );
            }
            if !self.state.activity.choosing_exit
                && active == 0
                && !self.state.activity.exit_history_decision
            {
                panel = panel.child(Label::new(lesportal_ui::zh!(
                    "host.task.waitingForPluginExit"
                )));
            }
            if self.state.activity.exit_history_decision {
                let failures = &self.state.activity.exit_history_errors;
                panel = panel.child(Label::new(lesportal_ui::zh!(
                    "host.task.exitHistoryWarning"
                )));
                for (plugin, error) in &failures.sessions {
                    panel = panel.child(
                        Label::new(format!("{plugin} · {}", error.message))
                            .text_color(cx.theme().danger),
                    );
                }
                if let Some(error) = &failures.receipts {
                    panel = panel.child(
                        Label::new(format!(
                            lesportal_ui::zh!("host.task.unsavedFeedback"),
                            count = error.count,
                            reason = error.message
                        ))
                        .text_color(cx.theme().danger),
                    );
                }
                panel = panel.child(
                    crate::main_style::button("retry-exit-history")
                        .primary()
                        .label(lesportal_ui::zh!("host.task.retryExitHistory"))
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.exit_history_confirmation = None;
                            v.send_exit_command(ActivityCommand::RetryExitHistory, cx);
                        })),
                );
                if self.exit_history_confirmation.as_ref() == Some(failures) {
                    panel = panel.child(
                        crate::main_style::button("confirm-exit-without-history")
                            .danger()
                            .label(lesportal_ui::zh!("host.task.confirmWithoutHistory"))
                            .on_click(cx.listener(|v, _, _, cx| {
                                if let Some(confirmed) = v.exit_history_confirmation.take()
                                    && confirmed == v.state.activity.exit_history_errors
                                {
                                    v.send_exit_command(
                                        ActivityCommand::ExitWithoutHistory(confirmed),
                                        cx,
                                    );
                                }
                            })),
                    );
                } else {
                    panel = panel.child(
                        crate::main_style::button("review-exit-without-history")
                            .outline()
                            .label(lesportal_ui::zh!("host.task.exitWithoutHistory"))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.exit_history_confirmation =
                                    Some(v.state.activity.exit_history_errors.clone());
                                cx.notify();
                            })),
                    );
                }
            }
            for (index, target) in self.state.activity.exit_targets.iter().enumerate() {
                let description = if target.candidate {
                    lesportal_ui::zh!("host.task.exitCandidate")
                } else {
                    lesportal_ui::zh!("host.task.exitRuntime")
                };
                panel = panel.child(Label::new(format!(
                    lesportal_ui::zh!("host.task.exitTarget"),
                    description,
                    plugin = target.plugin,
                    pid = target.pid
                )));
                if let Some(error) = &target.failure {
                    panel = panel.child(Label::new(error.clone()).text_color(cx.theme().danger));
                }
                let target = target.clone();
                if self.exit_force_confirmation.as_ref() == Some(&target) {
                    panel = panel.child(Label::new(lesportal_ui::zh!("host.task.exitForceRisk")));
                    if !target.affected.is_empty() {
                        panel = panel.child(Label::new(format!(
                            lesportal_ui::zh!("host.task.exitAffected"),
                            target.affected.join("、")
                        )));
                    }
                    panel = panel.child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                crate::main_style::button("exit-continue-waiting")
                                    .outline()
                                    .label(lesportal_ui::zh!("host.task.continueWaiting"))
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.exit_force_confirmation = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                crate::main_style::button("exit-confirm-force")
                                    .outline()
                                    .label(lesportal_ui::zh!("host.task.confirmExitForce"))
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if v.exit_force_confirmation.take().as_ref()
                                            == Some(&target)
                                        {
                                            v.send_exit_command(
                                                ActivityCommand::ForceExit(target.clone()),
                                                cx,
                                            );
                                        }
                                    })),
                            ),
                    );
                } else {
                    panel = panel.child(
                        crate::main_style::button(("exit-review-force", index))
                            .outline()
                            .label(lesportal_ui::zh!("host.task.reviewExitForce"))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.exit_force_confirmation = Some(target.clone());
                                cx.notify();
                            })),
                    );
                }
            }
            box_ = box_.child(panel);
        }
        if let Some(p) = self
            .state
            .activity
            .prompt
            .as_ref()
            .filter(|p| !p.is_panel())
        {
            let token = p.token.clone();
            let decline = token.clone();
            box_ = box_.child(
                div()
                    .id("risk-prompt")
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .border_1()
                    .border_color(cx.theme().danger)
                    .child(Label::new(lesportal_ui::zh!("task.risk")).text_lg())
                    .child(Label::new(format!(
                        "{} / {} · {}",
                        p.plugin,
                        p.action_label(&self.state),
                        p.scope()
                    )))
                    .child(
                        Label::new(lesportal_ui::zh!("host.task.riskScope"))
                            .text_size(crate::main_style::AUXILIARY),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                crate::main_style::button("risk-dismiss")
                                    .outline()
                                    .label(lesportal_ui::zh!("palette.cancel"))
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        v.send(
                                            Command::Activity(ActivityCommand::Dismiss(
                                                decline.clone(),
                                            )),
                                            cx,
                                        )
                                    })),
                            )
                            .child(
                                crate::main_style::button("risk-allow-once")
                                    .primary()
                                    .label(lesportal_ui::zh!("palette.confirm"))
                                    .on_click(cx.listener(move |v, _, w, cx| {
                                        v.confirm_from_window(&token, w, cx)
                                    })),
                            ),
                    ),
            );
        }
        box_
    }

    pub(super) fn risk_controls(
        &self,
        p: &InstalledPackage,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let plugin = p.manifest.plugin_id.clone();
        let risk = self
            .state
            .activity
            .prefs
            .get(&plugin)
            .map_or_else(RiskPolicy::default, |prefs| prefs.risk);
        let choices = [
            (RiskPolicy::Allow, lesportal_ui::zh!("host.task.allow")),
            (RiskPolicy::Confirm, lesportal_ui::zh!("task.riskConfirm")),
            (RiskPolicy::Deny, lesportal_ui::zh!("host.task.deny")),
        ];
        let index = choices.iter().position(|(value, _)| *value == risk);
        let current = index.map_or(lesportal_ui::zh!("detail.unknownPolicy"), |i| choices[i].1);
        let hash = p.content_hash.clone();
        let source = p.source.clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Label::new(format!(
                lesportal_ui::zh!("detail.policyCurrent"),
                label = lesportal_ui::zh!("host.task.riskPolicy"),
                current = current
            )))
            .child(
                RadioGroup::horizontal("risk-policy")
                    .selected_index(index)
                    .children(choices.iter().map(|(value, title)| {
                        Radio::new(value.as_str())
                            .label(*title)
                            .text_size(crate::main_style::BODY)
                    }))
                    .on_change(cx.listener(move |v, next: &usize, _, cx| {
                        if v.selected == plugin
                            && index != Some(*next)
                            && let Some((value, _)) = choices.get(*next)
                        {
                            v.send(
                                Command::Activity(ActivityCommand::SetPolicy {
                                    plugin: plugin.clone(),
                                    hash: hash.clone(),
                                    source: source.clone(),
                                    change: PolicyChange::Risk(*value),
                                }),
                                cx,
                            );
                        }
                    })),
            )
    }

    pub(super) fn activity_controls(
        &self,
        p: &InstalledPackage,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let id = &p.manifest.plugin_id;
        let days = self
            .state
            .activity
            .prefs
            .get(id)
            .map_or(0, |p| p.detail_days);
        let choices = [
            (0, lesportal_ui::zh!("task.metadata")),
            (1, lesportal_ui::zh!("host.task.detailDay")),
            (7, lesportal_ui::zh!("host.task.detailWeek")),
            (30, lesportal_ui::zh!("host.task.detailMonth")),
        ];
        let index = choices.iter().position(|(n, _)| *n == days);
        let plugin = id.clone();
        let hash = p.content_hash.clone();
        let source = p.source.clone();
        let days_row = RadioGroup::horizontal("history-policy")
            .selected_index(index)
            .children(choices.iter().map(|(_, label)| {
                Radio::new(*label)
                    .label(*label)
                    .text_size(crate::main_style::BODY)
            }))
            .on_change(cx.listener(move |v, next: &usize, _, cx| {
                if v.selected == plugin
                    && index != Some(*next)
                    && let Some((days, _)) = choices.get(*next)
                {
                    v.send(
                        Command::Activity(ActivityCommand::SetPolicy {
                            plugin: plugin.clone(),
                            hash: hash.clone(),
                            source: source.clone(),
                            change: PolicyChange::Retention(*days),
                        }),
                        cx,
                    );
                }
            }));
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                Label::new(lesportal_ui::zh!("host.task.detailRetention"))
                    .text_size(crate::main_style::AUXILIARY),
            )
            .child(days_row);
        if !self.action.is_empty()
            && let Some(a) = p
                .manifest
                .actions
                .iter()
                .find(|a| a.action_id == self.action)
        {
            let bound = self
                .state
                .activity
                .bindings
                .iter()
                .find(|b| b.plugin == *id && b.action == a.action_id && b.config.is_none());
            let plugin = id.clone();
            let action = a.action_id.clone();
            let id2 = plugin.clone();
            let a2 = action.clone();
            panel = panel
                .child(Label::new(format!(
                    lesportal_ui::zh!("host.task.shortcut"),
                    p.manifest.action_title(a),
                    bound
                        .map(|b| b.key.as_str())
                        .unwrap_or(lesportal_ui::zh!("task.noBinding"))
                )))
                .child(
                    crate::main_style::input(&self.chord_input)
                        .aria_label(lesportal_ui::zh!("host.task.keyExample")),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            crate::main_style::button("bind-action")
                                .outline()
                                .label(lesportal_ui::zh!("palette.bind"))
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    let key = v.chord_input.read(cx).value().to_string();
                                    v.send(
                                        Command::Activity(ActivityCommand::Bind {
                                            plugin: plugin.clone(),
                                            action: action.clone(),
                                            key: Some(key),
                                        }),
                                        cx,
                                    )
                                })),
                        )
                        .child(
                            crate::main_style::button("unbind-action")
                                .ghost()
                                .label(lesportal_ui::zh!("host.task.removeBinding"))
                                .disabled(bound.is_none())
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.send(
                                        Command::Activity(ActivityCommand::Bind {
                                            plugin: id2.clone(),
                                            action: a2.clone(),
                                            key: None,
                                        }),
                                        cx,
                                    )
                                })),
                        ),
                );
        }
        for e in &self.key_errors {
            panel = panel.child(
                Label::new(e.clone())
                    .text_size(crate::main_style::AUXILIARY)
                    .text_color(cx.theme().danger),
            );
        }
        for (i, b) in self
            .state
            .activity
            .bindings
            .iter()
            .filter(|b| b.plugin == *id && self.state.binding_input(b).is_none())
            .enumerate()
        {
            panel = panel.child(
                div()
                    .id(("unavailable-binding", i))
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Label::new(format!(
                            lesportal_ui::zh!("host.task.inactiveBinding"),
                            b.key, b.action
                        ))
                        .text_size(crate::main_style::AUXILIARY),
                    )
                    .child(self.remove_saved_binding(b, cx)),
            );
        }
        panel
    }
    pub(super) fn remove_saved_binding(
        &self,
        b: &crate::catalog::activity::Binding,
        cx: &mut Context<Self>,
    ) -> Button {
        let target = crate::library::TargetId {
            plugin: b.plugin.clone(),
            action: b.action.clone(),
            config: b.config.clone(),
        };
        crate::main_style::button(format!("remove-saved-binding-{:?}", target))
            .ghost()
            .label(lesportal_ui::zh!("host.task.removeBinding"))
            .on_click(cx.listener(move |v, _, _, cx| {
                v.send(
                    Command::Panel(crate::library::PanelCommand::Bind {
                        target: target.clone(),
                        key: None,
                        expected_contract: None,
                        reply: None,
                    }),
                    cx,
                );
            }))
    }
    fn choose_output(&mut self, execution: Option<String>, cx: &mut Context<Self>) {
        if self.picking || self.pending.is_some() {
            return;
        }
        self.picking = true;
        cx.notify();
        let filter = self.state.activity.filter.clone();
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                if execution.is_some() {
                    lesportal_ui::zh!("host.task.deliverDirectory")
                } else {
                    lesportal_ui::zh!("host.task.diagnosticDirectory")
                }
                .into(),
            ),
        });
        cx.spawn(async move |v, cx| {
            let result = selection.await;
            let _ = v.update(cx, |v, cx| {
                v.picking = false;
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            let cmd = match execution {
                                Some(execution) => ActivityCommand::Deliver {
                                    execution,
                                    directory: Some(path),
                                },
                                None => ActivityCommand::Export(filter, path),
                            };
                            v.send(Command::Activity(cmd), cx);
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => {
                        v.local_error = Some(lesportal_ui::zh!("host.task.directoryFailed").into())
                    }
                }
                cx.notify()
            });
        })
        .detach();
    }
    pub(super) fn task_center(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let a = &self.state.activity;
        let mut panel = div().flex().flex_col().gap_3();
        if let Some(error) = &a.history_read_error {
            panel = panel
                .child(
                    Label::new(format!(
                        lesportal_ui::zh!("host.task.historyReadError"),
                        reason = error
                    ))
                    .text_color(cx.theme().danger),
                )
                .child(
                    crate::main_style::button("retry-activity-read")
                        .outline()
                        .label(lesportal_ui::zh!("host.runtime.sync"))
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.send(Command::Runtime(RuntimeCommand::Resync), cx)
                        })),
                );
        }
        let mut filters = div().flex().flex_wrap().gap_2().child(
            crate::main_style::button("tasks-all")
                .outline()
                .selected(a.filter.is_none())
                .toggled(a.filter.is_none())
                .label(lesportal_ui::zh!("task.all"))
                .on_click(cx.listener(|v, _, _, cx| {
                    v.send(Command::Activity(ActivityCommand::Filter(None)), cx)
                })),
        );
        for (i, p) in self
            .state
            .packages
            .iter()
            .chain(&self.state.retained)
            .enumerate()
        {
            let id = p.manifest.plugin_id.clone();
            filters = filters.child(
                crate::main_style::button(("task-filter", i))
                    .outline()
                    .selected(a.filter.as_ref() == Some(&id))
                    .toggled(a.filter.as_ref() == Some(&id))
                    .label(p.manifest.name.clone())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.send(
                            Command::Activity(ActivityCommand::Filter(Some(id.clone()))),
                            cx,
                        )
                    })),
            );
        }
        let current_page = a.failed_feedback_page;
        filters = filters.child(
            crate::main_style::button("task-feedback-failures")
                .outline()
                .selected(current_page.is_some())
                .toggled(current_page.is_some())
                .label(lesportal_ui::zh!("feedback.failedFilter"))
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.send(
                        Command::Activity(ActivityCommand::FailedFeedbackPage(
                            if current_page.is_some() {
                                None
                            } else {
                                Some(0)
                            },
                        )),
                        cx,
                    );
                })),
        );
        if let Some(page) = current_page {
            filters = filters
                .child(
                    crate::main_style::button("feedback-prev-page")
                        .outline()
                        .disabled(page == 0)
                        .label(lesportal_ui::zh!("feedback.previousPage"))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.send(
                                Command::Activity(ActivityCommand::FailedFeedbackPage(Some(
                                    page.saturating_sub(1),
                                ))),
                                cx,
                            );
                        })),
                )
                .child(
                    crate::main_style::button("feedback-next-page")
                        .outline()
                        .disabled(!a.more_failed_feedback)
                        .label(lesportal_ui::zh!("feedback.nextPage"))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.send(
                                Command::Activity(ActivityCommand::FailedFeedbackPage(Some(
                                    page.saturating_add(1),
                                ))),
                                cx,
                            );
                        })),
                );
        }
        panel = panel.child(filters).child(
            crate::main_style::button("export-report")
                .outline()
                .label(lesportal_ui::zh!("task.export"))
                .on_click(cx.listener(|v, _, _, cx| v.choose_output(None, cx))),
        );
        if let Some(id) = a.filter.clone() {
            if self.clear_for.as_ref() == Some(&id) {
                panel = panel.child(
                    crate::main_style::button("confirm-clear")
                        .outline()
                        .label(lesportal_ui::zh!("host.task.clearConfirmation"))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.clear_for = None;
                            v.send(Command::Activity(ActivityCommand::Clear(id.clone())), cx)
                        })),
                );
            } else {
                panel = panel.child(
                    crate::main_style::button("clear-history")
                        .ghost()
                        .label(lesportal_ui::zh!("task.clear"))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.clear_for = Some(id.clone());
                            cx.notify()
                        })),
                );
            }
        }
        panel = panel.child(
            Label::new(format!(
                lesportal_ui::zh!("task.displayedCount"),
                a.tasks.len()
            ))
            .text_size(crate::main_style::AUXILIARY),
        );
        if a.tasks.is_empty() {
            panel = panel.child(
                Label::new(lesportal_ui::zh!("task.empty")).text_size(crate::main_style::AUXILIARY),
            );
        }
        for task in a.tasks.iter() {
            let mut row = div()
                .id(format!("task-{}", task.id))
                .flex()
                .flex_col()
                .gap_1()
                .border_t_1()
                .border_color(cx.theme().border)
                .py_2()
                .child(Label::new(format!(
                    "{} / {}   {}",
                    task.plugin, task.action, task.status
                )))
                .child(
                    Label::new(format!(
                        lesportal_ui::zh!("host.task.executionTime"),
                        task.id, task.timestamp
                    ))
                    .text_size(crate::main_style::AUXILIARY),
                );
            if let Some(config) = &task.config {
                if let Some(named) = self
                    .state
                    .packages
                    .iter()
                    .chain(&self.state.retained)
                    .find(|p| p.manifest.plugin_id == task.plugin)
                    .and_then(|p| {
                        p.named_configs
                            .iter()
                            .find(|c| &c.id == config && c.action == task.action)
                    })
                {
                    row = row.child(
                        Label::new(format!(lesportal_ui::zh!("task.namedConfig"), named.name))
                            .text_size(crate::main_style::AUXILIARY),
                    );
                }
                row = row.child(
                    Label::new(format!(
                        lesportal_ui::zh!("host.task.configurationId"),
                        config = config
                    ))
                    .text_size(crate::main_style::AUXILIARY),
                );
            }
            let result_current = task.session_feedback_current();
            let execution = self
                .state
                .sessions
                .get(&task.plugin)
                .into_iter()
                .flat_map(|s| &s.executions)
                .chain(self.state.previous.get(&task.plugin).into_iter().flatten())
                .find(|e| result_current && e.id == task.id && e.result_current());
            if let Some(execution) = execution {
                row = row.child(feedback::task_result(execution, cx));
            } else if !result_current && task.status == "已完成" {
                row = row.child(Label::new(lesportal_ui::zh!("feedback.historyExpired")));
            }
            if let Some(parent) = &task.parent {
                row = row.child(
                    Label::new(format!(
                        lesportal_ui::zh!("host.task.parentExecution"),
                        task.root,
                        parent = parent
                    ))
                    .text_size(crate::main_style::AUXILIARY),
                );
            }
            if let Some(code) = &task.code {
                row = row.child(Label::new(code.clone()).text_size(crate::main_style::AUXILIARY));
            }
            if let Some(force) = &task.force_stop {
                row = row.child(
                    Label::new(format!(
                        lesportal_ui::zh!("host.task.forceEvidence"),
                        runtime = force.runtime,
                        generation = force.generation,
                        pid = force.pid,
                    ))
                    .text_size(crate::main_style::AUXILIARY),
                );
            }
            if task.detail_current() {
                let expanded = a.detail_id.as_deref() == Some(&task.id);
                let selection = (!expanded).then(|| task.id.clone());
                row = row.child(
                    crate::main_style::button(format!("task-detail-{}", task.id))
                        .ghost()
                        .label(if expanded {
                            lesportal_ui::zh!("task.collapseDetail")
                        } else {
                            lesportal_ui::zh!("task.showDetail")
                        })
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.send(
                                Command::Activity(ActivityCommand::TaskDetail(selection.clone())),
                                cx,
                            );
                        })),
                );
                if let Some(detail) = &task.detail {
                    row = row
                        .child(Label::new(detail.clone()).text_size(crate::main_style::AUXILIARY));
                }
            }
            let id = task.id.clone();
            use crate::catalog::activity::{FeedbackChannel, FeedbackStatus};
            if task.copy_status == FeedbackStatus::UnsupportedText {
                row = row.child(Label::new(lesportal_ui::zh!("feedback.copyUnsupported")));
            } else if task.copy_status == FeedbackStatus::ClearedWithoutCopy {
                row = row.child(Label::new(lesportal_ui::zh!("feedback.copyCleared")));
            }
            for (channel, failed, label) in [
                (
                    FeedbackChannel::Copy,
                    task.channel_failed(FeedbackChannel::Copy),
                    lesportal_ui::zh!("feedback.retryCopy"),
                ),
                (
                    FeedbackChannel::Window,
                    task.window_failed,
                    lesportal_ui::zh!("feedback.retryWindow"),
                ),
                (
                    FeedbackChannel::Notification,
                    task.notification_failed,
                    lesportal_ui::zh!("feedback.retryNotification"),
                ),
            ] {
                if failed {
                    let execution = task.id.clone();
                    let plugin = task.plugin.clone();
                    row = row.child(
                        crate::main_style::button(format!("retry-{channel:?}-{execution}"))
                            .outline()
                            .label(label)
                            .disabled(
                                self.feedback_retried
                                    .contains(&(execution.clone(), channel))
                                    || self
                                        .feedback_loading
                                        .contains(&(execution.clone(), channel)),
                            )
                            .on_click(cx.listener(move |v, _, window, cx| {
                                v.retry_feedback(&plugin, &execution, channel, window, cx)
                            })),
                    );
                }
            }
            if task.delivery == "delivered" {
                row = row.child(
                    Label::new(lesportal_ui::zh!("task.delivered"))
                        .text_size(crate::main_style::AUXILIARY),
                );
            } else if matches!(task.delivery.as_str(), "failed" | "delivering") {
                row = row.child(
                    crate::main_style::button("retry-delivery")
                        .outline()
                        .label(lesportal_ui::zh!("task.retry"))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.send(
                                Command::Activity(ActivityCommand::Deliver {
                                    execution: id.clone(),
                                    directory: None,
                                }),
                                cx,
                            )
                        })),
                );
            } else if task.status == "已完成"
                && execution.is_some_and(|e| matches!(e.state, ExecutionState::Succeeded(_)))
            {
                row = row.child(
                    crate::main_style::button("deliver-result")
                        .outline()
                        .label(lesportal_ui::zh!("task.saveFile"))
                        .on_click(
                            cx.listener(move |v, _, _, cx| v.choose_output(Some(id.clone()), cx)),
                        ),
                );
            }
            panel = panel.child(row);
        }
        if !a.events.is_empty() {
            panel = panel.child(Label::new(lesportal_ui::zh!("task.diagnostics")).text_lg());
        }
        for (i, e) in a.events.iter().enumerate() {
            let mut row = div()
                .id(("diagnostic-event", i))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    Label::new(format!(
                        "{} · {} · {} · {} · {}",
                        e.time, e.plugin, e.origin, e.level, e.code
                    ))
                    .text_size(crate::main_style::AUXILIARY),
                );
            if let Some(id) = &e.execution {
                row = row.child(
                    Label::new(format!(lesportal_ui::zh!("host.task.executionId"), id = id))
                        .text_size(crate::main_style::AUXILIARY),
                );
            }
            panel = panel.child(row);
        }
        panel
    }
}
