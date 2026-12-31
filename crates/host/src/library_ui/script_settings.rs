use super::*;
use crate::library::RuntimeCommand;
use crate::main_style;
use gpui_kit::{Div, Subscription};
use lesportal_protocol::{SCRIPT_PLUGIN, script_editor};
use lesportal_script_editor::ui::{Action, EmbeddedEditor, EmbeddedHooks, EmbeddedSignal, Event};
use lesportal_ui::design;
use std::rc::Rc;

pub(super) enum Leave {
    Page(ShellPage),
    Import(std::path::PathBuf),
    Manage(String, Option<super::detail::InfoTab>),
    Exit,
}

pub(super) struct Mount {
    owner: String,
    editor: Entity<EmbeddedEditor>,
    commands: CommandSender,
    disconnected: bool,
    leaving_after_save: bool,
    _saved: Subscription,
}

impl Drop for Mount {
    fn drop(&mut self) {
        let _ = self
            .commands
            .send(Command::Runtime(RuntimeCommand::ScriptEditorClose {
                owner: self.owner.clone(),
            }));
    }
}

// The shell reserves a fixed-height area for the editor. Wrapped confirmation
// buttons and offline instructions must stay reachable in that same viewport.
fn script_notice(id: &'static str, content: impl IntoElement) -> Div {
    design::group().flex_1().min_h_0().child(
        ScrollContainer::vertical(
            div()
                .id(id)
                .size_full()
                .pr(design::SCROLL_GUTTER)
                .child(content),
        )
        .with_scrollbar(),
    )
}

