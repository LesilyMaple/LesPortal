mod settings;

use super::{
    editor::{Editor, Navigation, PathField},
    fields::{Line, draft_line},
    transfer::Transfer,
};
use crate::model::{Interpreter, IssueField, Passing, RunMode, Source};
use gpui_kit::{
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        label::Label,
        menu::DropdownMenu,
    },
    prelude::*,
    *,
};
use lesportal_ui::{
    Input, ScrollContainer,
    design::{self, Disableable, field as column, hint, inline_row as row},
};
use std::rc::Rc;

const SOURCES: [Source; 4] = [
    Source::Inline,
    Source::File,
    Source::Program,
    Source::Shortcut,
];

fn field(title: &'static str, control: impl IntoElement) -> Div {
    design::compact_field()
        .child(design::field_label(title))
        .child(control)
}
impl Editor {
    fn field_issue(&self, field: IssueField, cx: &App) -> Option<Label> {
        let scale = self.embedded.as_ref().map_or(1., |e| e.text_scale);
        self.fields
            .issues
            .iter()
            .find(|(target, _)| *target == field)
            .map(|(_, message)| design::error(message.clone(), scale, cx))
    }

    fn collapsed_issues(&self, cx: &App) -> Option<Label> {
        if self.settings {
            return None;
        }
        let arguments_hidden = self.embedded.is_none() || self.fields.source != Source::Program;
        self.field_issue(IssueField::Directory, cx).or_else(|| {
            arguments_hidden
                .then(|| self.field_issue(IssueField::Arguments, cx))
                .flatten()
        })
    }

    fn input(&self, state: &Line, label: impl Into<SharedString>) -> Input {
        design::input(state)
            .aria_label(label)
            .disabled(self.pending())
    }

    // The embedded card identifies the main value. Standalone forms still
    // need a caption. Keep the control's accessible name in both layouts.
    fn action_field(&self, title: &'static str, control: impl IntoElement) -> Div {
        if self.embedded.is_some() {
            column().child(control)
        } else {
            field(title, control)
        }
    }

    fn selector(&self, id: &'static str, title: &'static str, value: &str) -> Button {
        self.button(id)
            .outline()
            .accessibility_label(format!("{title}，{value}"))
            .when(self.embedded.is_some(), |button| button.tooltip(title))
    }

    pub(super) fn button(&self, id: impl Into<ElementId>) -> Button {
        if self.embedded.is_some() {
            lesportal_ui::main_window_button(id).h(design::CONTROL_HEIGHT)
        } else {
            design::window_button(id).h(design::CONTROL_HEIGHT)
        }
    }

    pub(super) fn back_button(&self, id: &'static str, destination: &'static str) -> Button {
        design::back_button(self.button(id), destination).min_h(design::COMPACT_HEIGHT)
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
            self.button(id)
                .primary()
                .when(self.embedded.is_some(), |button| {
                    button.icon(lesportal_ui::kit_icon(gpui_kit::assets::IconName::Plus))
                }),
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
        self.popup(
            button.label(current).dropdown_caret(true),
            items,
            index,
            cx,
            choose,
        )
    }

