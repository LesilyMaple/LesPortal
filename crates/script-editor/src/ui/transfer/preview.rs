use super::*;
use crate::{
    model::{Interpreter, Script, Source},
    ui::fields::{Line, line},
    ui::import_types::{ImportDecision, ImportDisposition, ImportKind},
};
use lesportal_ui::{IconSurface, ScrollContainer};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Location {
    Target,
    Directory,
    Interpreter,
}

// Build views from the package snapshot, not from the changing decisions. Local
// path repairs and select/skip choices must not move the item under the pointer.
struct ImportView {
    label: &'static str,
    indices: Vec<usize>,
}

impl ImportView {
    fn for_package(rows: &[ImportRow]) -> Vec<Self> {
        let mut views = vec![Self {
            label: "全部",
            indices: (0..rows.len()).collect(),
        }];
        let mut changed = Vec::new();
        let mut pending = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            if row.kind == ImportKind::Conflict || row.different_icon() {
                changed.push(i);
            }
            if needs_setup(row) {
                pending.push(i);
            }
        }
        for (label, indices) in [("有差异", changed), ("待配置", pending)] {
            if !indices.is_empty() {
                views.push(Self { label, indices });
            }
        }
        views
    }
}

fn needs_setup(row: &ImportRow) -> bool {
    row.needs_shell_choice || !row.issues.is_empty()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PreviewLayout {
    Columns,
    Stacked,
    List,
    Detail,
}

pub(in crate::ui) struct ImportPanel {
    pub(super) token: String,
    rows: Vec<ImportRow>,
    choices: Vec<ImportDecision>,
    views: Vec<ImportView>,
    view: usize,
    index: usize,
    details: bool,
    original: bool,
    pub(super) busy: bool,
    inputs: RowInputs,
    scroll: UniformListScrollHandle,
    detail_scroll: Entity<ScrollHandle>,
    detail_page: bool,
    navigation_focus: FocusHandle,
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
            views: ImportView::for_package(&rows),
            view: 0,
            rows,
            choices,
            index: 0,
            details: false,
            original: false,
            busy: false,
            inputs,
            scroll: UniformListScrollHandle::new(),
            detail_scroll: cx.new(|_| ScrollHandle::new()),
            detail_page: false,
            navigation_focus: cx.focus_handle(),
        }
    }
    fn visible(&self) -> &[usize] {
        &self.views[self.view].indices
    }

    fn selected_outside_filter(&self, selected: usize) -> usize {
        // Count the full filtered set, including rows outside the virtual viewport.
        selected
            - self
                .visible()
                .iter()
                .filter(|&&i| self.choices[i].disposition != ImportDisposition::Skip)
                .count()
    }

    fn reset_all(&mut self) {
        for (row, choice) in self.rows.iter().zip(&mut self.choices) {
            let default = row.default_decision();
            choice.disposition = default.disposition;
            choice.use_package_icon = default.use_package_icon;
        }
    }

    fn skip_all(&mut self) {
        for choice in &mut self.choices {
            choice.disposition = ImportDisposition::Skip;
        }
    }

    fn show_view(&mut self, view: usize, w: &mut Window, cx: &mut Context<Editor>) {
        if self.busy || self.view == view {
            return;
        }
        self.view = view;
        let position = self.visible().binary_search(&self.index).unwrap_or(0);
        self.select(self.visible()[position], w, cx);
        self.scroll
            .scroll_to_item(position, ScrollStrategy::Nearest);
    }

    // The active row's text fields are not written back until selection changes
    // or import is submitted. Read them the same way for a leave request.
    fn current_choice(&self, cx: &App) -> ImportDecision {
        let row = &self.rows[self.index];
        let base = &row.proposed;
        let mut choice = self.choices[self.index].clone();
        if base.source == Source::Shortcut {
            return choice;
        }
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
        choice
    }

    fn flush(&mut self, cx: &App) {
        self.choices[self.index] = self.current_choice(cx);
    }

    pub(in crate::ui) fn dirty(&self, cx: &App) -> bool {
        let changed = |value: &Option<String>, base: &str| {
            value.as_deref().is_some_and(|s| s.trim() != base.trim())
        };
        let current = self.current_choice(cx);
        self.rows.iter().enumerate().any(|(i, row)| {
            let choice = if i == self.index {
                &current
            } else {
                &self.choices[i]
            };
            let initial = row.default_decision();
            let base = &row.proposed;
            choice.disposition != initial.disposition
                || choice.use_package_icon != initial.use_package_icon
                || choice.interpreter != initial.interpreter
                || choice.interpreter_path.is_some()
                || changed(&choice.distribution, &base.distribution)
                || changed(&choice.target_path, &base.path)
                || changed(&choice.working_directory, &base.working_directory)
        })
    }

    fn select(&mut self, index: usize, w: &mut Window, cx: &mut Context<Editor>) {
        if self.busy || index == self.index || index >= self.rows.len() {
            return;
        }
        self.flush(cx);
        self.index = index;
        self.inputs = RowInputs::new(&self.rows[index], &self.choices[index], w, cx);
        self.detail_scroll = cx.new(|_| ScrollHandle::new());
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
        ImportDisposition::IconOnly => "仅更新外观",
    }
}
fn kind_label(row: &ImportRow) -> &'static str {
    match row.kind {
        ImportKind::New => "新动作",
        ImportKind::Identical if row.different_icon() => "外观不同",
        ImportKind::Identical => "与本机相同",
        ImportKind::Conflict => "与本机有差异",
    }
}
fn options(row: &ImportRow) -> &'static [ImportDisposition] {
    use ImportDisposition::*;
    match row.kind {
        ImportKind::New => &[Add, Skip],
        ImportKind::Identical if row.different_icon() && row.can_adopt_attachment => {
            &[Skip, IconOnly, Update, Copy]
        }
        ImportKind::Identical if row.different_icon() => &[Skip, IconOnly, Copy],
        ImportKind::Identical if row.can_adopt_attachment => &[Skip, Update, Copy],
        ImportKind::Identical => &[Skip, Copy],
        ImportKind::Conflict if row.different_icon() => &[Skip, Update, IconOnly, Copy],
        ImportKind::Conflict => &[Skip, Update, Copy],
    }
}

