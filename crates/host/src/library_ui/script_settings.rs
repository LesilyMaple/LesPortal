use super::*;
use crate::library::RuntimeCommand;
use crate::main_style;
use gpui_kit::{Div, Subscription};
use lesportal_protocol::{SCRIPT_PLUGIN, SCRIPT_RUN, script_editor};
use lesportal_script_actions::ui::{Action, EmbeddedEditor, EmbeddedHooks, EmbeddedSignal, Event};
use std::rc::Rc;

pub(super) enum Leave {
    Page(ShellPage),
    Import(std::path::PathBuf),
    Imported(String),
    Exit,
}

pub(super) struct Mount {
    owner: String,
    editor: Entity<EmbeddedEditor>,
    commands: Sender<Command>,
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

impl LibraryWindow {
    fn mount_script_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let owner = uuid::Uuid::new_v4().to_string();
        let commands = self.commands.clone();
        let action_owner = owner.clone();
        let send = Rc::new(move |action: Action| {
            if let Action::Report(_, step, code) = &action {
                crate::plugin_process::host_log(format_args!(
                    "event=script_editor_failed editor_id={action_owner} step={step} system_code={code:?}"
                ));
                return true;
            }
            serde_json::to_value(action).is_ok_and(|action| {
                commands
                    .send(Command::Runtime(RuntimeCommand::ScriptEditorAction {
                        owner: action_owner.clone(),
                        action,
                    }))
                    .is_ok()
            })
        });
        let commands = self.commands.clone();
        let run_owner = owner.clone();
        let view = cx.weak_entity();
        let hooks = EmbeddedHooks {
            supports_chords: self
                .state
                .packages
                .iter()
                .any(|package| package.manifest.supports_script_chords()),
            record_chord: Rc::new(|window| {
                crate::desktop::ShortcutCapture::start_app_chord(window)
                    .map(|(guard, events)| (Box::new(guard) as Box<dyn std::any::Any>, events))
            }),
            run: Rc::new(move |id, revision, _, _| {
                let _ = commands.send(Command::Runtime(RuntimeCommand::ScriptEditorRun {
                    owner: run_owner.clone(),
                    id: id.to_owned(),
                    revision,
                }));
            }),
            shortcut: Rc::new(move |id, revision, name, w, app| {
                view.update(app, |v, cx| v.script_shortcut(id, revision, name, w, cx))
                    .unwrap_or_else(|_| div().into_any_element())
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

    fn finish_script_leave(&mut self, destination: Leave, w: &mut Window, cx: &mut Context<Self>) {
        self.script_editor = None;
        self.script_leave = None;
        match destination {
            Leave::Page(page) => self.navigate_window(page, w, cx),
            Leave::Import(path) => {
                self.navigate(ShellPage::Manage, cx);
                self.send(Command::Import(path), cx);
            }
            Leave::Imported(id) => self.show_imported_plugin(id, w, cx),
            Leave::Exit => self.request_exit(cx),
        }
    }

    pub(super) fn show_imported_plugin(
        &mut self,
        id: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.guard_script_leave(Leave::Imported(id.clone()), cx) {
            return;
        }
        self.navigate(ShellPage::Manage, cx);
        self.select(id.clone(), w, cx);
        self.clear_manager_search(w, cx);
        self.manager_focus_after_import = Some(id);
    }

    fn script_leave_prompt(&self, cx: &mut Context<Self>) -> Div {
        let mount = self.script_editor.as_ref().expect("mounted editor");
        let busy = mount.editor.read(cx).is_busy();
        let dirty = mount.editor.read(cx).has_unsaved(cx);
        let can_save = !mount.disconnected && dirty && !busy;
        let actions = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                main_style::button("script-continue")
                    .outline()
                    .label("继续编辑")
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.script_leave = None;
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
            .child(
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
                                v.script_leave = None;
                            }
                        }
                        cx.notify();
                    })),
            );
        self.surfaces
            .card(cx)
            .child(Label::new(if busy {
                "正在处理脚本操作，请稍候。"
            } else if dirty {
                "离开前要保存对脚本的修改吗？"
            } else {
                "脚本操作已完成，可以离开此页。"
            }))
            .child(actions)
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
                Some(mount) => div()
                    .flex()
                    .flex_col()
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
            let scroll = div()
                .id("scripts-offline-list")
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap_3()
                .child(Label::new(reason))
                .when(!supported && self.state.writable, |d| {
                    d.child(
                        main_style::button("scripts-upgrade")
                            .outline()
                            .label("选择升级包…")
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.open_manager_detail(SCRIPT_PLUGIN.into(), w, cx);
                                v.pick_package_source(Some(SCRIPT_PLUGIN.into()), true, w, cx);
                            })),
                    )
                })
                .child(self.indexed_scripts(package, w, cx));
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(ScrollContainer::vertical(scroll).with_scrollbar());
        }
        if self.script_editor.is_none() {
            self.mount_script_editor(w, cx);
        }
        let mount = self.script_editor.as_ref().expect("mounted editor");
        let editor = mount.editor.clone();
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .flex_1()
            .min_h_0()
            .gap_2()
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

    fn indexed_scripts(
        &self,
        package: &InstalledPackage,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let scripts: Vec<_> = package
            .named_configs
            .iter()
            .filter(|c| c.action == SCRIPT_RUN)
            .collect();
        let (range, pages) = config_shortcuts::named_config_page(
            self.config_page,
            scripts.len(),
            ["scripts-prev", "scripts-next"],
            |view, page| view.config_page = page,
            cx,
        );
        let mut list = self
            .surfaces
            .card(cx)
            .child(
                Label::new(format!("我的脚本（{}）", scripts.len()))
                    .text_size(main_style::CARD_TITLE),
            )
            .children(pages);
        for config in &scripts[range] {
            let revision = config
                .parameters
                .as_ref()
                .ok()
                .and_then(|p| p.get("revision"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            list = list.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        Label::new(config.name.clone())
                            .min_w_0()
                            .whitespace_normal(),
                    )
                    .child(self.script_shortcut(&config.id, revision, &config.name, w, cx)),
            );
        }
        list
    }
}
