//! Keep the recorded chord in the dialog until the user explicitly saves it.
//! The catalog keeps its normal single writer and snapshot acknowledgement.
use super::super::{
    key_hint, modal, plugin_actions::TargetField, shortcut_recording::ShortcutRecording,
};
use super::*;
use crate::catalog::activity::Binding;
use gpui_kit::{App, FocusHandle, component::WindowExt};

#[derive(Clone)]
struct Shortcut {
    target: TargetId,
    binding: Option<Binding>,
    contract: Option<String>,
}

struct ShortcutEditor {
    owner: Entity<LibraryWindow>,
    shortcut: Shortcut,
    focus: FocusHandle,
    recording: Option<ShortcutRecording>,
    // A failed or interrupted re-recording leaves the previous draft visible,
    // but cannot authorize saving it. Only a chord or explicit cancel can.
    capture_ready: bool,
    draft: Option<String>,
    conflict: Option<String>,
    saving: bool,
    expired: bool,
    error: Option<String>,
}

impl LibraryWindow {
    fn catalog_shortcut_binding(&self, target: &TargetId) -> Option<&Binding> {
        self.state.activity.bindings.iter().find(|b| {
            b.plugin == target.plugin && b.action == target.action && b.config == target.config
        })
    }

    pub(super) fn target_shortcut_controls(
        &self,
        row: &Entry,
        contract: Option<String>,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let scale = self.manager.text_scale;
        let binding = self.catalog_shortcut_binding(&row.target);
        let runner = row.target.is_script() && row.target.config.is_none();
        let shortcut = Shortcut {
            target: row.target.clone(),
            binding: binding.cloned(),
            contract: contract.filter(|_| !runner),
        };
        let mut controls = design::actions().max_w_full().justify_end();
        if runner {
            controls = controls.child(design::muted(zh!("detail.bindScriptConfig"), scale, cx));
            if binding.is_none() {
                return controls;
            }
        }
        let title = format!("{} · {}", zh!("detail.shortcutEntrypoint"), row.title);
        let button = main_style::button(format!("action-key-edit-{:?}", row.target))
            .tab_stop(true)
            .disabled(busy || (binding.is_none() && shortcut.contract.is_none()));
        let button = if let Some(bound) = binding {
            let hint = if shortcut.contract.is_some() {
                zh!("action.shortcutEdit")
            } else {
                zh!("desktop.unbind")
            };
            button
                .ghost()
                .tooltip(hint)
                .accessibility_label(format!("{title} · {} · {hint}", bound.key))
                .child(key_hint::keycap(&bound.key, cx))
        } else {
            button
                .outline()
                .label(zh!("palette.bind"))
                .accessibility_label(format!("{} · {}", row.title, zh!("palette.bind")))
        };
        let error = binding.and_then(|b| self.shortcut_registration(b, &self.catalog.registered).1);
        controls
            .child(button.on_click(cx.listener(move |view, event, w, cx| {
                if !w.is_window_active() || w.has_active_dialog(cx) || !shortcut.current(view) {
                    return;
                }
                let owner = cx.entity();
                let form = cx.new(|cx: &mut Context<ShortcutEditor>| {
                    cx.observe_in(&owner, w, ShortcutEditor::settle).detach();
                    ShortcutEditor {
                        owner,
                        focus: cx.focus_handle().tab_stop(true),
                        recording: None,
                        capture_ready: false,
                        draft: shortcut.key().map(str::to_owned),
                        conflict: None,
                        shortcut: shortcut.clone(),
                        saving: false,
                        expired: false,
                        error: None,
                    }
                });
                modal::open_editor(
                    form.clone(),
                    title.clone(),
                    px(480.),
                    modal::origin(event),
                    ShortcutEditor::footer,
                    w,
                    cx,
                );
                if shortcut.contract.is_some() {
                    w.defer(cx, move |w, cx| {
                        form.update(cx, |editor, cx| editor.record(w, cx))
                    });
                } else {
                    // With no recording control, Enter must initially cancel.
                    w.defer(cx, move |w, cx| {
                        if w.has_active_dialog(cx) && !modal::closing(form.entity_id(), cx) {
                            let focus = form.read(cx).focus.clone();
                            focus.focus(w, cx);
                        }
                    });
                }
            })))
            .when_some(error, |d, reason| {
                d.child(design::error(reason.to_owned(), scale, cx).max_w_full())
            })
    }
}