fn import_totals(choices: &[ImportDecision]) -> (usize, String) {
    use ImportDisposition::*;
    let mut selected = 0;
    let summary = [
        (Add, "新增"),
        (Update, "更新"),
        (IconOnly, "仅更新外观"),
        (Copy, "另存副本"),
        (Skip, "跳过"),
    ]
    .into_iter()
    .filter_map(|(kind, label)| {
        let n = choices.iter().filter(|c| c.disposition == kind).count();
        if kind != Skip {
            selected += n;
        }
        (n > 0).then(|| format!("{label} {n}"))
    })
    .collect::<Vec<_>>()
    .join(" · ");
    (selected, summary)
}

fn important_changes(item: &ImportRow) -> Option<String> {
    let old = &item.existing.as_ref()?.script;
    let new = &item.proposed;
    if item.kind != ImportKind::Conflict {
        return None;
    }
    let mut changes = Vec::new();
    if old.elevated != new.elevated {
        changes.push(if new.elevated {
            "改为管理员运行"
        } else {
            "取消管理员运行"
        });
    }
    if old.source != new.source {
        changes.push("动作类型");
    }
    if old.chord != new.chord {
        changes.push("发送的按键");
    }
    if item.attachment_changed {
        changes.push("主脚本变化或无法核实");
    }
    if old.body != new.body {
        changes.push("脚本正文");
    }
    if old.path != new.path || old.working_directory != new.working_directory {
        changes.push("文件路径或工作目录");
    }
    if old.arguments != new.arguments {
        changes.push("固定参数");
    }
    if old.mode != new.mode
        || old.profile != new.profile
        || old.interpreter != new.interpreter
        || old.interpreter_path != new.interpreter_path
        || old.distribution != new.distribution
    {
        changes.push("运行设置");
    }
    (!changes.is_empty()).then(|| format!("请核对差异 · {}", changes.join("、")))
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
    let mut panel = design::compact_field();
    for (key, value) in describe(script) {
        if value.is_empty() {
            continue;
        }
        panel = panel.child(
            design::actions()
                .items_start()
                .child(div().min_w(px(96.)).child(hint(key, cx)))
                .child(div().min_w(px(120.)).flex_1().child(Label::new(value))),
        );
    }
    panel
}

