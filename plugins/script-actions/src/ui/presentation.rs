use super::{
    Action,
    editor::{Editor, Navigation, PathField},
    fields::{Line, line},
};
use crate::model::{Interpreter, Passing, RunMode, Source};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        input::Textarea,
        label::Label,
        menu::{DropdownMenu, PopupMenuItem},
    },
    prelude::*,
    *,
};
use lesportal_ui::{Input, SECONDARY_TEXT_SIZE, ScrollContainer};
use std::rc::Rc;

const SOURCES: [Source; 4] = [
    Source::Inline,
    Source::File,
    Source::Program,
    Source::Shortcut,
];

pub(super) fn column() -> Div {
    div().flex().flex_col().min_w_0().gap(px(8.))
}
pub(super) fn row() -> Div {
    div().flex().items_center().gap(px(8.)).min_w_0()
}
pub(super) fn hint(text: impl Into<SharedString>, cx: &App) -> Label {
    Label::new(text)
        .text_size(SECONDARY_TEXT_SIZE)
        .text_color(cx.theme().muted_foreground)
}
fn field(title: &'static str, control: impl IntoElement) -> Div {
    column()
        .gap(px(4.))
        .child(Label::new(title).font_weight(FontWeight::MEDIUM))
        .child(control)
}
fn input(state: &Line, label: &'static str, disabled: bool) -> Input {
    Input::new(state).aria_label(label).disabled(disabled)
}

impl Editor {
    pub(super) fn button(&self, id: impl Into<ElementId>) -> Button {
        if self.embedded.is_some() {
            lesportal_ui::main_window_button(id)
        } else {
            Button::new(id)
        }
    }

    pub(super) fn choose(
        &self,
        id: impl Into<ElementId>,
        current: impl Into<SharedString>,
        items: Vec<String>,
        index: Option<usize>,
        cx: &mut Context<Self>,
        choose: impl Fn(&mut Self, usize, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        self.menu_trigger(self.button(id).outline(), current, items, index, cx, choose)
    }

    fn sources(&self) -> &'static [Source] {
        if self
            .embedded
            .as_ref()
            .is_some_and(|e| !e.hooks.supports_chords)
        {
            &SOURCES[..3]
        } else {
            &SOURCES
        }
    }

    pub(super) fn new_action_menu(
        &self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let sources = self.sources();
        self.menu_trigger(
            self.button(id).primary(),
            "新建动作",
            sources.iter().map(|s| s.label().to_owned()).collect(),
            None,
            cx,
            move |view, i, w, cx| view.navigate(Navigation::New(sources[i]), w, cx),
        )
    }

    fn menu_trigger(
        &self,
        button: Button,
        current: impl Into<SharedString>,
        items: Vec<String>,
        index: Option<usize>,
        cx: &mut Context<Self>,
        choose: impl Fn(&mut Self, usize, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        let weak = cx.weak_entity();
        let choose = Rc::new(choose);
        button
            .label(current)
            .dropdown_caret(true)
            .tab_stop(true)
            .disabled(
                self.pending || self.transfer.busy() || self.confirmation.is_some() || self.picking,
            )
            .dropdown_menu(move |mut menu, _, _| {
                if items.len() > 8 {
                    menu = menu.scrollable(true);
                }
                for (i, label) in items.iter().enumerate() {
                    let weak = weak.clone();
                    let choose = choose.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(index == Some(i))
                            .on_click(move |_, w, cx| {
                                let _ = weak.update(cx, |v, cx| {
                                    if !v.pending && v.confirmation.is_none() {
                                        choose(v, i, w, cx);
                                        cx.notify();
                                    }
                                });
                            }),
                    );
                }
                menu
            })
    }

