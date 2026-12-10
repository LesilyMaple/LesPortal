use super::*;
use crate::{
    model::{Interpreter, Script, Source},
    ui::fields::{Line, line},
    ui::import_types::{ImportDecision, ImportDisposition, ImportKind},
};
use lesportal_ui::{Input, SECONDARY_TEXT_SIZE, ScrollContainer};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Location {
    Target,
    Directory,
    Interpreter,
}

pub(in crate::ui) struct ImportPanel {
    pub(super) token: String,
    rows: Vec<ImportRow>,
    choices: Vec<ImportDecision>,
    index: usize,
    details: bool,
    original: bool,
    pub(super) busy: bool,
    inputs: RowInputs,
    scroll: UniformListScrollHandle,
}

struct RowInputs {
    target: Line,
    directory: Line,
    interpreter: Line,
    distribution: Line,
}

impl RowInputs {
    fn new(
        row: &ImportRow,
        choice: &ImportDecision,
        w: &mut Window,
        cx: &mut Context<Editor>,
    ) -> Self {
        let base = &row.proposed;
        Self {
            target: line(
                choice.target_path.as_deref().unwrap_or(&base.path),
                "本机文件路径",
                w,
                cx,
            ),
            directory: line(
                choice
                    .working_directory
                    .as_deref()
                    .unwrap_or(&base.working_directory),
                "使用默认工作目录",
                w,
                cx,
            ),
            interpreter: line(
                choice.interpreter_path.as_deref().unwrap_or_default(),
                "选择本机解释器程序",
                w,
                cx,
            ),
            distribution: line(
                choice.distribution.as_deref().unwrap_or(&base.distribution),
                "使用默认发行版",
                w,
                cx,
            ),
        }
    }
    fn field(&self, location: Location) -> &Line {
        match location {
            Location::Target => &self.target,
            Location::Directory => &self.directory,
            Location::Interpreter => &self.interpreter,
        }
    }
}

impl ImportPanel {
    pub(super) fn new(
        token: String,
        rows: Vec<ImportRow>,
        w: &mut Window,
        cx: &mut Context<Editor>,
    ) -> Self {
        let choices = rows
            .iter()
            .map(ImportRow::default_decision)
            .collect::<Vec<_>>();
        let inputs = RowInputs::new(&rows[0], &choices[0], w, cx);
        Self {
            token,
            rows,
            choices,
            index: 0,
            details: false,
            original: false,
            busy: false,
            inputs,
            scroll: UniformListScrollHandle::new(),
        }
    }
    fn flush(&mut self, cx: &App) {
        let row = &self.rows[self.index];
        let base = &row.proposed;
        if base.source == Source::Shortcut {
            return;
        }
        let choice = &mut self.choices[self.index];
        let value = |input: &Line| input.read(cx).value().to_string();
        if row.attachment.is_none() && base.source != Source::Inline {
            let path = value(&self.inputs.target);
            choice.target_path =
                (choice.target_path.is_some() || path != base.path).then_some(path);
        }
        let cwd = value(&self.inputs.directory);
        choice.working_directory =
            (choice.working_directory.is_some() || cwd != base.working_directory).then_some(cwd);
        if base.source != Source::Program {
            let path = value(&self.inputs.interpreter);
            choice.interpreter_path = (!path.trim().is_empty()).then_some(path);
            let distro = value(&self.inputs.distribution);
            choice.distribution = (distro != base.distribution).then_some(distro);
        }
    }
    fn select(&mut self, index: usize, w: &mut Window, cx: &mut Context<Editor>) {
        if self.busy || index == self.index || index >= self.rows.len() {
            return;
        }
        self.flush(cx);
        self.index = index;
        self.inputs = RowInputs::new(&self.rows[index], &self.choices[index], w, cx);
        self.original = false;
    }
    pub(super) fn relocate(
        &mut self,
        index: usize,
        field: Location,
        value: String,
        w: &mut Window,
        cx: &mut Context<Editor>,
    ) {
        if self.index == index && !self.busy {
            // Choosing the original path explicitly also authorizes a previously unprobed location.
            let slot = match field {
                Location::Target => &mut self.choices[index].target_path,
                Location::Directory => &mut self.choices[index].working_directory,
                Location::Interpreter => &mut self.choices[index].interpreter_path,
            };
            *slot = Some(value.clone());
            self.inputs
                .field(field)
                .update(cx, |input, cx| input.set_value(value, w, cx));
        }
    }
}