fn code(title: &'static str, text: &str, id: &'static str, cx: &App) -> Div {
    column().child(design::field_label(title)).child(
        ScrollContainer::vertical(design::code_block(
            id,
            text.to_owned(),
            design::CODE_PREVIEW_HEIGHT,
            cx,
        ))
        .with_subtle_scrollbar(),
    )
}

fn differences(old: &Script, updated: &Script, cx: &App) -> Div {
    let mut diff = column().child(design::section_title("与本机的差异", 1.));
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
            .child(code("本机正文", &old.body, "before-body", cx))
            .child(code("导入正文", &updated.body, "after-body", cx));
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
        design::compact_field().child(hint(title, cx)).child(
            row()
                .child(
                    div().flex_1().min_w_0().child(
                        design::input(p.inputs.field(field))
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
                        .disabled(!self.live() || p.busy || self.picking)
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
        let mut detail = design::group()
            .py(design::COMPACT_PADDING)
            .pl(design::COMPACT_PADDING)
            .child(design::card_title(Label::new(script.name.clone()), 1.))
            .child(hint(
                if script.source == Source::Shortcut {
                    format!(
                        "{} · {} · {}",
                        kind_label(item),
                        script.source.label(),
                        script
                            .chord
                            .map(|chord| chord.to_string())
                            .unwrap_or_default()
                    )
                } else {
                    format!(
                        "{} · {}{} · {}{}",
                        kind_label(item),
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
            .when(choice.disposition != ImportDisposition::IconOnly, |d| {
                d.when_some(important_changes(item), |d, text| d.child(Label::new(text)))
            })
            .child(
                design::actions()
                    .child(design::field_label("导入方式"))
                    .child(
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
        if let Some(icon) = &item.package_icon {
            let image = |icon, source| {
                self.render_icon(
                    icon,
                    source,
                    IconSurface::List,
                    &self.icons.snapshot.parent,
                    cx,
                )
            };
            let preview = item
                .existing
                .as_ref()
                .filter(|_| choice.disposition == ImportDisposition::IconOnly)
                .and_then(|entry| {
                    item.icon_change(choice, &entry.script)
                        .map(|change| (change.after, entry.script.source))
                })
                .unwrap_or_else(|| (icon.clone(), script.source));
            let thumbs = design::actions()
                .when_some(item.existing.as_ref(), |r, entry| {
                    r.child(hint("本机外观", cx))
                        .child(image(item.local_icon.clone(), entry.script.source))
                })
                .child(hint("包内外观", cx))
                .child(image(preview.0, preview.1));
            detail = detail.child(thumbs);
            if item.different_icon() && choice.disposition == ImportDisposition::Update {
                let labels = ["保留本机外观", "使用包内外观"];
                let index = usize::from(choice.use_package_icon);
                detail = detail.child(row().child(self.choose(
                    "import-icon",
                    labels[index],
                    labels.iter().map(|s| s.to_string()).collect(),
                    Some(index),
                    cx,
                    |view, i, _, cx| {
                        if let Transfer::Import(p) = &mut view.transfer
                            && !p.busy
                        {
                            p.choices[p.index].use_package_icon = i == 1;
                            cx.notify();
                        }
                    },
                )));
            } else if choice.disposition == ImportDisposition::IconOnly {
                return detail.child(hint(
                    "仅替换图标外观，脚本正文、文件、运行设置和绑定保持不变。",
                    cx,
                ));
            }
        }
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
            detail = detail.child(design::error(issue.clone(), 1., cx));
        }
        if needs_setup(item) {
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
            detail = detail.child(
                design::actions()
                    .child(design::field_label(".sh 解释器"))
                    .child(self.choose(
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
                    )),
            );
        }
        if matches!(
            choice.interpreter.unwrap_or(script.interpreter),
            Interpreter::Wsl
        ) && matches!(script.source, Source::Inline | Source::File)
        {
            detail = detail.child(
                design::compact_field().child(hint("WSL 发行版", cx)).child(
                    design::input(&p.inputs.distribution)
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
            design::actions().child(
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
                .child(design::section_title("动作设置", 1.))
                .child(facts(script, cx));
            if script.source == Source::Inline
                && item.existing.as_ref().is_none_or(|e| {
                    item.kind != ImportKind::Conflict || e.script.body == script.body
                })
            {
                detail = detail.child(code("脚本正文", &script.body, "inline-preview", cx));
            }
            if let Some(attachment) = &item.attachment {
                detail = detail.child(code(
                    "主脚本内容预览",
                    &attachment.preview,
                    "attachment-preview",
                    cx,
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

    fn preview_header(
        &self,
        p: &ImportPanel,
        count: usize,
        summary: String,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let summary = format!("共 {} 个 · {summary}", p.rows.len());
        let title = design::card_title(Label::new("导入预览"), 1.);
        if compact {
            // Keep one row for controls in a short viewport. The list itself
            // always stays a list, including for large packages.
            let mut bar = row()
                .flex_none()
                .px(design::COMPACT_PADDING)
                .py(design::COMPACT_INSET)
                .child(
                    column()
                        .id("preview-summary")
                        .flex_1()
                        .gap_0()
                        .child(title.truncate())
                        .child(hint(summary.clone(), cx).truncate())
                        .tooltip(move |w, cx| design::tooltip(summary.clone(), w, cx)),
                );
            if p.views.len() > 1 {
                let labels: Vec<_> = p
                    .views
                    .iter()
                    .map(|v| format!("{} {}", v.label, v.indices.len()))
                    .collect();
                bar = bar.child(self.choose(
                    "import-filter",
                    labels[p.view].clone(),
                    labels,
                    Some(p.view),
                    cx,
                    |v, view, w, cx| {
                        if let Transfer::Import(p) = &mut v.transfer {
                            p.show_view(view, w, cx);
                        }
                    },
                ));
            }
            return bar.child(
                self.popup(
                    self.button("import-actions-menu")
                        .ghost()
                        .icon(lesportal_ui::kit_icon(IconName::Ellipsis))
                        .size(design::CONTROL_HEIGHT)
                        .tooltip("全部恢复默认或全部跳过")
                        .accessibility_label("整个动作包的导入选择"),
                    vec!["全部恢复默认".into(), "全部跳过".into()],
                    None,
                    cx,
                    |v, index, _, _| {
                        if let Transfer::Import(p) = &mut v.transfer
                            && !p.busy
                            && !v.picking
                        {
                            if index == 0 {
                                p.reset_all();
                            } else {
                                p.skip_all();
                            }
                        }
                    },
                ),
            );
        }
        let locked = p.busy || self.picking;
        let mut filters = design::filters();
        if p.views.len() > 1 {
            for (i, view) in p.views.iter().enumerate() {
                let label = format!("{} {}", view.label, view.indices.len());
                filters = filters.child(
                    design::filter_control(self.button(("import-view", i)), p.view == i, cx)
                        .label(label)
                        .small()
                        .tab_stop(true)
                        .disabled(locked)
                        .tooltip(if view.label == "待配置" {
                            "显示读取时缺少本机配置的动作，补填后仍保留在这里"
                        } else {
                            "只筛选列表，保留全部导入选择"
                        })
                        .on_click(cx.listener(move |v, _, w, cx| {
                            if let Transfer::Import(p) = &mut v.transfer {
                                p.show_view(i, w, cx);
                                cx.notify();
                            }
                        })),
                );
            }
        }
        design::compact_field()
            .p(design::COMPACT_PADDING)
            .flex_shrink_0()
            .child(design::actions().child(title).child(hint(summary, cx)))
            .child(
                design::form_row()
                    .flex_wrap()
                    .when(p.views.len() > 1, |r| r.child(filters))
                    .child(
                        design::filters()
                            .child(
                                self.button("default-imports")
                                    .ghost()
                                    .small()
                                    .label("全部恢复默认")
                                    .tooltip("选择所有新动作，已有动作保留本机版本")
                                    .tab_stop(true)
                                    .disabled(locked)
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        if let Transfer::Import(p) = &mut v.transfer {
                                            p.reset_all();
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
                                    .disabled(locked || count == 0)
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        if let Transfer::Import(p) = &mut v.transfer {
                                            p.skip_all();
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
    }

    pub(super) fn preview_page(&self, p: &ImportPanel, w: &Window, cx: &mut Context<Self>) -> Div {
        let (count, summary) = import_totals(&p.choices);
        let locked = p.busy || self.picking;
        let primary = self
            .button("commit-import")
            .primary()
            .label(if p.busy {
                "正在导入…".into()
            } else {
                format!("导入已选 {count} 个")
            })
            .tab_stop(true)
            .disabled(!self.ready() || locked || count == 0)
            .on_click(cx.listener(|v, _, _, cx| {
                if !v.ready() || v.picking || v.confirmation.is_some() {
                    return;
                }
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
        let size = w.viewport_size();
        // In settings the sidebar, page margins and plugin actions have
        // already claimed part of the host viewport.
        let (width, height, scale) = if let Some(e) = &self.embedded {
            let reserved = design::PAGE_PADDING * 2.
                + design::CARD_GAP.pixels()
                + design::TARGET_HEIGHT * e.text_scale;
            (
                (e.hooks.content_width)(w),
                size.height - reserved,
                e.text_scale,
            )
        } else {
            (size.width, size.height, lesportal_ui::system_text_scale())
        };
        // A second line for the scope is shorter than wrapping the whole
        // commit group below the back button when counts reach four digits.
        let actions = if width < px(420.) * scale {
            design::compact_field().gap_0().items_end()
        } else {
            design::actions().justify_end()
        };
        let primary = actions
            .when(p.view != 0 && count > 0, |actions| {
                let outside = p.selected_outside_filter(count);
                actions.child(hint(format!("含筛选外 {outside} 个"), cx))
            })
            .child(primary);
        let list_width = px(210.) * scale;
        let layout = if width >= list_width + px(450.) * scale {
            PreviewLayout::Columns
        } else if height >= px(580.) * scale {
            PreviewLayout::Stacked
        } else if p.detail_page {
            PreviewLayout::Detail
        } else {
            PreviewLayout::List
        };
        let mut body = div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .when(layout == PreviewLayout::Stacked, |body| body.flex_col());
        if layout != PreviewLayout::Detail {
            body = body.child(self.preview_list(p, layout, list_width, scale, cx));
        }
        if layout != PreviewLayout::List {
            let detail = div()
                .id(("import-details", p.index))
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(self.preview_detail(p, cx));
            body = body.child(
                ScrollContainer::tracked_vertical(
                    "import-detail-scroll",
                    &p.detail_scroll,
                    detail,
                    cx,
                )
                .with_scrollbar(),
            );
        }
        let page = column().size_full().min_h_0().gap_0();
        if layout == PreviewLayout::Detail {
            let back = self
                .back_button("import-back-to-list", "返回导入列表")
                .label("返回列表")
                .track_focus(&p.navigation_focus)
                .disabled(locked)
                .on_click(cx.listener(|v, _, w, cx| {
                    if let Transfer::Import(p) = &mut v.transfer
                        && !p.busy
                        && !v.picking
                    {
                        p.detail_page = false;
                        p.navigation_focus.focus(w, cx);
                        cx.notify();
                    }
                }));
            return page
                .child(body)
                .child(self.transfer_actions(back, primary, cx));
        }
        page.child(self.preview_header(p, count, summary, height < px(408.) * scale, cx))
            .child(body)
            .child(self.transfer_footer(primary, cx))
    }

    fn preview_list(
        &self,
        p: &ImportPanel,
        layout: PreviewLayout,
        list_width: Pixels,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let single = layout == PreviewLayout::List;
        let row_height = design::ROW_MIN_HEIGHT * scale;
        let stride = row_height + design::ROW_GAP.pixels();
        let render = cx.processor(move |v, range: std::ops::Range<usize>, _, cx| {
            let Transfer::Import(p) = &v.transfer else {
                return Vec::new();
            };
            range
                .filter_map(|position| {
                    let &i = p.visible().get(position)?;
                    let item = p.rows.get(i)?;
                    let state = p.choices.get(i)?;
                    let status = format!(
                        "{} · {}{}",
                        kind_label(item),
                        disposition(state.disposition, item),
                        if needs_setup(item) {
                            " · 待配置"
                        } else {
                            ""
                        }
                    );
                    Some(
                        div()
                            .h(stride)
                            // The uniform viewport owns the trailing gutter.
                            .pl(design::LIST_INSET)
                            .child(
                                design::list_button(v.button(("import-row", i)), i == p.index, cx)
                                    .accessibility_label(format!(
                                        "{}，{status}{}",
                                        item.proposed.name,
                                        if single { "，查看详情" } else { "" }
                                    ))
                                    .tooltip(format!("{} · {status}", item.proposed.name))
                                    .disabled(p.busy || v.picking)
                                    .when(single && i == p.index, |b| {
                                        b.track_focus(&p.navigation_focus)
                                    })
                                    .h(row_height)
                                    .child(
                                        column()
                                            .flex_1()
                                            .gap_0()
                                            .child(
                                                Label::new(item.proposed.name.clone()).truncate(),
                                            )
                                            .child(hint(status, cx).truncate()),
                                    )
                                    .when(single, |b| b.child(hint("详情", cx)))
                                    .on_click(cx.listener(move |v, _, w, cx| {
                                        if let Transfer::Import(p) = &mut v.transfer
                                            && !p.busy
                                            && !v.picking
                                        {
                                            p.select(i, w, cx);
                                            if single {
                                                p.detail_page = true;
                                                p.navigation_focus.focus(w, cx);
                                            }
                                        }
                                        cx.notify();
                                    })),
                            ),
                    )
                })
                .collect::<Vec<_>>()
        });
        let list = ScrollContainer::uniform_list(
            uniform_list("import-items", p.visible().len(), render)
                .flex_1()
                .min_h_0()
                .w_full(),
            &p.scroll,
        )
        .with_scrollbar();
        let navigation = column()
            .min_h_0()
            .pt(design::LIST_INSET)
            .border_color(cx.theme().border)
            .child(list);
        match layout {
            PreviewLayout::Columns => navigation
                .flex_none()
                .w(list_width)
                .border_r(design::HAIRLINE.pixels()),
            PreviewLayout::Stacked => navigation
                .flex_none()
                .h(stride * p.visible().len().min(3) as f32 + design::LIST_INSET.pixels())
                .border_b(design::HAIRLINE.pixels()),
            PreviewLayout::List => navigation.flex_1(),
            PreviewLayout::Detail => unreachable!(),
        }
    }
}