impl Shortcut {
    fn key(&self) -> Option<&str> {
        self.binding.as_ref().map(|b| b.key.as_str())
    }

    // A paused, removed or no-longer-supported action can still be unbound.
    // Never clear a different binding after a background update.
    fn current(&self, view: &LibraryWindow) -> bool {
        let entry = ActionEntrypoint::Shortcut;
        let package = view
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == self.target.plugin);
        view.page == ShellPage::Catalog
            && view.catalog.current.as_ref() == Some(&self.target)
            && !view.exit_requested
            && !view.target_edit_blocked(package)
            && !view.target_edits.deleting(&self.target)
            && !view.target_edits.saving(&self.target, TargetField::Binding)
            && !view
                .target_edits
                .saving(&self.target, TargetField::Entrypoint(entry))
            && view.catalog_shortcut_binding(&self.target) == self.binding.as_ref()
            && match &self.contract {
                None => self.binding.is_some(),
                Some(contract) => package.is_some_and(|p| {
                    p.action_contract(&self.target.action).as_ref() == Some(contract)
                        && view.state.entrypoint_enabled(&self.target, entry)
                        && view.state.panel_input(&self.target).is_ok()
                }),
            }
    }
}

impl modal::Editor for ShortcutEditor {
    fn dirty(&self, _: &App) -> bool {
        self.draft.as_deref() != self.shortcut.key()
    }

    fn saving(&self) -> bool {
        self.saving
    }

    fn cancel(form: &Entity<Self>, w: &mut Window, cx: &mut App) {
        if !form.read(cx).saving {
            form.update(cx, |s, _| s.recording = None);
            modal::close(form.entity_id(), w, cx);
        }
    }
}

impl ShortcutEditor {
    // Local conflicts can be explained immediately. The host still rechecks
    // the key and probes Windows when it processes the save.
    fn conflict(&self, state: &LibraryState) -> Option<String> {
        let key = self.draft.as_deref()?;
        if self.shortcut.key() == Some(key) {
            return None;
        }
        if let Err(reason) = state.activity.desktop.validate_plugin_chord(key) {
            return Some(reason);
        }
        let other = state.activity.bindings.iter().find(|b| b.key == key)?;
        let target = TargetId {
            plugin: other.plugin.clone(),
            action: other.action.clone(),
            config: other.config.clone(),
        };
        Some(format!(
            zh!("navigation.pluginConflict"),
            super::super::activity::plugin_name(state, &target.plugin),
            state.unavailable_target_title(&target),
            key = key,
        ))
    }

    fn stop(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.recording.take().is_some() {
            cx.notify();
        }
    }

    fn record(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self
            .recording
            .as_ref()
            .is_some_and(|r| r.focus.is_focused(w))
        {
            self.capture_ready = true;
            self.stop(w, cx);
            return;
        }
        if self.saving
            || self.expired
            || self.shortcut.contract.is_none()
            || !w.is_window_active()
            || !w.has_active_dialog(cx)
            || modal::closing(cx.entity_id(), cx)
            || !self.shortcut.current(self.owner.read(cx))
        {
            return;
        }
        self.capture_ready = false;
        self.error = None;
        let commands = self.owner.read(cx).commands.clone();
        match ShortcutRecording::start(
            w,
            cx,
            &self.focus,
            commands,
            self.shortcut.target.plugin.clone(),
            Self::stop,
            |editor, result, w, cx| {
                editor.stop(w, cx);
                // A focused cancellation (including Esc) keeps the draft.
                // The recorder's blur callback only stops capture.
                editor.capture_ready = result.is_ok();
                match result {
                    Ok(Some(key)) => {
                        editor.draft = Some(key);
                        editor.conflict = editor.conflict(&editor.owner.read(cx).state);
                    }
                    Ok(None) => {}
                    Err(reason) => editor.error = Some(reason),
                }
            },
        ) {
            Ok(recording) => self.recording = Some(recording),
            Err(reason) => self.error = Some(reason),
        }
        cx.notify();
    }

    fn can_submit(&self, remove: bool) -> bool {
        if self.saving || self.expired {
            return false;
        }
        if remove {
            return self.shortcut.binding.is_some();
        }
        self.shortcut.contract.is_some()
            && self.recording.is_none()
            && self.capture_ready
            && self.draft.is_some()
            && self.conflict.is_none()
    }

