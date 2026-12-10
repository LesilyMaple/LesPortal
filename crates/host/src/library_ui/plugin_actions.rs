use super::shortcut_recording::ShortcutRecording;
use super::*;
use crate::{
    catalog::activity::Binding,
    library::{PanelCommand, TargetId},
    main_style,
};
use gpui_kit::{Div, FontWeight, px};
use lesportal_protocol::{ActionDefinition, ActionEntrypoint};
use lesportal_ui::{CompactButtonStyle, CompactControlSize, compact_button, zh};
use std::collections::BTreeSet;

pub(super) struct ShortcutEdit {
    target: TargetId,
    state: EditState,
}

enum EditState {
    Listening(ShortcutRecording),
    Saving {
        shortcut: bool,
        _reply: gpui_kit::Task<()>,
    },
    Failed(String),
}

impl LibraryWindow {
    pub(super) fn cancel_hidden_shortcut(&mut self, state: &LibraryState) {
        if self.shortcut_edit.as_ref().is_some_and(|edit| {
            matches!(edit.state, EditState::Listening(_))
                && (!state.writable
                    || !state.entrypoint_enabled(&edit.target, ActionEntrypoint::Shortcut)
                    || state.panel_input(&edit.target).is_err())
        }) {
            self.shortcut_edit = None;
        }
    }

    pub(super) fn set_shortcut_config_page(&mut self, page: Option<usize>) {
        if self.shortcut_config_page != page {
            if self.shortcut_edit.as_ref().is_some_and(|edit| {
                edit.target.config.is_some() && matches!(edit.state, EditState::Listening(_))
            }) {
                self.shortcut_edit = None;
            }
            self.shortcut_config_page = page;
        }
    }

    pub(super) fn plugin_settings_actions(
        &self,
        package: &InstalledPackage,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if package.manifest.plugin_id == AI_PROVIDER {
            return None;
        }
        if package.manifest.actions.is_empty() {
            // Saved configurations can outlive the last action in a newer manifest.
            return (!package.named_configs.is_empty()).then(|| {
                self.surfaces.card(cx).child(self.config_shortcuts(
                    package,
                    &self.registered_action_keys(),
                    cx,
                ))
            });
        }
        Some(self.plugin_actions_card(package, cx))
    }

    fn registered_action_keys(&self) -> BTreeSet<String> {
        self.desktop
            .as_ref()
            .map(|desktop| desktop.registered_keys())
            .unwrap_or_default()
    }