fn disposition(choice: ImportDisposition, row: &ImportRow) -> &'static str {
    match choice {
        ImportDisposition::Add => "新增",
        ImportDisposition::Skip => "跳过",
        ImportDisposition::Update
            if row.kind == ImportKind::Identical && row.can_adopt_attachment =>
        {
            "改用包内副本"
        }
        ImportDisposition::Update => "更新",
        ImportDisposition::Copy => "另存副本",
    }
}
fn kind_label(kind: ImportKind) -> &'static str {
    match kind {
        ImportKind::New => "新动作",
        ImportKind::Identical => "与本机相同",
        ImportKind::Conflict => "与本机有差异",
    }
}
fn options(row: &ImportRow) -> &'static [ImportDisposition] {
    use ImportDisposition::*;
    match row.kind {
        ImportKind::New => &[Add, Skip],
        ImportKind::Identical if row.can_adopt_attachment => &[Skip, Update, Copy],
        ImportKind::Identical => &[Skip, Copy],
        ImportKind::Conflict => &[Skip, Update, Copy],
    }
}

fn arguments(args: &[String]) -> String {
    serde_json::to_string(args).unwrap_or_default()
}

fn describe(script: &Script) -> Vec<(&'static str, String)> {
    let mut result = vec![
        ("动作名称", script.name.clone()),
        ("动作类型", script.source.label().to_owned()),
    ];
    if script.source == Source::Shortcut {
        result.push((
            "发送的按键",
            script.chord.map(|c| c.to_string()).unwrap_or_default(),
        ));
        return result;
    }
    result.extend([
        (
            "运行环境",
            if script.source == Source::Program {
                String::new()
            } else {
                script.interpreter.label().to_owned()
            },
        ),
        (
            "绑定解释器",
            script.interpreter_path.clone().unwrap_or_default(),
        ),
        ("运行方式", script.mode.label().to_owned()),
        (
            "以管理员身份运行",
            if script.elevated { "是" } else { "否" }.to_owned(),
        ),
        (
            "工作目录",
            if script.working_directory.is_empty() {
                "默认".into()
            } else {
                script.working_directory.clone()
            },
        ),
        ("固定参数", arguments(&script.arguments)),
        ("文件或程序路径", script.path.clone()),
        ("WSL 发行版", script.distribution.clone()),
    ]);
    let profile = script.profile.as_ref();
    result.extend([
        (
            "自定义环境",
            profile.map(|p| p.name.clone()).unwrap_or_default(),
        ),
        (
            "解释器程序",
            profile.map(|p| p.executable.clone()).unwrap_or_default(),
        ),
        (
            "解释器启动参数",
            profile.map(|p| arguments(&p.arguments)).unwrap_or_default(),
        ),
        (
            "脚本传入方式",
            profile
                .map(|p| p.passing.label().to_owned())
                .unwrap_or_default(),
        ),
        (
            "脚本扩展名",
            profile.map(|p| p.extension.clone()).unwrap_or_default(),
        ),
    ]);
    result
}

pub(in crate::ui) fn facts(script: &Script, cx: &App) -> Div {
    let mut panel = column().gap(px(4.));
    for (key, value) in describe(script) {
        if value.is_empty() {
            continue;
        }
        panel = panel.child(
            row()
                .flex_wrap()
                .items_start()
                .child(div().min_w(px(96.)).child(hint(key, cx)))
                .child(div().min_w(px(120.)).flex_1().child(Label::new(value))),
        );
    }
    panel
}

