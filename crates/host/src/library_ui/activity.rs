mod clear_history;
mod filters;
mod rows;
use super::*;
use crate::catalog::activity::{PolicyChange, RiskPolicy, TaskRow};
use crate::catalog::ai::AI_SERVICE;
use crate::library::ActivityCommand;
use crate::session::Execution;
use filters::{TaskStatus, TaskView};
use std::collections::HashMap;

use lesportal_ui::{design, zh};

// Stop at the requested ID. A later row can reuse the scanned prefix, while
// a single live result need not index the entire archive. Never cache expiry.
fn plugin_executions<'a>(
    state: &'a LibraryState,
    plugin: &str,
) -> impl FnMut(&str) -> Option<&'a Execution> {
    let mut by_id = HashMap::new();
    let mut remaining = state
        .sessions
        .get(plugin)
        .into_iter()
        .flat_map(|s| &s.executions)
        .chain(state.previous.get(plugin).into_iter().flatten())
        .filter(|e| e.result.is_some());
    move |id| {
        if let Some(&execution) = by_id.get(id) {
            return Some(execution);
        }
        for execution in remaining.by_ref() {
            // The live session precedes archived generations.
            by_id.entry(execution.id.as_str()).or_insert(execution);
            if execution.id == id {
                return Some(execution);
            }
        }
        None
    }
}

struct TaskSource<'a> {
    name: std::borrow::Cow<'a, str>,
    package: Option<&'a InstalledPackage>,
}

impl<'a> TaskSource<'a> {
    fn resolve(state: &'a LibraryState, id: &str) -> Self {
        let mut packages = state.packages.iter().chain(&state.retained);
        let package = packages.clone().find(|p| p.manifest.plugin_id == id);
        let name = if id == AI_SERVICE {
            zh!("host.ai.title").into()
        } else if let Some(package) = package {
            let name = &package.manifest.name;
            if packages.any(|p| p.manifest.plugin_id != id && p.manifest.name == *name) {
                format!("{name} · {id}").into()
            } else {
                name.as_str().into()
            }
        } else {
            zh!("feedback.removed").into()
        };
        Self { name, package }
    }

    fn action_title(&self, plugin: &str, action: &str) -> Option<&'a str> {
        if plugin == AI_SERVICE {
            return match action {
                lesportal_protocol::AI_CAPABILITY => Some(zh!("host.ai.generate")),
                "ai.models" => Some(zh!("host.ai.listModels")),
                "ai.verify" => Some(zh!("host.ai.verifyTitle")),
                _ => None,
            };
        }
        let manifest = &self.package?.manifest;
        let definition = manifest.actions.iter().find(|a| a.action_id == action)?;
        let title = manifest.action_title(definition);
        (title != self.name.as_ref() && title != action).then_some(title)
    }
}

pub(super) fn plugin_name(state: &LibraryState, id: &str) -> String {
    TaskSource::resolve(state, id).name.into_owned()
}

pub(super) fn task_names(state: &LibraryState, plugin: &str, action: &str) -> String {
    let source = TaskSource::resolve(state, plugin);
    match source.action_title(plugin, action) {
        Some(title) => format!("{} · {title}", source.name),
        None => source.name.into_owned(),
    }
}