    fn side(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        let render = cx.processor(|v, range: std::ops::Range<usize>, _, cx| {
            range
                .filter_map(|index| {
                    let entry = v.entries.get(index)?;
                    let id = entry.id.clone();
                    let title = if entry.pending.is_empty() {
                        entry.script.name.clone()
                    } else {
                        format!("{} · 待配置", entry.script.name)
                    };
                    let selected = v.selected.as_ref() == Some(&id);
                    Some(
                        div().h(px(38.)).px(px(6.)).w_full().child(
                            Button::new(("script", index))
                                .ghost()
                                .toggled(selected)
                                .label(title.clone())
                                .tooltip(title)
                                .w_full()
                                .justify_start()
                                .tab_stop(true)
                                .disabled(v.pending)
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.navigate(Navigation::Select(id.clone()), w, cx)
                                })),
                        ),
                    )
                })
                .collect::<Vec<_>>()
        });
        column()
            .w(px(if narrow { 150. } else { 210. }))
            .h_full()
            .flex_shrink_0()
            .pt(px(12.))
            .border_r_1()
            .border_color(cx.theme().border)
            .child(
                row()
                    .px(px(12.))
                    .justify_between()
                    .child(Label::new("我的动作").font_weight(FontWeight::SEMIBOLD))
                    .child(hint(self.entries.len().to_string(), cx)),
            )
            .child(
                div()
                    .px(px(8.))
                    .child(self.new_action_menu("new-action", cx)),
            )
            .child(
                row()
                    .px(px(8.))
                    .flex_wrap()
                    .child(self.import_button(cx))
                    .child(self.export_button(cx)),
            )
            .when(self.needs_sync, |side| {
                side.child(div().px(px(8.)).child(self.retry_sync_button(cx)))
            })
            .child(ScrollContainer::uniform_list(
                uniform_list("script-list", self.entries.len(), render)
                    .flex_1()
                    .min_h_0()
                    .w_full(),
                &self.list_scroll,
            ))
    }

    fn path(
        &self,
        state: &Line,
        label: &'static str,
        id: &'static str,
        which: PathField,
        cx: &mut Context<Self>,
    ) -> Div {
        field(
            label,
            row()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(input(state, label, self.pending)),
                )
                .child(
                    self.button(id)
                        .outline()
                        .label("浏览…")
                        .tab_stop(true)
                        .disabled(self.pending)
                        .on_click(cx.listener(move |v, _, w, cx| v.pick(which, w, cx))),
                ),
        )
    }

    fn arguments(&self, profile: bool, cx: &mut Context<Self>) -> Div {
        let (inputs, title, id) = if profile {
            (&self.fields.profile_args, "解释器启动参数", "profile-args")
        } else {
            (&self.fields.arguments, "固定参数", "script-args")
        };
        let mut group = column().child(
            row()
                .justify_between()
                .child(Label::new(title).font_weight(FontWeight::MEDIUM))
                .child(
                    self.button(if profile {
                        "add-profile-arg"
                    } else {
                        "add-script-arg"
                    })
                    .outline()
                    .small()
                    .label("添加参数")
                    .tab_stop(true)
                    .disabled(self.pending)
                    .on_click(cx.listener(move |v, _, w, cx| {
                        let item = line("", "参数值", w, cx);
                        item.focus_handle(cx).focus(w, cx);
                        if profile {
                            v.fields.profile_args.push(item);
                        } else {
                            v.fields.arguments.push(item);
                        }
                        cx.notify();
                    })),
                ),
        );
        for (index, state) in inputs.iter().enumerate() {
            let label = format!("{title} {}", index + 1);
            group = group.child(
                row()
                    .child(
                        div().min_w_0().flex_1().child(
                            Input::new(state)
                                .aria_label(label.clone())
                                .disabled(self.pending),
                        ),
                    )
                    .child(
                        self.button((id, index))
                            .ghost()
                            .small()
                            .label("移除")
                            .tooltip(format!("移除{label}"))
                            .tab_stop(true)
                            .disabled(self.pending)
                            .on_click(cx.listener(move |v, _, _, cx| {
                                let args = if profile {
                                    &mut v.fields.profile_args
                                } else {
                                    &mut v.fields.arguments
                                };
                                if index < args.len() {
                                    args.remove(index);
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        group
    }

    fn environment(&self, cx: &mut Context<Self>) -> Div {
        let f = &self.fields;
        let preset = [
            Interpreter::WindowsPowerShell,
            Interpreter::Cmd,
            Interpreter::PowerShell7,
            Interpreter::Python,
            Interpreter::Node,
            Interpreter::GitBash,
            Interpreter::Wsl,
        ];
        let mut labels = preset
            .iter()
            .map(|p| p.label().to_owned())
            .collect::<Vec<_>>();
        let profiles = self.profiles.clone();
        labels.extend(profiles.iter().map(|p| p.name.clone()));
        labels.push("配置自定义解释器…".into());
        let custom = f.interpreter == Interpreter::Custom;
        let current = f.profile_name.read(cx).value();
        let selected = if custom {
            let actual = f.profile(cx);
            profiles
                .iter()
                .position(|p| p == &actual)
                .map(|i| preset.len() + i)
        } else {
            preset.iter().position(|p| p == &f.interpreter)
        };
        let title = if custom && !current.trim().is_empty() {
            current.to_string()
        } else {
            f.interpreter.label().to_owned()
        };
        let menu = self.choose(
            "environment",
            title,
            labels,
            selected,
            cx,
            move |v, i, w, cx| {
                v.fields.environment_chosen = true;
                if let Some(&interpreter) = preset.get(i) {
                    v.shell_confirmed =
                        matches!(interpreter, Interpreter::GitBash | Interpreter::Wsl);
                    if v.fields.interpreter != interpreter {
                        v.fields.interpreter_path = None;
                    }
                    v.fields.interpreter = interpreter;
                } else if let Some(profile) = profiles.get(i - preset.len()) {
                    v.fields.set_profile(profile, w, cx);
                } else {
                    v.fields.set_profile(&Default::default(), w, cx);
                }
                v.check_environment(cx);
            },
        );
        let mut content = column().child(field(
            "运行环境",
            row().flex_wrap().child(menu).child(
                self.button("locate")
                    .ghost()
                    .small()
                    .label("检查解释器")
                    .tab_stop(true)
                    .disabled(self.pending)
                    .on_click(cx.listener(|v, _, _, cx| v.check_environment(cx))),
            ),
        ));
        let binding = f.binding(cx);
        if let Some((kind, path, result)) = &self.availability
            && *kind == f.interpreter
            && (!custom || path == f.executable.read(cx).value().trim())
        {
            content = content.child(match result {
                Ok(path) => hint(
                    format!(
                        "{}  {}",
                        if binding.is_some() {
                            "已绑定"
                        } else {
                            "已找到"
                        },
                        path.display()
                    ),
                    cx,
                ),
                Err(message) => hint(message.clone(), cx).text_color(cx.theme().danger),
            });
        }
        if binding.is_some() {
            let mut controls = row().flex_wrap().child(
                self.button("rebind-file")
                    .ghost()
                    .small()
                    .label("重新定位解释器…")
                    .tab_stop(true)
                    .disabled(self.pending)
                    .on_click(cx.listener(|v, _, w, cx| v.pick(PathField::Binding, w, cx))),
            );
            controls = controls.child(
                self.button("rebind-auto")
                    .ghost()
                    .small()
                    .label("使用当前检测位置")
                    .tab_stop(true)
                    .disabled(self.pending)
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.fields.interpreter_path = None;
                        v.check_environment(cx);
                        cx.notify();
                    })),
            );
            content = content.child(controls);
        }
        if f.interpreter == Interpreter::Wsl {
            let mut selection = row().child(div().flex_1().min_w_0().child(input(
                &f.distribution,
                "WSL 发行版",
                self.pending,
            )));
            if !self.distributions.is_empty() {
                let mut items = vec!["使用默认发行版".to_owned()];
                items.extend(self.distributions.iter().cloned());
                let names = self.distributions.clone();
                let current = f.distribution.read(cx).value();
                let selected = if current.is_empty() {
                    Some(0)
                } else {
                    names
                        .iter()
                        .position(|v| v.eq_ignore_ascii_case(&current))
                        .map(|i| i + 1)
                };
                selection = selection.child(self.choose(
                    "wsl-distro",
                    "选择发行版",
                    items,
                    selected,
                    cx,
                    move |v, i, w, cx| {
                        let name = i
                            .checked_sub(1)
                            .and_then(|i| names.get(i))
                            .cloned()
                            .unwrap_or_default();
                        v.fields
                            .distribution
                            .update(cx, |field, cx| field.set_value(name, w, cx));
                    },
                ));
            }
            content = content.child(field("WSL 发行版", selection));
        }
        if custom {
            let passing = [Passing::File, Passing::Text];
            content = content
                .child(field(
                    "环境名称",
                    input(&f.profile_name, "自定义环境名称", self.pending),
                ))
                .child(self.path(
                    &f.executable,
                    "解释器程序",
                    "pick-executable",
                    PathField::Interpreter,
                    cx,
                ))
                .child(field(
                    "脚本传入方式",
                    self.choose(
                        "passing",
                        f.passing.label(),
                        passing.iter().map(|p| p.label().to_owned()).collect(),
                        passing.iter().position(|p| *p == f.passing),
                        cx,
                        move |v, i, _, _| v.fields.passing = passing[i],
                    ),
                ))
                .child(field(
                    "脚本扩展名",
                    input(&f.extension, "脚本扩展名", self.pending),
                ))
                .child(self.arguments(true, cx));
        }
        content
    }

    fn options(&self, cx: &mut Context<Self>) -> Div {
        let f = &self.fields;
        let mut modes = vec![RunMode::Silent, RunMode::Terminal];
        if f.source == Source::Program {
            modes.push(RunMode::Launch);
        }
        column()
            .gap(px(12.))
            .child(field(
                "运行方式",
                self.choose(
                    "mode",
                    f.mode.label(),
                    modes.iter().map(|m| m.label().to_owned()).collect(),
                    modes.iter().position(|m| *m == f.mode),
                    cx,
                    move |v, i, _, _| v.fields.mode = modes[i],
                ),
            ))
            .child(self.path(&f.cwd, "工作目录", "pick-folder", PathField::Directory, cx))
            .child(self.arguments(false, cx))
            .child(
                Checkbox::new("elevated")
                    .label("以管理员身份运行")
                    .checked(f.elevated)
                    .tab_stop(true)
                    .disabled(self.pending)
                    .on_change(cx.listener(|v, on, _, cx| {
                        v.fields.elevated = *on;
                        cx.notify();
                    })),
            )
    }

    fn result(&self, cx: &mut Context<Self>) -> Option<Div> {
        let run = self.selected_run()?;
        let mut header = row()
            .justify_between()
            .child(Label::new("最近一次运行").font_weight(FontWeight::SEMIBOLD));
        if run.active {
            let execution = run.execution.clone();
            header = header.child(
                self.button("stop")
                    .outline()
                    .small()
                    .label("停止")
                    .tab_stop(true)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if v.tx.send(Action::Stop(execution.clone())).is_ok() {
                            v.notice = "已请求停止。".into();
                        }
                        cx.notify();
                    })),
            );
        } else if !run.stdout.is_empty() || !run.stderr.is_empty() {
            header = header.child(
                self.button("copy-output")
                    .outline()
                    .small()
                    .label("复制输出")
                    .tab_stop(true)
                    .on_click(cx.listener(|v, _, _, cx| {
                        if let Some(run) = v.selected_run() {
                            let text = [run.stdout.as_str(), run.stderr.as_str()]
                                .into_iter()
                                .filter(|s| !s.is_empty())
                                .collect::<Vec<_>>()
                                .join("\r\n");
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }
                    })),
            );
        }
        let mut group = column()
            .border_t_1()
            .border_color(cx.theme().border)
            .pt(px(12.))
            .child(header)
            .child(Label::new(run.summary.clone()))
            .child(hint(format!("执行 ID  {}", run.execution), cx));
        for (id, title, text) in [
            ("stdout", "标准输出", &run.stdout),
            ("stderr", "错误输出", &run.stderr),
        ] {
            if !text.is_empty() {
                let viewport = div()
                    .id(id)
                    .max_h(px(180.))
                    .min_w_0()
                    .p(px(8.))
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().muted)
                    .child(Label::new(text.clone()).font_family("Consolas"));
                group = group.child(field(title, ScrollContainer::vertical(viewport)));
            }
        }
        Some(group)
    }

    pub(super) fn form(&self, cx: &mut Context<Self>) -> Div {
        let f = &self.fields;
        if self.read_only_record() {
            return column().child(hint(super::TRUNCATED_DEFINITION, cx));
        }
        let sources = self.sources();
        let mut form = column()
            .gap(px(16.))
            .when_some(
                self.selected
                    .as_ref()
                    .and_then(|id| self.entries.iter().find(|e| &e.id == id))
                    .filter(|e| !e.pending.is_empty()),
                |form, entry| {
                    form.child(
                        hint(format!("待配置 · {}", entry.pending.join("；")), cx)
                            .text_color(cx.theme().danger),
                    )
                },
            )
            .child(field("动作名称", input(&f.name, "动作名称", self.pending)))
            .child(field(
                "动作类型",
                self.choose(
                    "source",
                    f.source.label(),
                    sources.iter().map(|s| s.label().to_owned()).collect(),
                    sources.iter().position(|s| *s == f.source),
                    cx,
                    move |v, i, _, cx| v.set_source(sources[i], cx),
                ),
            ));
        if matches!(f.source, Source::Inline | Source::File) {
            form = form.child(self.environment(cx));
        }
        form = match f.source {
            Source::Inline => form.child(field(
                "脚本正文",
                Textarea::new(&f.body)
                    .font_family("Consolas")
                    .aria_label("脚本正文")
                    .disabled(self.pending),
            )),
            Source::File => form.child(self.path(
                &f.path,
                "脚本文件",
                "browse-content",
                PathField::Content,
                cx,
            )),
            Source::Program => form.child(self.path(
                &f.path,
                "可执行程序",
                "browse-content",
                PathField::Content,
                cx,
            )),
            Source::Shortcut => return form.child(self.shortcut_form(cx)),
        };
        if self.selected.is_none()
            && f.source == Source::Inline
            && f.interpreter == Interpreter::WindowsPowerShell
            && f.body.read(cx).value().is_empty()
        {
            form = form.child(
                row().child(
                    self.button("notepad-example")
                        .ghost()
                        .small()
                        .label("填入「打开记事本」示例")
                        .tab_stop(true)
                        .disabled(self.pending)
                        .on_click(cx.listener(|v, _, w, cx| {
                            if !v.fields.body.read(cx).value().is_empty() {
                                v.notice = "已保留当前脚本。清空正文后可以填入示例。".into();
                            } else {
                                v.fields.body.update(cx, |input, cx| {
                                    input.set_value("Start-Process notepad.exe", w, cx)
                                });
                                if v.fields.name.read(cx).value().is_empty() {
                                    v.fields.name.update(cx, |input, cx| {
                                        input.set_value("打开记事本", w, cx)
                                    });
                                }
                                v.fields.body.focus_handle(cx).focus(w, cx);
                            }
                            cx.notify();
                        })),
                ),
            );
        }
        let summary = format!(
            "{}{}",
            f.mode.label(),
            if f.elevated { " · 管理员" } else { "" }
        );
        form = form.child(
            row()
                .flex_wrap()
                .child(
                    self.button("options")
                        .outline()
                        .label(if self.settings {
                            "收起运行设置"
                        } else {
                            "运行设置"
                        })
                        .tab_stop(true)
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.settings = !v.settings;
                            cx.notify();
                        })),
                )
                .child(hint(summary, cx)),
        );
        if self.settings {
            form = form.child(self.options(cx));
        }
        if let Some(result) = self.result(cx) {
            form = form.child(result);
        }
        form
    }

    pub(super) fn footer(&self, cx: &mut Context<Self>) -> Div {
        let mut footer = column()
            .flex_shrink_0()
            .p(px(12.))
            .border_t_1()
            .border_color(cx.theme().border);
        if let Some(nav) = &self.confirmation {
            let delete = matches!(nav, Navigation::Delete);
            return footer
                .child(Label::new(if delete {
                    let name = self
                        .entries
                        .iter()
                        .find(|e| Some(&e.id) == self.selected.as_ref())
                        .map_or("此动作", |entry| entry.script.name.as_str());
                    format!("删除「{name}」？未保存的修改将丢弃。共享或运行中使用的文件会保留。")
                } else {
                    "当前动作有未保存的修改。".to_owned()
                }))
                .child(
                    row()
                        .flex_wrap()
                        .when(self.embedded.is_some() && !delete, |bar| {
                            bar.child(
                                self.button("save-before-leaving")
                                    .primary()
                                    .label("保存并返回")
                                    .tab_stop(true)
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        let destination = v.confirmation.take();
                                        if let Some(e) = &mut v.embedded {
                                            e.after_save = destination;
                                        }
                                        v.save(false, cx);
                                        if !v.pending
                                            && let Some(e) = &mut v.embedded
                                        {
                                            e.after_save = None;
                                        }
                                    })),
                            )
                        })
                        .child(
                            self.button("keep")
                                .outline()
                                .label("继续编辑")
                                .tab_stop(true)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.confirmation = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            self.button("discard")
                                .danger()
                                .label(if delete {
                                    "删除动作"
                                } else {
                                    "放弃修改"
                                })
                                .tab_stop(true)
                                .on_click(cx.listener(|v, _, w, cx| {
                                    if let Some(nav) = v.confirmation.take() {
                                        v.navigate_now(nav, w, cx);
                                    }
                                })),
                        ),
                );
        }
        if !self.notice.is_empty() {
            footer = footer.child(Label::new(self.notice.clone()).text_size(SECONDARY_TEXT_SIZE));
        }
        footer.child(
            row()
                .justify_between()
                .flex_wrap()
                .child(row().when(self.selected.is_some(), |slot| {
                    slot.child(self.action_menu(cx)).child(
                        self.button("delete")
                            .ghost()
                            .label("删除")
                            .tab_stop(true)
                            .disabled(self.pending)
                            .on_click(
                                cx.listener(|v, _, w, cx| v.navigate(Navigation::Delete, w, cx)),
                            ),
                    )
                }))
                .child(
                    row()
                        .child(
                            self.button("save")
                                .primary()
                                .label("保存")
                                .tab_stop(true)
                                .disabled(self.pending || self.read_only_record())
                                .on_click(cx.listener(|v, _, _, cx| v.save(false, cx))),
                        )
                        .when(self.fields.source != Source::Shortcut, |row| {
                            row.child(
                                self.button("run")
                                    .outline()
                                    .label("保存并运行")
                                    .tab_stop(true)
                                    .disabled(self.pending || self.read_only_record())
                                    .on_click(cx.listener(|v, _, _, cx| v.save(true, cx))),
                            )
                        }),
                ),
        )
    }
}