    pub(super) fn plugin_actions_card(
        &self,
        package: &InstalledPackage,
        cx: &mut Context<Self>,
    ) -> Div {
        let manifest = &package.manifest;
        let plugin = &manifest.plugin_id;
        let scale = self.manager.text_scale;
        let muted = cx.theme().muted_foreground;
        let secondary = |text: String| {
            Label::new(text)
                .min_w_0()
                .max_w_full()
                .whitespace_normal()
                .text_size(main_style::AUXILIARY * scale)
                .line_height(px(20.) * scale)
                .text_color(muted)
        };
        let mut heading = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                Label::new(zh!("detail.providedActions"))
                    .text_size(main_style::CARD_TITLE * scale)
                    .font_weight(FontWeight::SEMIBOLD),
            );
        let ready = self.state.runtime_discoverable(plugin)
            && !self.state.pending_uninstalls.contains_key(plugin);
        let registered = self.registered_action_keys();
        let mut rows = div().flex().flex_col().min_w_0();
        let mut available = 0;
        for action in &manifest.actions {
            let issue = self.shortcut_action_issue(package, action, ready, false);
            let usable = issue.is_none();
            if usable {
                available += 1;
            }
            let status = issue.unwrap_or_else(|| zh!("manager.available").into());
            let title = manifest.action_title(action);
            let target = TargetId::action(plugin, &action.action_id);
            let mut actions = div()
                .min_w_0()
                .max_w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(secondary(status));
            if plugin != AI_PROVIDER {
                actions = actions.child(self.target_trigger_controls(
                    package,
                    Some(action),
                    target,
                    title,
                    usable,
                    &registered,
                    cx,
                ));
            }
            rows = rows.child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .py_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        Label::new(title.to_owned())
                            .min_w_0()
                            .max_w_full()
                            .whitespace_normal()
                            .text_size(main_style::BODY * scale)
                            .line_height(px(24.) * scale),
                    )
                    .child(actions),
            );
        }
        let mut card = self.surfaces.card(cx);
        if manifest.actions.is_empty() {
            card = card
                .child(heading)
                .child(secondary(zh!("detail.noActions").into()));
        } else {
            heading = heading.child(secondary(format!(
                zh!("detail.actionCount"),
                total = manifest.actions.len(),
                available = available,
            )));
            card = card.child(heading).child(rows);
        }
        if plugin == AI_PROVIDER {
            card = card.child(secondary(zh!("detail.serviceShortcuts").into()));
        } else if !package.named_configs.is_empty() {
            card = card.child(self.config_shortcuts(package, &registered, cx));
        }
        card
    }

    pub(super) fn shortcut_action_issue(
        &self,
        package: &InstalledPackage,
        action: &lesportal_protocol::ActionDefinition,
        ready: bool,
        named: bool,
    ) -> Option<String> {
        let plugin = &package.manifest.plugin_id;
        if !package.enabled {
            return Some(zh!("detail.disabled").into());
        }
        if let Some(reason) = self
            .state
            .action_dependency_issue(plugin, &action.action_id)
        {
            return Some(format!("{} · {reason}", zh!("manager.unavailable")));
        }
        if !ready {
            let issue = self.state.issues.get(plugin);
            let phase = self.state.sessions.get(plugin).map(|s| &s.phase);
            return Some(match (issue, phase) {
                (Some(reason), _) | (_, Some(SessionPhase::Failed(reason))) => reason.clone(),
                _ => zh!("manager.unavailable").into(),
            });
        }
        (!TargetId::is_script_settings(plugin, &action.action_id, named)
            && self.state.activity.risk_policy(package, action) == "deny")
            .then(|| zh!("detail.actionDenied").into())
    }

    pub(super) fn script_shortcut(
        &self,
        id: &str,
        revision: u64,
        name: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let target = TargetId {
            plugin: lesportal_protocol::SCRIPT_PLUGIN.into(),
            action: lesportal_protocol::SCRIPT_RUN.into(),
            config: Some(id.to_owned()),
        };
        let Some(package) = self
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == target.plugin)
        else {
            return div().into_any_element();
        };
        let indexed_revision = package
            .named_configs
            .iter()
            .find(|c| c.action == target.action && c.id == id)
            .and_then(|c| c.parameters.as_ref().ok())
            .and_then(|input| input.get("revision"))
            .and_then(Value::as_u64);
        if indexed_revision != Some(revision) {
            return Label::new(zh!("script.shortcutAwaitingIndex"))
                .text_color(cx.theme().muted_foreground)
                .into_any_element();
        }
        let action = package
            .manifest
            .actions
            .iter()
            .find(|a| a.action_id == target.action);
        let ready = self.state.runtime_discoverable(&target.plugin)
            && !self.state.pending_uninstalls.contains_key(&target.plugin);
        let usable = action.is_some_and(|a| {
            self.shortcut_action_issue(package, a, ready, true)
                .is_none()
        });
        self.target_trigger_controls(
            package,
            action,
            target,
            name,
            usable,
            &self.registered_action_keys(),
            cx,
        )
        .into_any_element()
    }

    pub(super) fn target_trigger_controls(
        &self,
        package: &InstalledPackage,
        action: Option<&ActionDefinition>,
        target: TargetId,
        title: &str,
        usable: bool,
        registered: &BTreeSet<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let contract = action.map(|action| {
            crate::catalog::action_contract(action, &package.content_hash, &package.source)
        });
        let busy = self.settings_blocked_reason(package).is_some()
            || self.state.activity.closing
            || self.pending.is_some()
            || self
                .shortcut_edit
                .as_ref()
                .is_some_and(|edit| matches!(edit.state, EditState::Saving { .. }));
        let mut controls = div().min_w_0().max_w_full().flex().flex_col().gap_1();
        if let (Some(action), Some(contract)) = (action, &contract)
            && !(target.is_script() && target.config.is_none())
        {
            let size = CompactControlSize::new(self.manager.text_scale);
            let mut entries = div()
                .min_w_0()
                .max_w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2();
            for (entry, label) in [
                (ActionEntrypoint::Palette, zh!("library.palette")),
                (ActionEntrypoint::Wheel, zh!("detail.wheelEntrypoint")),
                (ActionEntrypoint::Shortcut, zh!("detail.shortcutEntrypoint")),
            ] {
                let supported = action.supports_entrypoint(entry);
                let label = if supported {
                    label.to_owned()
                } else {
                    format!(zh!("detail.unsupportedEntrypoint"), label)
                };
                let check_target = target.clone();
                let contract = contract.clone();
                entries = entries.child(
                    Checkbox::new(format!("action-entry-{entry:?}-{target:?}"))
                        .accessibility_label(format!("{title} · {label}"))
                        .label(label)
                        .text_size(size.text_size())
                        .min_h(size.target_height())
                        .checked(self.state.action_entrypoint_enabled(&target, action, entry))
                        .disabled(busy || !supported)
                        .on_change(cx.listener(move |view, checked: &bool, _, cx| {
                            let target = check_target.clone();
                            let enabled = *checked;
                            view.save_target_edit(
                                target.clone(),
                                |reply| PanelCommand::SetEntrypoint {
                                    target,
                                    entry,
                                    enabled,
                                    expected_contract: contract.clone(),
                                    reply: Some(reply),
                                },
                                cx,
                            );
                        })),
                );
            }
            controls = controls.child(entries);
        }
        let shortcut_contract = contract.filter(|_| {
            usable
                && action.is_some_and(|action| {
                    self.state.action_entrypoint_enabled(
                        &target,
                        action,
                        ActionEntrypoint::Shortcut,
                    )
                })
        });
        controls.child(self.target_shortcut_controls(
            target,
            title,
            shortcut_contract,
            registered,
            busy,
            cx,
        ))
    }

    fn target_shortcut_controls(
        &self,
        target: TargetId,
        title: &str,
        contract: Option<String>,
        registered: &BTreeSet<String>,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let binding = self.state.activity.bindings.iter().find(|b| {
            b.plugin == target.plugin && b.action == target.action && b.config == target.config
        });
        let editing = self.shortcut_edit.as_ref();
        let state = editing
            .filter(|edit| edit.target == target)
            .map(|edit| &edit.state);
        let size = CompactControlSize::new(self.manager.text_scale);
        let mut controls = div().flex().min_w_0().flex_wrap().items_center().gap_2();
        let mut registration_error = None;
        if let Some(bound) = binding {
            let (state, error) = self.shortcut_registration(bound, registered);
            registration_error = error;
            let status = if target.is_script() && target.config.is_none() {
                format!("{} · {state}", bound.key)
            } else {
                state.to_owned()
            };
            controls = controls.child(
                Label::new(status)
                    .min_w_0()
                    .max_w_full()
                    .whitespace_normal()
                    .text_size(size.text_size())
                    .line_height(size.line_height()),
            );
        }
        if target.is_script() && target.config.is_none() {
            controls = controls.child(
                Label::new(zh!("detail.bindScriptConfig"))
                    .min_w_0()
                    .max_w_full()
                    .whitespace_normal()
                    .text_color(cx.theme().muted_foreground)
                    .text_size(size.text_size())
                    .line_height(size.line_height()),
            );
        } else {
            let label = match state {
                Some(EditState::Listening(_)) => zh!("shortcut.pressKeys"),
                Some(EditState::Saving { shortcut: true, .. }) => zh!("shortcut.saving"),
                _ => binding.map_or(zh!("palette.bind"), |b| b.key.as_str()),
            };
            let description = if binding.is_some() {
                zh!("detail.changeShortcut")
            } else {
                zh!("palette.bind")
            };
            let edit_target = target.clone();
            let button = compact_button(
                format!("action-key-edit-{target:?}"),
                label.to_owned(),
                CompactButtonStyle::Outline,
                busy || contract.is_none(),
                size,
                cx,
                |button| {
                    let button = if let Some(EditState::Listening(recorder)) = state {
                        button.track_focus(&recorder.focus).toggled(true)
                    } else if let Some((_, focus)) =
                        self.shortcut_focus.as_ref().filter(|(id, _)| id == &target)
                    {
                        button.track_focus(focus)
                    } else {
                        button
                    };
                    button
                        .tooltip(description)
                        .accessibility_label(format!("{title} · {description} · {label}"))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            if let Some(contract) = &contract {
                                view.record_action_shortcut(
                                    edit_target.clone(),
                                    contract.clone(),
                                    window,
                                    cx,
                                );
                            }
                        }))
                },
            );
            controls = controls.child(button.when(
                matches!(state, Some(EditState::Listening(_))),
                |button| {
                    button.on_mouse_down_out(
                        cx.listener(|view, _, window, cx| view.cancel_action_recording(window, cx)),
                    )
                },
            ));
        }
        if binding.is_some() {
            let label = zh!("desktop.unbind");
            controls = controls.child(compact_button(
                format!("action-key-clear-{target:?}"),
                label,
                CompactButtonStyle::Outline,
                busy,
                size,
                cx,
                |button| {
                    button
                        .accessibility_label(format!("{title} · {label}"))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.save_action_shortcut(target.clone(), None, None, cx);
                        }))
                },
            ));
        }
        if matches!(
            state,
            Some(EditState::Saving {
                shortcut: false,
                ..
            })
        ) {
            controls = controls.child(
                Label::new(zh!("detail.savingEntrypoints"))
                    .text_size(size.text_size())
                    .text_color(cx.theme().muted_foreground),
            );
        }
        let error = match state {
            Some(EditState::Failed(reason)) => Some(reason.as_str()),
            _ => registration_error,
        };
        if let Some(reason) = error {
            controls = controls.child(
                Label::new(reason.to_owned())
                    .min_w_0()
                    .max_w_full()
                    .whitespace_normal()
                    .text_size(size.text_size())
                    .line_height(size.line_height())
                    .text_color(cx.theme().danger),
            );
        }
        controls
    }

    pub(super) fn shortcut_registration(
        &self,
        bound: &Binding,
        registered: &BTreeSet<String>,
    ) -> (&'static str, Option<&str>) {
        if registered.contains(&bound.key) && self.state.binding_input(bound).is_some() {
            return (zh!("desktop.registered"), None);
        }
        let error = self.key_errors.iter().find(|reason| {
            reason
                .strip_prefix(&bound.key)
                .is_some_and(|suffix| suffix.starts_with(' '))
        });
        (zh!("desktop.unregistered"), error.map(String::as_str))
    }

    fn cancel_action_recording(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self
            .shortcut_edit
            .as_ref()
            .is_some_and(|e| matches!(e.state, EditState::Listening(_)))
        {
            self.shortcut_edit = None;
            cx.notify();
        }
    }

    fn record_action_shortcut(
        &mut self,
        target: TargetId,
        contract: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = self.shortcut_edit.take();
        if previous
            .as_ref()
            .is_some_and(|e| e.target == target && matches!(e.state, EditState::Listening(_)))
        {
            cx.notify();
            return;
        }
        drop(previous);
        let focus = match &self.shortcut_focus {
            Some((id, focus)) if id == &target => focus.clone(),
            _ => {
                let focus = cx.focus_handle();
                self.shortcut_focus = Some((target.clone(), focus.clone()));
                focus
            }
        };
        let recorded_target = target.clone();
        let recording = ShortcutRecording::start(
            window,
            cx,
            &focus,
            self.commands.clone(),
            target.plugin.clone(),
            Self::cancel_action_recording,
            move |view, result, window, cx| {
                view.cancel_action_recording(window, cx);
                match result {
                    Ok(Some(key)) => {
                        view.save_action_shortcut(recorded_target, Some(contract), Some(key), cx)
                    }
                    Ok(None) => {}
                    Err(reason) => {
                        view.shortcut_edit = Some(ShortcutEdit {
                            target: recorded_target,
                            state: EditState::Failed(reason),
                        });
                        cx.notify();
                    }
                }
            },
        );
        self.shortcut_edit = Some(ShortcutEdit {
            target,
            state: match recording {
                Ok(recording) => EditState::Listening(recording),
                Err(reason) => EditState::Failed(reason),
            },
        });
        cx.notify();
    }

    fn save_action_shortcut(
        &mut self,
        target: TargetId,
        expected_contract: Option<String>,
        key: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.save_target_edit(
            target.clone(),
            |reply| PanelCommand::Bind {
                target,
                expected_contract,
                key,
                reply: Some(reply),
            },
            cx,
        );
    }

    fn save_target_edit(
        &mut self,
        target: TargetId,
        command: impl FnOnce(async_channel::Sender<Result<(), String>>) -> PanelCommand,
        cx: &mut Context<Self>,
    ) {
        let (reply, response) = async_channel::bounded(1);
        let command = command(reply);
        let shortcut = matches!(command, PanelCommand::Bind { .. });
        let state = if self.commands.send(Command::Panel(command)).is_ok() {
            let saved_target = target.clone();
            let task = cx.spawn(async move |view, cx| {
                let result = response
                    .recv()
                    .await
                    .unwrap_or_else(|_| Err(zh!("palette.noReply").into()));
                let _ = view.update(cx, |view, cx| {
                    view.shortcut_edit = result.err().map(|reason| ShortcutEdit {
                        target: saved_target,
                        state: EditState::Failed(reason),
                    });
                    cx.notify();
                });
            });
            EditState::Saving {
                shortcut,
                _reply: task,
            }
        } else {
            EditState::Failed(zh!("library.serviceEnded").into())
        };
        self.shortcut_edit = Some(ShortcutEdit { target, state });
        cx.notify();
    }
}