    fn submit(&mut self, remove: bool, cx: &mut Context<Self>) {
        if !self.can_submit(remove) || modal::closing(cx.entity_id(), cx) {
            return;
        }
        self.recording = None;
        self.error = None;
        self.owner.update(cx, |view, cx| {
            if !self.shortcut.current(view) {
                self.expired = true;
                return;
            }
            let target = self.shortcut.target.clone();
            let (key, expected_contract) = if remove {
                (None, None)
            } else {
                (self.draft.clone(), self.shortcut.contract.clone())
            };
            view.save_target_edit(
                target.clone(),
                TargetField::Binding,
                |reply| PanelCommand::Bind {
                    target,
                    key,
                    expected_contract,
                    reply: Some(reply),
                },
                cx,
            );
            self.saving = true;
            cx.notify();
        });
        cx.notify();
    }

    fn settle(&mut self, owner: Entity<LibraryWindow>, w: &mut Window, cx: &mut Context<Self>) {
        let view = owner.read(cx);
        if self.saving {
            if view
                .target_edits
                .saving(&self.shortcut.target, TargetField::Binding)
            {
                return;
            }
            self.saving = false;
            if let Some(reason) =
                view.target_edit_error(&self.shortcut.target, TargetField::Binding)
            {
                self.error = Some(reason.to_owned());
                self.expired = !self.shortcut.current(view);
                cx.notify();
                return;
            }
            modal::close(cx.entity_id(), w, cx);
            return;
        }
        if !self.expired && !self.shortcut.current(view) {
            self.recording = None;
            self.expired = true;
            cx.notify();
        } else if !self.expired {
            let conflict = self.conflict(&view.state);
            if self.conflict != conflict {
                self.conflict = conflict;
                cx.notify();
            }
        }
    }

    fn footer(form: &Entity<Self>, cx: &App) -> Div {
        let state = form.read(cx);
        let unbind = form.clone();
        let cancel = form.clone();
        let save = form.clone();
        design::actions()
            .justify_end()
            .when(state.shortcut.binding.is_some(), |d| {
                d.child(
                    main_style::button("shortcut-clear")
                        .ghost()
                        .tab_index(1)
                        .label(zh!("desktop.unbind"))
                        .disabled(!state.can_submit(true))
                        .on_click(move |_, _, cx| unbind.update(cx, |s, cx| s.submit(true, cx))),
                )
                .child(div().flex_1())
            })
            .child(
                main_style::button("shortcut-cancel")
                    .outline()
                    .when(state.shortcut.contract.is_none(), |button| {
                        button.track_focus(&state.focus)
                    })
                    .label(zh!("library.cancel"))
                    .disabled(state.saving)
                    .on_click(move |_, w, cx| <Self as modal::Editor>::cancel(&cancel, w, cx)),
            )
            .when(state.shortcut.contract.is_some(), |d| {
                d.child(
                    main_style::button("shortcut-save")
                        .primary()
                        .label(zh!("host.governance.save"))
                        .disabled(!state.can_submit(false))
                        .on_click(move |_, _, cx| save.update(cx, |s, cx| s.submit(false, cx))),
                )
            })
    }
}

impl Render for ShortcutEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scale = self.owner.read(cx).manager.text_scale;
        let recording = self.recording.is_some();
        let allowed = self.shortcut.contract.is_some();
        let hint = if !allowed {
            zh!("action.shortcutReadOnly")
        } else if recording {
            zh!("action.shortcutHint")
        } else {
            zh!("action.shortcutRetry")
        };
        let error = if self.expired {
            Some(zh!("shortcut.targetChanged"))
        } else {
            self.error.as_deref().or(self.conflict.as_deref())
        };
        design::group()
            .child(design::muted(hint, scale, cx))
            .child(
                design::actions()
                    .justify_between()
                    .when_some(self.draft.as_deref(), |d, key| {
                        d.child(key_hint::keycap(key, cx))
                    })
                    .when(allowed, |d| {
                        d.child(
                            main_style::button("shortcut-record")
                                .outline()
                                .track_focus(&self.focus)
                                .toggled(recording)
                                .label(if recording {
                                    zh!("action.shortcutPressKeys")
                                } else {
                                    zh!("action.shortcutRecord")
                                })
                                .disabled(self.saving || self.expired)
                                .on_click(cx.listener(|s, _, w, cx| s.record(w, cx))),
                        )
                    }),
            )
            .children(design::save_feedback(self.saving, error, scale, cx))
    }
}