fn code(title: &'static str, text: &str, id: &'static str) -> Div {
    column()
        .child(Label::new(title).font_weight(FontWeight::MEDIUM))
        .child(ScrollContainer::vertical(
            div()
                .id(id)
                .max_h(px(220.))
                .min_w_0()
                .child(Label::new(text.to_owned()).font_family("Consolas")),
        ))
}

fn differences(old: &Script, updated: &Script, cx: &App) -> Div {
    let mut diff = column()
        .gap(px(8.))
        .child(Label::new("与本机的差异").font_weight(FontWeight::SEMIBOLD));
    let before_fields = describe(old);
    let after_fields = describe(updated);
    let mut keys: Vec<_> = before_fields.iter().map(|(key, _)| *key).collect();
    for (key, _) in &after_fields {
        if !keys.contains(key) {
            keys.push(*key);
        }
    }
    for key in keys {
        let value = |fields: &[(&str, String)]| {
            fields
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        let (before, after) = (value(&before_fields), value(&after_fields));
        if before == after {
            continue;
        }
        diff = diff.child(
            column()
                .gap_0()
                .child(Label::new(key))
                .child(hint(
                    format!(
                        "本机  {}",
                        if before.is_empty() {
                            "（空）"
                        } else {
                            &before
                        }
                    ),
                    cx,
                ))
                .child(Label::new(format!(
                    "导入  {}",
                    if after.is_empty() {
                        "（空）"
                    } else {
                        &after
                    }
                ))),
        );
    }
    if old.body != updated.body {
        diff = diff
            .child(code("本机正文", &old.body, "before-body"))
            .child(code("导入正文", &updated.body, "after-body"));
    }
    diff
}

impl Editor {
    fn location(
        &self,
        p: &ImportPanel,
        title: &'static str,
        id: &'static str,
        field: Location,
        cx: &mut Context<Self>,
    ) -> Div {
        column().gap(px(4.)).child(hint(title, cx)).child(
            row()
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(p.inputs.field(field))
                            .aria_label(title)
                            .disabled(p.busy),
                    ),
                )
                .child(
                    self.button(id)
                        .small()
                        .outline()
                        .label("重新定位…")
                        .tab_stop(true)
                        .disabled(p.busy || self.picking)
                        .on_click(cx.listener(move |v, _, w, cx| {
                            let Transfer::Import(p) = &v.transfer else {
                                return;
                            };
                            let intent = OpenFiles::Relocate {
                                token: p.token.clone(),
                                index: p.index,
                                field,
                            };
                            v.choose_files(intent, w, cx);
                        })),
                ),
        )
    }

    fn preview_detail(&self, p: &ImportPanel, cx: &mut Context<Self>) -> Div {
        let item = &p.rows[p.index];
        let choice = &p.choices[p.index];
        let script = &item.proposed;
        let choices = options(item);
        let mut detail = column()
            .p(px(12.))
            .gap(px(12.))
            .child(
                Label::new(script.name.clone())
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(hint(
                if script.source == Source::Shortcut {
                    format!(
                        "{} · {} · {}",
                        kind_label(item.kind),
                        script.source.label(),
                        script
                            .chord
                            .map(|chord| chord.to_string())
                            .unwrap_or_default()
                    )
                } else {
                    format!(
                        "{} · {}{} · {}{}",
                        kind_label(item.kind),
                        script.source.label(),
                        if script.source == Source::Program {
                            String::new()
                        } else {
                            format!(
                                " · {}",
                                choice.interpreter.unwrap_or(script.interpreter).label()
                            )
                        },
                        script.mode.label(),
                        if script.elevated {
                            " · 以管理员身份运行"
                        } else {
                            ""
                        }
                    )
                },
                cx,
            ))
            .child(
                row().flex_wrap().child(Label::new("导入方式")).child(
                    self.choose(
                        "import-disposition",
                        disposition(choice.disposition, item),
                        choices
                            .iter()
                            .map(|c| disposition(*c, item).to_owned())
                            .collect(),
                        choices.iter().position(|c| *c == choice.disposition),
                        cx,
                        move |v, i, _, _| {
                            if let Transfer::Import(p) = &mut v.transfer
                                && !p.busy
                            {
                                p.choices[p.index].disposition = choices[i];
                            }
                        },
                    ),
                ),
            );
        if let Some(file) = &item.attachment {
            detail = detail.child(hint(
                format!(
                    "附带主脚本  {} · {} 字节。导入后使用插件保存的副本。",
                    file.name, file.size
                ),
                cx,
            ));
            if item.kind == ImportKind::Identical && item.can_adopt_attachment {
                detail = detail.child(hint(
                    "选择「改用包内副本」只会切换当前动作的文件引用，原脚本文件会保留。",
                    cx,
                ));
            } else if item.kind == ImportKind::Conflict {
                detail = detail.child(hint("更新只切换动作引用，原脚本文件会保留。", cx));
            }
        } else if matches!(script.source, Source::File | Source::Program) {
            detail = detail.child(hint(format!("仅引用路径  {}", script.path), cx));
        }
        for issue in &item.issues {
            detail = detail.child(hint(issue.clone(), cx).text_color(cx.theme().danger));
        }
        if !item.issues.is_empty() || item.needs_shell_choice {
            detail = detail.child(hint(
                "可以先导入。仍缺少的配置需在脚本管理中补齐后才能运行。",
                cx,
            ));
        }
        if script.source != Source::Shortcut && item.needs_shell_choice {
            let engines = [None, Some(Interpreter::GitBash), Some(Interpreter::Wsl)];
            let labels = ["稍后配置", "Git Bash", "WSL"];
            let selected = engines
                .iter()
                .position(|e| *e == choice.interpreter)
                .unwrap_or(0);
            detail = detail.child(row().flex_wrap().child(Label::new(".sh 解释器")).child(
                self.choose(
                    "import-shell",
                    labels[selected],
                    labels.iter().map(|s| s.to_string()).collect(),
                    Some(selected),
                    cx,
                    move |v, i, w, cx| {
                        if let Transfer::Import(p) = &mut v.transfer
                            && !p.busy
                        {
                            p.choices[p.index].interpreter = engines[i];
                            p.inputs
                                .interpreter
                                .update(cx, |input, cx| input.set_value("", w, cx));
                        }
                    },
                ),
            ));
        }
        if matches!(
            choice.interpreter.unwrap_or(script.interpreter),
            Interpreter::Wsl
        ) && matches!(script.source, Source::Inline | Source::File)
        {
            detail = detail.child(
                column().gap_0().child(hint("WSL 发行版", cx)).child(
                    Input::new(&p.inputs.distribution)
                        .aria_label("导入后使用的 WSL 发行版")
                        .disabled(p.busy),
                ),
            );
        }
        if script.source != Source::Shortcut && (!item.issues.is_empty() || p.details) {
            if script.source != Source::Inline && item.attachment.is_none() {
                detail = detail.child(self.location(
                    p,
                    "文件或程序位置",
                    "relocate-target",
                    Location::Target,
                    cx,
                ));
            }
            if script.source != Source::Program {
                detail = detail.child(self.location(
                    p,
                    "指定本机解释器（可选）",
                    "relocate-runtime",
                    Location::Interpreter,
                    cx,
                ));
            }
            detail = detail.child(self.location(
                p,
                "本机工作目录",
                "relocate-cwd",
                Location::Directory,
                cx,
            ));
        }
        detail = detail.child(
            row().flex_wrap().child(
                self.button("preview-details")
                    .outline()
                    .small()
                    .label(if script.source == Source::Shortcut {
                        if p.details {
                            "收起动作详情"
                        } else if item.kind == ImportKind::Conflict {
                            "展开按键与差异"
                        } else {
                            "展开动作详情"
                        }
                    } else if p.details {
                        "收起设置与正文"
                    } else if item.kind == ImportKind::Conflict {
                        "展开设置、正文与差异"
                    } else {
                        "展开设置与正文"
                    })
                    .tab_stop(true)
                    .on_click(cx.listener(|v, _, _, cx| {
                        if let Transfer::Import(p) = &mut v.transfer {
                            p.details = !p.details;
                        }
                        cx.notify();
                    })),
            ),
        );
        if p.details {
            if let Some(old) = &item.existing
                && item.kind == ImportKind::Conflict
            {
                detail = detail.child(differences(&old.script, script, cx));
                if item.attachment_changed {
                    detail =
                        detail.child(hint("附带的主脚本与本机内容不同，或原文件已无法核实。", cx));
                }
            }
            detail = detail
                .child(Label::new("动作设置").font_weight(FontWeight::SEMIBOLD))
                .child(facts(script, cx));
            if script.source == Source::Inline
                && item.existing.as_ref().is_none_or(|e| {
                    item.kind != ImportKind::Conflict || e.script.body == script.body
                })
            {
                detail = detail.child(code("脚本正文", &script.body, "inline-preview"));
            }
            if let Some(attachment) = &item.attachment {
                detail = detail.child(code(
                    "主脚本内容预览",
                    &attachment.preview,
                    "attachment-preview",
                ));
            }
            if item.incoming != item.proposed {
                detail = detail.child(
                    row().child(
                        self.button("source-settings")
                            .ghost()
                            .small()
                            .label(if p.original {
                                "收起来源设置"
                            } else {
                                "查看来源设置"
                            })
                            .tab_stop(true)
                            .on_click(cx.listener(|v, _, _, cx| {
                                if let Transfer::Import(p) = &mut v.transfer {
                                    p.original = !p.original;
                                }
                                cx.notify();
                            })),
                    ),
                );
                if p.original {
                    detail = detail.child(facts(&item.incoming, cx));
                }
            }
        }
        detail
    }

    pub(super) fn preview_page(&self, p: &ImportPanel, w: &Window, cx: &mut Context<Self>) -> Div {
        let count = p
            .choices
            .iter()
            .filter(|c| c.disposition != ImportDisposition::Skip)
            .count();
        let header = column()
            .p(px(12.))
            .child(
                Label::new("导入预览")
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(hint(
                format!(
                    "共 {} 个动作，已选 {count} 个。已有动作默认保留本机版本。",
                    p.rows.len()
                ),
                cx,
            ))
            .child(
                row()
                    .flex_wrap()
                    .child(
                        self.button("default-imports")
                            .ghost()
                            .small()
                            .label("按默认方式选择")
                            .tab_stop(true)
                            .disabled(p.busy)
                            .on_click(cx.listener(|v, _, _, cx| {
                                if let Transfer::Import(p) = &mut v.transfer {
                                    for (row, c) in p.rows.iter().zip(&mut p.choices) {
                                        c.disposition = row.default_decision().disposition;
                                    }
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        self.button("skip-imports")
                            .ghost()
                            .small()
                            .label("全部跳过")
                            .tab_stop(true)
                            .disabled(p.busy)
                            .on_click(cx.listener(|v, _, _, cx| {
                                if let Transfer::Import(p) = &mut v.transfer {
                                    for c in &mut p.choices {
                                        c.disposition = ImportDisposition::Skip;
                                    }
                                }
                                cx.notify();
                            })),
                    ),
            );
        let primary = self
            .button("commit-import")
            .primary()
            .label(if p.busy {
                "正在导入…".into()
            } else {
                format!("导入所选动作（{count}）")
            })
            .tab_stop(true)
            .disabled(p.busy || self.picking || count == 0)
            .on_click(cx.listener(|v, _, _, cx| {
                let Transfer::Import(p) = &mut v.transfer else {
                    return;
                };
                if p.busy {
                    return;
                }
                p.flush(cx);
                p.busy = true;
                let action = Action::ApplyImport {
                    owner: v.execution.clone(),
                    token: p.token.clone(),
                    choices: p.choices.clone(),
                };
                v.notice.clear();
                v.send_transfer(action);
                cx.notify();
            }));
        if self.compact_transfer(w) {
            // The Host's settings sidebar has already claimed horizontal space.
            // Keep the selected item's settings and all navigation in one scrolling column.
            let options = p
                .rows
                .iter()
                .zip(&p.choices)
                .enumerate()
                .map(|(i, (item, choice))| {
                    format!(
                        "{} · {} · {}",
                        i + 1,
                        item.proposed.name,
                        disposition(choice.disposition, item)
                    )
                })
                .collect();
            let selector = self.choose(
                "compact-import-item",
                format!("选择条目（{} / {}）", p.index + 1, p.rows.len()),
                options,
                Some(p.index),
                cx,
                |view, index, w, cx| {
                    if let Transfer::Import(p) = &mut view.transfer {
                        p.select(index, w, cx);
                    }
                },
            );
            return column().size_full().min_h_0().child(
                ScrollContainer::vertical(
                    column()
                        .id("compact-import-preview")
                        .flex_1()
                        .min_h_0()
                        .child(header)
                        .child(row().px(px(12.)).child(selector))
                        .child(self.preview_detail(p, cx))
                        .child(self.transfer_footer(primary, cx)),
                )
                .with_scrollbar(),
            );
        }
        let render = cx.processor(|v, range: std::ops::Range<usize>, _, cx| {
            let Transfer::Import(p) = &v.transfer else {
                return Vec::new();
            };
            range
                .filter_map(|i| {
                    let item = p.rows.get(i)?;
                    let state = p.choices.get(i)?;
                    let status = format!(
                        "{} · {}{}",
                        kind_label(item.kind),
                        disposition(state.disposition, item),
                        if item.issues.is_empty() && !item.needs_shell_choice {
                            ""
                        } else {
                            " · 待配置"
                        }
                    );
                    Some(
                        div().h(px(56.)).px(px(4.)).child(
                            v.button(("import-row", i))
                                .ghost()
                                .toggled(i == p.index)
                                .accessibility_label(format!("{}，{status}", item.proposed.name))
                                .tab_stop(true)
                                .disabled(p.busy || v.picking)
                                .w_full()
                                .h_full()
                                .justify_start()
                                .child(
                                    column()
                                        .gap_0()
                                        .child(Label::new(item.proposed.name.clone()).truncate())
                                        .child(
                                            hint(status, cx)
                                                .text_size(SECONDARY_TEXT_SIZE)
                                                .truncate(),
                                        ),
                                )
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    if let Transfer::Import(p) = &mut v.transfer {
                                        p.select(i, w, cx);
                                    }
                                    cx.notify();
                                })),
                        ),
                    )
                })
                .collect::<Vec<_>>()
        });
        let navigation = column()
            .w(px(if w.viewport_size().width < px(740.) {
                155.
            } else {
                210.
            }))
            .h_full()
            .min_h_0()
            .flex_shrink_0()
            .border_r_1()
            .border_color(cx.theme().border)
            .child(ScrollContainer::uniform_list(
                uniform_list("import-items", p.rows.len(), render)
                    .flex_1()
                    .min_h_0()
                    .w_full(),
                &p.scroll,
            ));
        let content = ScrollContainer::vertical(
            div()
                .id(("import-details", p.index))
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .child(self.preview_detail(p, cx)),
        );
        column()
            .size_full()
            .min_h_0()
            .gap_0()
            .child(header)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(navigation)
                    .child(content),
            )
            .child(self.transfer_footer(primary, cx))
    }
}