impl LibraryWindow {
    fn mount_script_editor(
        &mut self,
        supports_icons: bool,
        supports_icon_style: bool,
        supports_chords: bool,
        supports_system_keys: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner = uuid::Uuid::new_v4().to_string();
        let commands = self.commands.clone();
        let action_owner = owner.clone();
        let send = Rc::new(move |mut action: Action| {
            if let Action::Report(_, step, code) = &action {
                crate::plugin_process::host_log(format_args!(
                    "event=script_editor_failed editor_id={action_owner} step={step} system_code={code:?}"
                ));
                return true;
            }
            let history_edit = match &mut action {
                Action::Save { history_edit, .. } => history_edit.take(),
                _ => None,
            };
            serde_json::to_value(action).is_ok_and(|action| {
                commands
                    .send(Command::Runtime(RuntimeCommand::ScriptEditorAction {
                        owner: action_owner.clone(),
                        action,
                        history_edit,
                    }))
                    .is_ok()
            })
        });
        let commands = self.commands.clone();
        let run_owner = owner.clone();
        let hooks = EmbeddedHooks {
            supports_icons,
            supports_icon_style,
            supports_chords,
            supports_system_keys,
            content_width: |w| {
                w.viewport_size().width
                    - super::shell::sidebar_layout(w).1
                    - main_style::PAGE_PADDING * 2.
            },
            record_chord: Rc::new(move |window| {
                crate::desktop::ShortcutCapture::start_app_chord(window, supports_system_keys)
                    .map(|(guard, events)| (Box::new(guard) as Box<dyn std::any::Any>, events))
            }),
            run: Rc::new(move |id, revision, _, _| {
                let _ = commands.send(Command::Runtime(RuntimeCommand::ScriptEditorRun {
                    owner: run_owner.clone(),
                    id: id.to_owned(),
                    revision,
                }));
            }),
        };
        let editor = cx.new(|cx| EmbeddedEditor::embedded(owner.clone(), send, hooks, window, cx));
        let saved = cx.subscribe_in(&editor, window, |v, _, event: &EmbeddedSignal, w, cx| {
            if let Some(mount) = v.script_editor.as_mut()
                && std::mem::take(&mut mount.leaving_after_save)
                && let Some(destination) = v.script_leave.take()
            {
                if *event == EmbeddedSignal::DraftSaved {
                    v.finish_script_leave(destination, w, cx);
                } else {
                    if matches!(destination, Leave::Exit) {
                        v.cancel_platform_restart();
                    }
                    cx.notify();
                }
            }
        });
        let (events, incoming) = async_channel::unbounded();
        self.script_editor = Some(Mount {
            owner: owner.clone(),
            editor,
            commands: self.commands.clone(),
            disconnected: false,
            leaving_after_save: false,
            _saved: saved,
        });
        let _ = self
            .commands
            .send(Command::Runtime(RuntimeCommand::ScriptEditorOpen {
                owner: owner.clone(),
                events,
            }));
        cx.spawn_in(window, async move |view, cx| {
            loop {
                let event = match incoming.recv().await {
                    Ok(Ok(value)) => serde_json::from_value::<Event>(value).map_err(|_| {
                        crate::plugin_process::host_log(format_args!(
                            "event=script_editor_failed editor_id={owner} step=decode_event"
                        ));
                        "脚本编辑器数据格式不兼容，请检查插件版本。".to_owned()
                    }),
                    Ok(Err(error)) => Err(error),
                    Err(_) => Err("与脚本插件的连接已关闭。".to_owned()),
                };
                let disconnected = event.is_err();
                let applied = cx.update(|w, app| {
                    view.update(app, |v, cx| {
                        let Some(mount) = v.script_editor.as_mut().filter(|m| m.owner == owner)
                        else {
                            return false;
                        };
                        match event {
                            Ok(event) => {
                                mount
                                    .editor
                                    .update(cx, |e, cx| e.receive_embedded(event, w, cx));
                            }
                            Err(error) => {
                                mount.disconnected = true;
                                mount.editor.update(cx, |e, cx| e.disconnect(error, w, cx));
                            }
                        }
                        cx.notify();
                        true
                    })
                });
                if disconnected || !matches!(applied, Ok(Ok(true))) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn guard_script_leave(
        &mut self,
        destination: Leave,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(mount) = self.script_editor.as_mut() else {
            return false;
        };
        if mount.leaving_after_save {
            return true;
        }
        mount
            .editor
            .update(cx, |editor, cx| editor.cancel_chord_recording(cx));
        let editor = mount.editor.read(cx);
        if editor.has_unsaved(cx) || editor.is_busy() {
            if matches!(self.script_leave, Some(Leave::Exit)) && !matches!(destination, Leave::Exit)
            {
                self.cancel_platform_restart();
            }
            self.script_leave = Some(destination);
            cx.notify();
            true
        } else {
            false
        }
    }

    pub(super) fn has_script_draft(&self, cx: &gpui_kit::App) -> bool {
        self.script_editor
            .as_ref()
            .is_some_and(|m| m.editor.read(cx).has_unsaved(cx))
    }

    pub(super) fn cancel_script_leave(&mut self) {
        if matches!(self.script_leave.take(), Some(Leave::Exit)) {
            self.cancel_platform_restart();
        }
    }

    fn finish_script_leave(&mut self, destination: Leave, w: &mut Window, cx: &mut Context<Self>) {
        self.script_editor = None;
        self.script_leave = None;
        match destination {
            Leave::Page(page) => self.navigate_window(page, w, cx),
            Leave::Import(path) => {
                self.navigate(ShellPage::Manage, cx);
                self.send(Command::Import(path), cx);
            }
            Leave::Manage(id, tab) => self.open_manager_target(&id, tab, w, cx),
            Leave::Exit => self.request_exit(cx),
        }
    }

    fn script_leave_prompt(&self, cx: &mut Context<Self>) -> Div {
        let mount = self.script_editor.as_ref().expect("mounted editor");
        let editor = mount.editor.read(cx);
        let busy = editor.is_busy();
        let importing = editor.has_import_draft(cx);
        let dirty = importing || editor.has_unsaved(cx);
        let can_save = !mount.disconnected && dirty && !busy && !importing;
        let actions = design::actions()
            .child(
                main_style::button("script-continue")
                    .outline()
                    .label("继续编辑")
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.cancel_script_leave();
                        if let Some(m) = &mut v.script_editor {
                            m.leaving_after_save = false;
                        }
                        cx.notify();
                    })),
            )
            .child(
                main_style::button("script-discard-leave")
                    .outline()
                    .label(if dirty {
                        "放弃修改并离开"
                    } else {
                        "离开"
                    })
                    .disabled(busy)
                    .on_click(cx.listener(|v, _, w, cx| {
                        if let Some(destination) = v.script_leave.take() {
                            v.finish_script_leave(destination, w, cx);
                        }
                    })),
            )
            .when(!importing, |row| {
                row.child(
                    main_style::button("script-save-leave")
                        .primary()
                        .label("保存并离开")
                        .disabled(!can_save)
                        .on_click(cx.listener(|v, _, _, cx| {
                            if let Some(m) = &mut v.script_editor {
                                m.leaving_after_save = true;
                                m.editor.update(cx, |e, cx| e.save_draft(cx));
                                // Validation and focus feedback are displayed in the editor.
                                if !m.editor.read(cx).is_busy() {
                                    m.leaving_after_save = false;
                                    v.cancel_script_leave();
                                }
                            }
                            cx.notify();
                        })),
                )
            });
        let message = if busy {
            "正在处理脚本操作，请稍候。"
        } else if importing {
            "离开导入预览将放弃本次导入配置的修改。"
        } else if dirty {
            "离开前要保存对脚本的修改吗？"
        } else {
            "脚本操作已完成，可以离开此页。"
        };
        let prompt = self
            .surfaces
            .card(cx)
            .child(design::body(Label::new(message), self.manager.text_scale).whitespace_normal())
            .child(actions);
        script_notice("scripts-leave", prompt)
    }

    pub(super) fn script_settings_page(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        if self.script_leave.is_some() && self.script_editor.is_some() {
            return self.script_leave_prompt(cx);
        }
        let Some(package) = self
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == SCRIPT_PLUGIN)
        else {
            return match &self.script_editor {
                Some(mount) => design::field()
                    .flex_1()
                    .min_h_0()
                    .child(mount.editor.clone()),
                None => div(),
            };
        };
        let supported = package
            .manifest
            .optional_features
            .iter()
            .chain(&package.manifest.required_features)
            .any(|f| f == script_editor::FEATURE);
        let reason = self.settings_blocked_reason(package).or_else(|| {
            if !supported {
                Some("升级脚本动作插件后，即可在这里编辑脚本。")
            } else if !package.enabled {
                Some("启用脚本动作插件后，即可编辑和运行脚本。")
            } else {
                None
            }
        });
        if let Some(reason) = reason
            && !self.has_script_draft(cx)
        {
            self.script_editor = None;
            return script_notice(
                "scripts-offline-list",
                design::muted(reason, self.manager.text_scale, cx),
            );
        }
        if self.script_editor.is_none() {
            self.mount_script_editor(
                package.manifest.supports_script_icons(),
                package.manifest.supports_script_icon_style(),
                package.manifest.supports_script_chords(),
                package.manifest.supports_script_system_keys(),
                w,
                cx,
            );
        }
        let mount = self.script_editor.as_ref().expect("mounted editor");
        let editor = mount.editor.clone();
        design::field()
            .flex_1()
            .min_h_0()
            .when(mount.disconnected && reason.is_none(), |v| {
                let dirty = editor.read(cx).has_unsaved(cx);
                v.child(
                    main_style::button("scripts-reconnect")
                        .outline()
                        .label(if dirty {
                            "放弃草稿并重新连接…"
                        } else {
                            "重新连接"
                        })
                        .on_click(cx.listener(|v, _, _, cx| {
                            if !v.guard_script_leave(
                                Leave::Page(ShellPage::Plugin(SCRIPT_PLUGIN.into())),
                                cx,
                            ) {
                                v.script_editor = None;
                                cx.notify();
                            }
                        })),
                )
            })
            .child(editor)
    }
}