pub(super) fn failure_text(code: &str) -> &'static str {
    match code {
        "WINDOW_NOT_FOREGROUND"
        | "WINDOW_ACTIVATION_TIMEOUT"
        | "WINDOW_FOREGROUND_FAILED"
        | "WINDOW_REFOCUS_FAILED"
        | "WINDOW_FOCUS_FAILED"
        | "WINDOW_ACTIVATE"
        | "FOREGROUND_DENIED"
        | "FOREGROUND_TIMEOUT"
        | "FOREGROUND_UNAVAILABLE" => {
            zh!("host.task.activate")
        }
        "WINDOW_OPEN_FAILED" | "WINDOW_UNAVAILABLE" | "PANEL_UNAVAILABLE" => zh!("hint.windowOpen"),
        "WINDOW_BUSY" => zh!("hint.windowBusy"),
        "TOPMOST_OTHER_OWNER" => zh!("host.topmost.otherOwner"),
        "TOPMOST_PIN_PENDING" => zh!("host.topmost.pending"),
        "TOPMOST_RELEASE_PREVIOUS" | "TOPMOST_VERIFY_PREVIOUS" => zh!("host.topmost.releaseFailed"),
        "TOPMOST_USER_SCOPE"
        | "TOPMOST_FIND_PREVIOUS"
        | "TOPMOST_MARK_PIN"
        | "TOPMOST_UNMARK_PIN" => {
            zh!("host.topmost.trackingFailed")
        }
        "TOPMOST_VERIFY_TOPMOST" | "TOPMOST_UNCONFIRMED" | "TOPMOST_READ_WINDOW_STYLE" => {
            zh!("hint.topmostCheck")
        }
        "TOPMOST_SET_WINDOW_POS" | "TOPMOST_UNSUPPORTED_WINDOW" => zh!("hint.topmostChange"),
        "TOPMOST_PERMISSION" | "INTERACTION_DENIED" => zh!("hint.denied"),
        "INTERACTION_BUSY" => zh!("hint.desktopBusy"),
        "CAPTURE_FAILED"
        | "CAPTURE_DC_FAILED"
        | "CAPTURE_BITMAP_FAILED"
        | "CAPTURE_UNAVAILABLE"
        | "WINDOW_POSITION_FAILED"
        | "INTERACTION_NOT_READY"
        | "INTERACTION_UNAVAILABLE"
        | "DISPLAY_UNAVAILABLE"
        | "FOREGROUND_NO_DESKTOP" => zh!("host.task.captureFailed"),
        "SELECTION_OFFSCREEN" | "SELECTION_TOO_SMALL" => zh!("hint.captureArea"),
        "CONTROL_SPACE_REQUIRED" => zh!("hint.captureSpace"),
        "LONG_FIRST_FRAME_FAILED" | "LONG_CAPTURE_FAILED" | "LONG_PREVIEW_FAILED" => {
            zh!("hint.longCapture")
        }
        "RECORDING_START_FAILED" => zh!("hint.recordStart"),
        "RECORDING_CAPTURE_FAILED" => zh!("hint.recordCapture"),
        "RECORDING_FINALIZE_FAILED" => zh!("hint.recordFinalize"),
        "RECORDING_PREVIEW_FAILED" => zh!("hint.recordPreview"),
        "WEB_OPEN_FAILED" => zh!("hint.openWeb"),
        "FILE_REVEAL_FAILED" | "FOLDER_OPEN_FAILED" => zh!("hint.openPath"),
        "SCRIPT_ALREADY_RUNNING" => zh!("hint.busy"),
        "SCRIPT_NONZERO_EXIT" => zh!("hint.scriptExit"),
        "INTERPRETER_MISSING" => zh!("hint.interpreter"),
        "CHORD_SEND_INPUT"
        | "CHORD_RELEASE_INPUT"
        | "CHORD_CONFIRM_INPUT_DISPATCH"
        | "CHORD_NOT_SENT" => zh!("hint.chordCheck"),
        "DISPATCH_FAILED" | "PLUGIN_FAILED" | "ACTION_UNAVAILABLE" => {
            zh!("host.task.pluginUnavailable")
        }
        "FORCE_STOPPED" => zh!("host.task.stopped"),
        "OUTCOME_UNKNOWN" | "PROCESS_EXITED" | "HOST_RESTARTED" => zh!("host.task.unknown"),
        code if code.starts_with("AI_") => crate::library::ai_error_hint(code),
        _ => zh!("host.task.failed"),
    }
}