impl Render for Editor {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(transfer) = self.transfer_page(w, cx) {
            return transfer;
        }
        if self.embedded.is_some() {
            return self.embedded_view(w, cx);
        }
        let mut page = div()
            .size_full()
            .flex()
            .min_w_0()
            .text_color(cx.theme().foreground);
        if !self.entries.is_empty() || self.editing {
            page = page.child(self.side(w.viewport_size().width < px(720.), cx));
        }
        if !self.editing {
            return page.child(
                column()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .p(px(20.))
                    .child(
                        Label::new("创建第一个脚本动作")
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(hint("保存后即可从命令面板、轮盘或快捷键调用。", cx))
                    .child(self.new_action_menu("create-first-action", cx))
                    .child(self.import_button(cx))
                    .when(self.needs_sync, |slot| {
                        slot.child(self.retry_sync_button(cx))
                    })
                    .when(!self.notice.is_empty(), |c| {
                        c.child(hint(self.notice.clone(), cx))
                    }),
            );
        }
        let body = div()
            .id("script-editor-form")
            .min_h_0()
            .min_w_0()
            .flex_1()
            .p(px(16.))
            .child(self.form(cx));
        page.child(
            column()
                .flex_1()
                .min_h_0()
                .gap_0()
                .child(ScrollContainer::vertical(body))
                .child(self.footer(cx)),
        )
    }
}