    pub(super) fn popup(
        &self,
        button: Button,
        items: Vec<String>,
        index: Option<usize>,
        cx: &mut Context<Self>,
        choose: impl Fn(&mut Self, usize, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        let weak = cx.weak_entity();
        let choose = Rc::new(choose);
        button
            .tab_stop(true)
            .disabled(
                self.pending()
                    || self.transfer.busy()
                    || self.confirmation.is_some()
                    || self.picking,
            )
            .dropdown_menu(move |mut menu, _, _| {
                if items.len() > 8 {
                    menu = menu.scrollable(true);
                }
                for (i, label) in items.iter().enumerate() {
                    let weak = weak.clone();
                    let choose = choose.clone();
                    menu = menu.item(
                        design::menu_item(label.clone())
                            .checked(index == Some(i))
                            .on_click(move |_, w, cx| {
                                let _ = weak.update(cx, |v, cx| {
                                    if !v.pending() && v.confirmation.is_none() {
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
                        div()
                            .h(design::TARGET_HEIGHT)
                            .px(design::LIST_INSET)
                            .w_full()
                            .child(
                                design::list_button(v.button(("script", index)), selected, cx)
                                    .h(design::TARGET_HEIGHT.pixels()
                                        - design::COMPACT_INSET.pixels())
                                    .py_0()
                                    .accessibility_label(title.clone())
                                    .child(v.list_icon(&id, entry.script.source, cx))
                                    .child(Label::new(title.clone()).truncate().min_w_0())
                                    .tooltip(title)
                                    .disabled(v.pending())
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
            .pt(design::COMPACT_PADDING)
            .border_r(design::HAIRLINE.pixels())
            .border_color(cx.theme().border)
            .child(
                design::form_row()
                    .px(design::COMPACT_PADDING)
                    .child(design::section_title("我的动作", 1.))
                    .child(design::count_badge(self.entries.len().to_string(), 1., cx)),
            )
            .child(
                div()
                    .px(design::LIST_INSET)
                    .child(self.new_action_menu("new-action", cx)),
            )
            .child(
                design::actions()
                    .px(design::LIST_INSET)
                    .child(self.import_button(cx))
                    .child(self.export_button(cx)),
            )
            .when(self.needs_sync, |side| {
                side.child(
                    div()
                        .px(design::LIST_INSET)
                        .child(self.retry_sync_button(cx)),
                )
            })
            .child(
                ScrollContainer::uniform_list(
                    uniform_list("script-list", self.entries.len(), render)
                        .flex_1()
                        .min_h_0()
                        .w_full(),
                    &self.list_scroll,
                )
                .with_subtle_scrollbar(),
            )
    }

    fn path(
        &self,
        state: &Line,
        label: &'static str,
        id: &'static str,
        which: PathField,
        cx: &mut Context<Self>,
    ) -> Div {
        let issue = self.location_issue(which, cx);
        let control = row()
            .child(div().min_w_0().flex_1().child(self.input(state, label)))
            .child(
                self.button(id)
                    .outline()
                    .label(if issue.is_some() {
                        "重新定位…"
                    } else {
                        "浏览…"
                    })
                    .tab_stop(true)
                    .disabled(self.pending())
                    .on_click(cx.listener(move |v, _, w, cx| v.pick(which, w, cx))),
            );
        let group = if which == PathField::Content {
            self.action_field(label, control)
        } else {
            field(label, control)
        };
        let field = match which {
            PathField::Content => IssueField::Content,
            PathField::Directory => IssueField::Directory,
            PathField::Interpreter => IssueField::Executable,
            PathField::Binding => IssueField::Environment,
        };
        group
            .children(self.field_issue(field, cx))
            .when_some(issue, |group, reason| {
                group.child(design::error(reason.to_owned(), 1., cx))
            })
    }

    fn arguments(&self, profile: bool, cx: &mut Context<Self>) -> Div {
        let (inputs, title, id) = if profile {
            (&self.fields.profile_args, "解释器启动参数", "profile-args")
        } else {
            (&self.fields.arguments, "固定参数", "script-args")
        };
        let mut group = column().child(
            row()
                .when(self.embedded.is_some(), |line| {
                    line.flex_wrap().gap(design::GROUP_GAP)
                })
                .when(self.embedded.is_none(), |line| line.justify_between())
                .child(design::field_label(title))
                .child(
                    self.button(if profile {
                        "add-profile-arg"
                    } else {
                        "add-script-arg"
                    })
                    .when(self.embedded.is_some(), |button| {
                        button
                            .ghost()
                            .icon(lesportal_ui::kit_icon(gpui_kit::assets::IconName::Plus))
                    })
                    .when(self.embedded.is_none(), |button| button.outline())
                    .small()
                    .label("添加参数")
                    .tab_stop(true)
                    .disabled(self.pending())
                    .on_click(cx.listener(move |v, _, w, cx| {
                        let item = draft_line("", "参数值", w, cx);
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
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(self.input(state, label.clone())),
                    )
                    .child(
                        self.button((id, index))
                            .ghost()
                            .small()
                            .label("移除")
                            .tooltip(format!("移除{label}"))
                            .tab_stop(true)
                            .disabled(self.pending())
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
        group.children(self.field_issue(
            if profile {
                IssueField::ProfileArguments
            } else {
                IssueField::Arguments
            },
            cx,
        ))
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
        let binding = f.binding(cx);
        let probe = self.current_check(cx);
        let checking = probe.is_some_and(|probe| probe.checking);
        let status = probe.and_then(|probe| probe.result.as_ref());
        let mut check = self
            .button("locate")
            .ghost()
            .small()
            .min_w(design::TYPE_AUXILIARY.size() * 5. + design::ROW_PADDING_X.pixels() * 2.)
            .label(if checking {
                "正在检查…"
            } else {
                "检查解释器"
            })
            .tab_stop(true)
            .disabled(self.pending() || checking)
            .on_click(cx.listener(|v, _, _, cx| v.check_environment(cx)));
        // Keep automatic detection out of the writing area. The full path remains
        // available on hover and explicitly bound locations always stay visible.
        let compact = self.embedded.is_some() && binding.is_none();
        if compact && let Some(Ok(path)) = status {
            let prefix = if checking {
                "上次找到"
            } else {
                "已找到"
            };
            check = check.tooltip(format!("{prefix} {}", path.display()));
        } else if checking && status.is_some() {
            check = check.tooltip("正在重新检查，当前显示上次的结果");
        }
        let menu = self.menu_trigger(
            self.selector("environment", "运行环境", &title),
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
        let picker = if let Some(embedded) = &self.embedded {
            // Match the name/type grid and let the check action wrap on narrow pages.
            design::actions().child(
                column()
                    .w(px(210.) * embedded.text_scale)
                    .max_w_full()
                    .flex_grow_1()
                    .child(menu),
            )
        } else {
            design::actions().child(menu)
        };
        let mut content = column()
            .child(self.action_field("运行环境", picker.child(check)))
            .children(self.field_issue(IssueField::Environment, cx));
        match status {
            Some(Ok(path)) if !compact => {
                let prefix = if checking {
                    "上次为"
                } else if binding.is_some() {
                    "已绑定"
                } else {
                    "已找到"
                };
                content = content.child(hint(format!("{prefix}  {}", path.display()), cx));
            }
            Some(Err(message)) => content = content.child(design::error(message.clone(), 1., cx)),
            None if !compact => {
                let message = match (checking, binding.as_deref()) {
                    (true, Some(path)) if !path.is_empty() => format!("检查中  {path}"),
                    (true, _) => "正在检查解释器…".to_owned(),
                    (false, _) => "当前解释器尚未检查".to_owned(),
                };
                content = content.child(hint(message, cx));
            }
            _ => {}
        }
        if binding.is_some() {
            let mut controls = design::actions().child(
                self.button("rebind-file")
                    .ghost()
                    .small()
                    .label("重新定位解释器…")
                    .tab_stop(true)
                    .disabled(self.pending())
                    .on_click(cx.listener(|v, _, w, cx| v.pick(PathField::Binding, w, cx))),
            );
            controls = controls.child(
                self.button("rebind-auto")
                    .ghost()
                    .small()
                    .label("使用当前检测位置")
                    .tab_stop(true)
                    .disabled(self.pending())
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.fields.interpreter_path = None;
                        v.check_environment(cx);
                        cx.notify();
                    })),
            );
            content = content.child(controls);
        }
        if f.interpreter == Interpreter::Wsl {
            let mut selection = row().child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.input(&f.distribution, "WSL 发行版")),
            );
            if let Some(probe) = probe
                && !probe.distributions.is_empty()
            {
                let mut items = vec!["使用默认发行版".to_owned()];
                items.extend(probe.distributions.iter().cloned());
                let names = probe.distributions.clone();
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
            } else {
                // Match choose() even before WSL returns, keeping the input in place.
                selection = selection.child(
                    self.button("wsl-distro")
                        .outline()
                        .label("选择发行版")
                        .dropdown_caret(true)
                        .disabled(true)
                        .tooltip(if checking {
                            "正在读取发行版…"
                        } else {
                            "未读取到发行版，可手动输入名称"
                        }),
                );
            }
            content = content.child(
                field("WSL 发行版", selection)
                    .children(self.field_issue(IssueField::Distribution, cx)),
            );
        }
        if custom {
            let passing = [Passing::File, Passing::Text];
            content = content
                .child(
                    field("环境名称", self.input(&f.profile_name, "自定义环境名称"))
                        .children(self.field_issue(IssueField::ProfileName, cx)),
                )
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
                .child(
                    field("脚本扩展名", self.input(&f.extension, "脚本扩展名"))
                        .children(self.field_issue(IssueField::Extension, cx)),
                )
                .child(self.arguments(true, cx));
        }
        content
    }

    fn mode_field(&self, cx: &mut Context<Self>) -> Div {
        let f = &self.fields;
        let mut modes = vec![RunMode::Silent, RunMode::Terminal];
        if f.source == Source::Program {
            modes.push(RunMode::Launch);
        }
        self.action_field(
            "运行方式",
            self.menu_trigger(
                self.selector("mode", "运行方式", f.mode.label()),
                f.mode.label(),
                modes.iter().map(|m| m.label().to_owned()).collect(),
                modes.iter().position(|m| *m == f.mode),
                cx,
                move |v, i, _, _| v.fields.mode = modes[i],
            ),
        )
    }

    fn options(&self, cx: &mut Context<Self>) -> Div {
        let f = &self.fields;
        design::group()
            .when(self.embedded.is_none(), |group| {
                group.child(self.mode_field(cx))
            })
            .child(self.path(&f.cwd, "工作目录", "pick-folder", PathField::Directory, cx))
            .when(
                self.embedded.is_none() || f.source != Source::Program,
                |group| group.child(self.arguments(false, cx)),
            )
            .child(
                design::checkbox("elevated")
                    .label("以管理员身份运行")
                    .checked(f.elevated)
                    .tab_stop(true)
                    .disabled(self.pending())
                    .on_change(cx.listener(|v, on, _, cx| {
                        v.fields.elevated = *on;
                        cx.notify();
                    })),
            )
    }

    fn result(&self, cx: &mut Context<Self>) -> Option<Div> {
        let run = self.selected_run()?;
        let mut header = design::form_row()
            .flex_wrap()
            .child(design::section_title("最近一次运行", 1.));
        if run.active {
            let execution = run.execution.clone();
            header = header.child(
                self.button("stop")
                    .outline()
                    .small()
                    .label("停止")
                    .tab_stop(true)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.stop_run(&execution);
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
        let mut group = if self.embedded.is_some() {
            column()
        } else {
            design::divided_group(cx)
        }
        .child(header)
        .child(Label::new(run.summary.clone()));
        for (id, title, text) in [
            ("stdout", "标准输出", &run.stdout),
            ("stderr", "错误输出", &run.stderr),
        ] {
            if !text.is_empty() {
                let viewport = design::code_block(id, text.clone(), design::CODE_OUTPUT_HEIGHT, cx);
                group = group.child(field(
                    title,
                    ScrollContainer::vertical(viewport).with_subtle_scrollbar(),
                ));
            }
        }
        Some(group)
    }

    fn source_field(&self, cx: &mut Context<Self>) -> Div {
        let f = &self.fields;
        let sources = self.sources();
        self.action_field(
            "动作类型",
            self.menu_trigger(
                self.selector("source", "动作类型", f.source.label()),
                f.source.label(),
                sources.iter().map(|s| s.label().to_owned()).collect(),
                sources.iter().position(|s| *s == f.source),
                cx,
                move |v, i, _, cx| v.set_source(sources[i], cx),
            ),
        )
    }

    fn example(&self, cx: &mut Context<Self>) -> Option<Div> {
        let f = &self.fields;
        if self.selected.is_none()
            && f.source == Source::Inline
            && f.interpreter == Interpreter::WindowsPowerShell
            && f.body.read(cx).value().is_empty()
        {
            return Some(
                row().child(
                    self.button("notepad-example")
                        .ghost()
                        .small()
                        .label("填入「打开记事本」示例")
                        .tab_stop(true)
                        .disabled(self.pending())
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
        None
    }

    fn action_content(&self, cx: &mut Context<Self>) -> Div {
        let f = &self.fields;
        match f.source {
            Source::Inline => self
                .action_field(
                    "脚本正文",
                    design::code_text(design::textarea(&f.body), 1.)
                        .aria_label("脚本正文")
                        .disabled(self.pending()),
                )
                .children(self.field_issue(IssueField::Content, cx)),
            Source::File => self.path(
                &f.path,
                "脚本文件",
                "browse-content",
                PathField::Content,
                cx,
            ),
            Source::Program => self.path(
                &f.path,
                "可执行程序",
                "browse-content",
                PathField::Content,
                cx,
            ),
            Source::Shortcut => self.shortcut_form(cx),
        }
    }

    fn editing_title(&self, cx: &App) -> Label {
        let name = self.fields.name.read(cx).value();
        let verb = if self.selected.is_some() {
            "编辑"
        } else {
            "新建"
        };
        let title = if name.trim().is_empty() {
            format!("{verb}{}", self.fields.source.label())
        } else {
            format!("{verb} · {}", name.trim())
        };
        let scale = self.embedded.as_ref().map_or(1., |e| e.text_scale);
        design::card_title(Label::new(title).truncate().min_w_0(), scale)
    }

    fn run_options_summary(&self, cx: &App) -> String {
        let f = &self.fields;
        let mut summary = Vec::new();
        if self.embedded.is_none() {
            summary.push(f.mode.label().to_owned());
        }
        if f.elevated {
            summary.push("管理员".to_owned());
        }
        if !f.cwd.read(cx).value().trim().is_empty() {
            summary.push("自定义工作目录".to_owned());
        }
        if (self.embedded.is_none() || f.source != Source::Program) && !f.arguments.is_empty() {
            summary.push(format!("{} 个固定参数", f.arguments.len()));
        }
        summary.join(" · ")
    }

    fn options_toggle(&self, cx: &mut Context<Self>) -> Div {
        let scale = self.embedded.as_ref().map_or(1., |e| e.text_scale);
        let toggle = design::disclosure(self.button("options"), "运行设置", self.settings)
            .on_click(cx.listener(|v, _, _, cx| {
                v.settings = !v.settings;
                cx.notify();
            }));
        let summary = self.run_options_summary(cx);
        design::actions()
            .border_t(design::HAIRLINE.pixels())
            .border_color(cx.theme().border)
            .pt(design::FIELD_GAP)
            .child(toggle)
            .when(!self.settings && !summary.is_empty(), |line| {
                line.child(design::muted(summary, scale, cx))
            })
    }

    fn form(&self, cx: &mut Context<Self>) -> Div {
        let f = &self.fields;
        if self.read_only_record() {
            return column().child(hint(super::TRUNCATED_DEFINITION, cx));
        }
        let mut form = column()
            .gap(design::space::LG)
            .child(self.editing_title(cx))
            .when_some(
                self.selected
                    .as_ref()
                    .and_then(|id| self.entries.iter().find(|e| &e.id == id))
                    .filter(|e| !e.pending.is_empty()),
                |form, entry| {
                    form.child(design::error(
                        format!("待配置 · {}", entry.pending.join("；")),
                        1.,
                        cx,
                    ))
                },
            )
            .child(
                row()
                    .items_start()
                    .when(self.supports_icons(), |row| {
                        row.child(field("图标", self.icon_button(None, cx)).flex_shrink_0())
                    })
                    .child(
                        div().flex_1().min_w_0().child(
                            field("动作名称", self.input(&f.name, "动作名称"))
                                .children(self.field_issue(IssueField::Name, cx)),
                        ),
                    ),
            )
            .child(self.source_field(cx));
        if matches!(f.source, Source::Inline | Source::File) {
            form = form.child(self.environment(cx));
        }
        form = form.child(self.action_content(cx));
        if f.source == Source::Shortcut {
            return form;
        }
        form = form.children(self.example(cx));
        form = form
            .child(self.options_toggle(cx))
            .children(self.collapsed_issues(cx));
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
            .p(design::COMPACT_PADDING)
            .when(self.embedded.is_some(), |bar| bar.px_0().pb_0())
            .border_t(design::HAIRLINE.pixels())
            .border_color(cx.theme().border);
        if let Some(nav) = &self.confirmation {
            let delete = matches!(nav, Navigation::Delete);
            let importing = matches!(self.transfer, Transfer::Import(_));
            let offer_save = self.embedded.is_some() && !delete && !importing;
            let issue = self.fields.issues.first().filter(|_| offer_save);
            return footer
                .child(Label::new(if delete {
                    let name = self
                        .entries
                        .iter()
                        .find(|e| Some(&e.id) == self.selected.as_ref())
                        .map_or("此动作", |entry| entry.script.name.as_str());
                    format!("删除「{name}」？未保存的修改将丢弃。共享或运行中使用的文件会保留。")
                } else if importing && matches!(nav, Navigation::Close) && self.dirty(cx) {
                    "关闭窗口将放弃导入预览和当前动作中未保存的修改。".to_owned()
                } else if importing {
                    "离开导入预览将放弃本次导入配置的修改。".to_owned()
                } else {
                    "当前动作有未保存的修改。".to_owned()
                }))
                .when_some(issue, |bar, (_, message)| {
                    bar.child(design::error(message.clone(), 1., cx))
                })
                .child(
                    design::actions()
                        .when(offer_save, |bar| {
                            bar.child(
                                self.button("save-before-leaving")
                                    .primary()
                                    .label("保存并返回")
                                    .tab_stop(true)
                                    .disabled(issue.is_some())
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        let destination = v.confirmation.take();
                                        if let Some(e) = &mut v.embedded {
                                            e.after_save = destination;
                                        }
                                        v.save(false, cx);
                                        if !v.pending()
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
            footer = footer.child(design::caption(Label::new(self.notice.clone()), 1.));
        }
        let embedded = self.embedded.is_some();
        // A saved, unchanged script can still be run from its editor.
        let unchanged = embedded && self.selected.is_some() && !self.dirty(cx);
        let blocked = self.pending()
            || self.read_only_record()
            || !self.fields.issues.is_empty()
            || (embedded && (self.picking || self.icons.loading || self.recording.is_some()));
        let save = self
            .button("save")
            .primary()
            .label(if embedded { "保存动作" } else { "保存" })
            .tab_stop(true)
            .disabled(blocked || unchanged)
            .when(unchanged, |button| button.tooltip("动作内容未修改。"))
            .on_click(cx.listener(|v, _, _, cx| v.save(false, cx)));
        let mut actions = design::actions().justify_end();
        if embedded {
            actions = actions.child(
                self.button("cancel-editor")
                    .ghost()
                    .label(if unchanged { "完成" } else { "取消" })
                    .tab_stop(true)
                    .disabled(self.is_busy())
                    .on_click(cx.listener(|v, _, w, cx| v.navigate(Navigation::List, w, cx))),
            );
        }
        let run = (self.fields.source != Source::Shortcut).then(|| {
            self.button("run")
                .outline()
                .label(if self.fields.elevated {
                    "保存并运行（管理员）"
                } else {
                    "保存并运行"
                })
                .when(self.fields.elevated, |button| {
                    button
                        .icon(
                            lesportal_ui::kit_icon(gpui_kit::assets::IconName::Shield)
                                .text_color(cx.theme().warning),
                        )
                        .tooltip("先保存动作，运行时将申请管理员权限")
                })
                .tab_stop(true)
                .disabled(blocked)
                .on_click(cx.listener(|v, _, _, cx| v.save(true, cx)))
        });
        actions = if embedded {
            actions.children(run).child(save)
        } else {
            actions.child(save).children(run)
        };
        let more = row().when(!embedded && self.selected.is_some(), |slot| {
            slot.child(self.action_menu(cx)).child(
                self.button("delete")
                    .ghost()
                    .label("删除")
                    .tab_stop(true)
                    .disabled(self.pending())
                    .on_click(cx.listener(|v, _, w, cx| v.navigate(Navigation::Delete, w, cx))),
            )
        });
        footer.child(design::form_row().flex_wrap().child(more).child(actions))
    }
}

impl Render for Editor {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(picker) = &self.icons.picker
            && self.confirmation.is_none()
        {
            return column().size_full().min_h_0().child(
                ScrollContainer::vertical(
                    div()
                        .id("script-icon-picker")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .p(design::COMPACT_PADDING)
                        .child(picker.clone()),
                )
                .with_scrollbar(),
            );
        }
        if matches!(self.transfer, Transfer::None) {
            self.fields.issues = self.new_action_issues(cx);
        }
        if self.confirmation.is_some()
            && (self.embedded.is_some() || matches!(self.transfer, Transfer::Import(_)))
        {
            return column().size_full().min_h_0().child(
                ScrollContainer::vertical(
                    column()
                        .id("embedded-script-confirm")
                        .flex_1()
                        .min_h_0()
                        .child(self.footer(cx).pr_0()),
                )
                .with_scrollbar(),
            );
        }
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
                    .p(design::space::XL)
                    .child(design::card_title(Label::new("创建第一个脚本动作"), 1.))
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
            .p(design::CARD_PADDING)
            .child(self.form(cx));
        page.child(
            column()
                .flex_1()
                .min_h_0()
                .gap_0()
                .child(ScrollContainer::vertical(body).with_scrollbar())
                .child(self.footer(cx)),
        )
    }
}