impl LibraryWindow {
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
                        || prompt.windows.foreground.is_some()
                        || p.manifest
                            .required_features
                            .iter()
                            .chain(&p.manifest.optional_features)
                            .any(|f| f == "desktop.interaction"))
            })
        {
            self.prompt_presentation = Some((
                prompt.token.clone(),
                desktop.before_prompt(prompt.windows.foreground.clone()),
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
        self.send(Command::from_desktop(Some(source.clone()), scoped), cx);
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
        if !self.state.activity.closing
            && (self.guard_page_leave(cx)
                || self.guard_script_leave(super::script_settings::Leave::Exit, cx))
        {
            if let Some(desktop) = &self.desktop {
                desktop.reveal();
            }
            return;
        }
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
        if !self.exit_requested {
            self.cancel_platform_restart();
        }
        // 即使已有普通操作排队，退出请求仍应按顺序交给管理线程。
        if self.commands.send(Command::Activity(command)).is_err() {
            self.cancel_platform_restart();
            if self.exit_requested {
                cx.quit();
            } else {
                self.local_error = Some(lesportal_ui::zh!("library.serviceEnded").into());
            }
        }
        cx.notify();
    }

    pub(super) fn activity_header(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let mut box_ = design::group();
        if self.platform.restart_queued {
            let reminder = if self.state.activity.choosing_exit {
                lesportal_ui::zh!("platform.restartChoice")
            } else {
                lesportal_ui::zh!("platform.restarting")
            };
            box_ = box_.child(
                design::body(Label::new(reminder), self.manager.text_scale).whitespace_normal(),
            );
        }
        if self.exit_requested && !self.state.activity.closing {
            box_ = box_.child(design::auxiliary(
                Label::new(lesportal_ui::zh!("host.task.checkingExit")),
                self.manager.text_scale,
            ));
        }
        if self.state.activity.closing {
            let active = self
                .state
                .sessions
                .values()
                .flat_map(|s| &s.executions)
                .filter(|e| e.state.active())
                .count()
                + self.state.ai_running;
            let mut panel = self
                .surfaces
                .card(cx)
                .id("exit-check")
                .child(design::card_title(
                    Label::new(format!(
                        lesportal_ui::zh!("host.task.exitTitle"),
                        active = active
                    )),
                    self.manager.text_scale,
                ))
                .child(design::auxiliary(
                    Label::new(lesportal_ui::zh!("host.task.exitExplanation")),
                    self.manager.text_scale,
                ));
            if self.state.activity.choosing_exit {
                panel = panel.child(
                    design::actions()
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
                panel = panel.child(design::auxiliary(
                    Label::new(lesportal_ui::zh!("host.task.waitingForTasks")),
                    self.manager.text_scale,
                ));
            }
            if !self.state.activity.choosing_exit
                && active == 0
                && !self.state.activity.exit_history_decision
            {
                panel = panel.child(design::body(
                    Label::new(lesportal_ui::zh!("host.task.waitingForPluginExit")),
                    self.manager.text_scale,
                ));
            }
            if self.state.activity.exit_history_decision {
                let failures = &self.state.activity.exit_history_errors;
                panel = panel.child(design::body(
                    Label::new(lesportal_ui::zh!("host.task.exitHistoryWarning")),
                    self.manager.text_scale,
                ));
                for (plugin, error) in &failures.sessions {
                    panel = panel.child(design::error(
                        format!("{plugin} · {}", error.message),
                        self.manager.text_scale,
                        cx,
                    ));
                }
                if let Some(error) = &failures.receipts {
                    panel = panel.child(design::error(
                        format!(
                            lesportal_ui::zh!("host.task.unsavedFeedback"),
                            count = error.count,
                            reason = error.message
                        ),
                        self.manager.text_scale,
                        cx,
                    ));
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
                panel = panel.child(design::body(
                    Label::new(format!(
                        lesportal_ui::zh!("host.task.exitTarget"),
                        description,
                        plugin = target.plugin,
                        pid = target.pid
                    )),
                    self.manager.text_scale,
                ));
                if let Some(error) = &target.failure {
                    panel = panel.child(design::error(error.clone(), self.manager.text_scale, cx));
                }
                let target = target.clone();
                if self.exit_force_confirmation.as_ref() == Some(&target) {
                    panel = panel.child(design::body(
                        Label::new(lesportal_ui::zh!("host.task.exitForceRisk")),
                        self.manager.text_scale,
                    ));
                    if !target.affected.is_empty() {
                        panel = panel.child(design::body(
                            Label::new(format!(
                                lesportal_ui::zh!("host.task.exitAffected"),
                                target.affected.join("、")
                            )),
                            self.manager.text_scale,
                        ));
                    }
                    panel = panel.child(
                        design::actions()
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
            let (heading, notice, allow) = if p.is_ai_request() {
                (
                    zh!("host.ai.requestTitle"),
                    zh!("host.ai.requestNotice"),
                    zh!("host.ai.sendOnce"),
                )
            } else {
                (
                    zh!("task.risk"),
                    zh!("host.task.riskScope"),
                    zh!("palette.confirm"),
                )
            };
            box_ = box_.child(
                self.surfaces
                    .card(cx)
                    .id("risk-prompt")
                    .border_color(cx.theme().danger)
                    .child(design::card_title(
                        Label::new(heading),
                        self.manager.text_scale,
                    ))
                    .child(
                        design::body(
                            Label::new(format!(
                                "{} / {} · {}",
                                plugin_name(&self.state, &p.plugin),
                                p.action_label(&self.state),
                                p.scope()
                            )),
                            self.manager.text_scale,
                        )
                        .whitespace_normal(),
                    )
                    .child(
                        design::auxiliary(Label::new(notice), self.manager.text_scale)
                            .whitespace_normal(),
                    )
                    .child(
                        design::actions()
                            .child(
                                crate::main_style::button("risk-dismiss")
                                    .outline()
                                    .label(lesportal_ui::zh!("palette.cancel"))
                                    .disabled(self.pending.is_some())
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
                                    .label(allow)
                                    .disabled(self.pending.is_some())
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
        let busy = self.pending.is_some();
        let hash = p.content_hash.clone();
        let source = p.source.clone();
        design::field()
            .child(design::body(
                Label::new(lesportal_ui::zh!("host.task.riskPolicy")),
                self.manager.text_scale,
            ))
            .when(index.is_none(), |d| {
                d.child(design::body(
                    Label::new(lesportal_ui::zh!("detail.unknownPolicy")),
                    self.manager.text_scale,
                ))
            })
            .child(
                design::radio_group("risk-policy")
                    .selected_index(index)
                    .disabled(busy)
                    .children(choices.iter().map(|(value, title)| {
                        design::radio_with_disabled(
                            value.as_str(),
                            *title,
                            self.manager.text_scale,
                            busy,
                        )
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
        let busy = self.pending.is_some();
        let days_row = design::radio_group("history-policy")
            .selected_index(index)
            .disabled(busy)
            .children(choices.iter().map(|(_, label)| {
                design::radio_with_disabled(*label, *label, self.manager.text_scale, busy)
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
        let mut panel = design::field()
            .child(design::auxiliary(
                Label::new(lesportal_ui::zh!("host.task.detailRetention")),
                self.manager.text_scale,
            ))
            .child(days_row);
        for e in &self.key_errors {
            panel = panel.child(design::error(e.clone(), self.manager.text_scale, cx));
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
                design::form_row()
                    .flex_wrap()
                    .id(("unavailable-binding", i))
                    .child(design::auxiliary(
                        Label::new(format!(
                            lesportal_ui::zh!("host.task.inactiveBinding"),
                            b.key, b.action
                        )),
                        self.manager.text_scale,
                    ))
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
            .disabled(self.pending.is_some())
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
    pub(super) fn task_center(&self, window: &mut Window, cx: &mut Context<Self>) -> gpui_kit::Div {
        let a = &self.state.activity;
        let scale = self.manager.text_scale;
        let view = window.use_keyed_state("task-view", cx, |_, _| TaskView::default());
        let diagnostics = view.read(cx).diagnostics();
        let mut panel = design::group();
        let warning = self.state.storage_warning;
        let messages = [
            (warning.records_pending, zh!("host.task.recordsPending")),
            (warning.receipts_pending, zh!("host.task.receiptsPending")),
            (warning.diagnostics_lost, zh!("host.task.diagnosticsLost")),
            (warning.panel_log_lost, zh!("host.task.panelLogLost")),
        ];
        let warnings: Vec<_> = messages
            .into_iter()
            .filter_map(|(active, text)| active.then_some(text))
            .collect();
        if !warnings.is_empty() {
            panel = panel.child(design::feedback_row(
                design::FeedbackTone::Warning,
                warnings.join(" "),
                scale,
                cx,
            ));
        }
        if let Some(summary) = &self.hint_summary {
            let displayed = summary.count;
            let text = format!(
                zh!("host.task.hintSummary"),
                count = summary.count,
                latest = summary.latest
            );
            panel = panel.child(
                design::feedback_row(design::FeedbackTone::Information, text, scale, cx).child(
                    crate::main_style::button("dismiss-hint-summary")
                        .outline()
                        .label(zh!("host.task.dismissHints"))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if view
                                .hint_summary
                                .as_ref()
                                .is_some_and(|s| s.count == displayed)
                            {
                                view.hint_summary = None;
                            }
                            cx.notify();
                        })),
                ),
            );
        }
        if let Some(error) = &a.history_read_error {
            panel = panel
                .child(design::error(
                    if diagnostics {
                        format!(
                            lesportal_ui::zh!("host.task.historyReadError"),
                            reason = error
                        )
                    } else {
                        zh!("host.task.readFailed").into()
                    },
                    scale,
                    cx,
                ))
                .child(self.resync_tasks_button(cx));
        }
        let status = view.read(cx).status(self);
        let filtered = status != TaskStatus::All || a.filter.is_some();
        let rows: Vec<_> = a
            .tasks
            .iter()
            .filter(|task| status.matches(task, self))
            .collect();
        let mut sources = HashMap::new();
        panel = panel.child(self.task_toolbar(&view, &mut sources, rows.len(), window, cx));
        if status == TaskStatus::Feedback {
            panel = panel.children(self.feedback_retry_notice(cx));
        } else if status == TaskStatus::File {
            panel = panel.children(self.file_retry_notice(cx));
        }
        if rows.is_empty() {
            if !a.tasks_loaded {
                return panel;
            }
            let (heading, hint) = if filtered {
                (zh!("host.task.noMatch"), zh!("host.task.noMatchHelp"))
            } else {
                (zh!("task.empty"), zh!("host.task.emptyHelp"))
            };
            return panel.child(
                design::field()
                    .items_center()
                    .py(design::PAGE_PADDING)
                    .child(design::section_title(heading, scale))
                    .child(design::muted(hint, scale, cx)),
            );
        }
        let columns = rows::Columns::new(window, scale);
        let mut list = self.surfaces.card(cx).gap_0().children(columns.header(cx));
        let mut titles = HashMap::new();
        let mut configs = HashMap::new();
        let mut executions = HashMap::new();
        for task in rows {
            let plugin = task.plugin.as_str();
            let action = task.action.as_str();
            let source = sources
                .entry(plugin)
                .or_insert_with(|| TaskSource::resolve(&self.state, plugin));
            let title = titles.entry((plugin, action)).or_insert_with(|| {
                source
                    .action_title(plugin, action)
                    .map(|value| gpui_kit::SharedString::from(value.to_owned()))
            });
            let config = task.config.as_ref().and_then(|config| {
                configs
                    .entry((plugin, action, config.as_str()))
                    .or_insert_with(|| {
                        source
                            .package
                            .and_then(|p| {
                                p.named_configs
                                    .iter()
                                    .find(|named| &named.id == config && named.action == action)
                            })
                            .map(|named| gpui_kit::SharedString::from(named.name.clone()))
                    })
                    .clone()
            });
            let name = design::compact_field()
                .child(
                    design::section_title(source.name.to_string(), scale)
                        .min_w_0()
                        .max_w_full()
                        .whitespace_normal(),
                )
                .when_some(config.or_else(|| title.clone()), |name, subtitle| {
                    name.child(design::muted(subtitle, scale, cx).max_w_full())
                });
            let identity = manager::plugin_identity(plugin, name, cx);
            let result = if task.session_feedback_current() {
                let lookup = executions
                    .entry(plugin)
                    .or_insert_with(|| plugin_executions(&self.state, plugin));
                lookup(&task.id).filter(|e| {
                    e.result_current() && matches!(e.state, ExecutionState::Succeeded(_))
                })
            } else {
                None
            };
            list = list.child(self.task_row(task, identity, result, &columns, &view, window, cx));
        }
        panel.child(list)
    }
}
