use super::*;
use crate::main_style;
use gpui_kit::{Div, assets::IconName, px};

// Status, local date/time and two independent commands stay on shared column
// boundaries. Let the name take the remaining width; stack when it cannot fit.
pub(super) struct Columns {
    scale: f32,
    wide: bool,
}

impl Columns {
    pub(super) fn new(window: &Window, scale: f32) -> Self {
        let available = window.viewport_size().width
            - shell::sidebar_layout(window).1
            - main_style::PAGE_PADDING * 2.
            - design::SCROLL_GUTTER.pixels();
        Self {
            scale,
            wide: available >= px(700.) * scale,
        }
    }

    fn line(&self, name: Div, state: Div, time: Div, operations: Div) -> Div {
        if !self.wide {
            return design::field().child(name).child(
                design::actions()
                    .justify_between()
                    .child(design::actions().child(state).child(time))
                    .child(operations),
            );
        }
        design::inline_row()
            .w_full()
            .child(name.min_w_0().flex_1())
            .child(state.w(px(120.) * self.scale).flex_none())
            .child(time.w(px(104.) * self.scale).flex_none())
            .child(operations.w(px(208.) * self.scale).flex_none())
    }

    pub(super) fn header(&self, cx: &Context<LibraryWindow>) -> Option<Div> {
        self.wide.then(|| {
            let label = |text: &'static str| {
                design::inline_row().child(design::muted(text, self.scale, cx))
            };
            self.line(
                label(zh!("host.task.nameColumn")),
                label(zh!("host.task.stateColumn")),
                label(zh!("host.task.timeColumn")),
                label(zh!("host.task.actionColumn")).justify_end(),
            )
        })
    }

    fn state(&self, task: &TaskRow, cx: &Context<LibraryWindow>) -> Div {
        let status = TaskStatus::execution(task);
        let icon = match status {
            TaskStatus::Done => IconName::CircleCheck,
            TaskStatus::Running => IconName::Activity,
            TaskStatus::Cancelled => IconName::CircleStop,
            _ => IconName::CircleAlert,
        };
        let label = if task.status == "失败" {
            zh!("host.task.failedStatus").to_owned()
        } else {
            task.status.clone()
        };
        let icon = palette::kit_icon(icon).size_4().flex_shrink_0();
        let label = design::auxiliary(Label::new(label), self.scale);
        let (icon, label) = match status {
            TaskStatus::Done | TaskStatus::Cancelled => (
                icon.text_color(cx.theme().muted_foreground),
                label.text_color(cx.theme().muted_foreground),
            ),
            TaskStatus::Running => (
                icon.text_color(cx.theme().primary),
                label.text_color(cx.theme().primary),
            ),
            TaskStatus::Failed => (
                icon.text_color(cx.theme().danger),
                label.text_color(cx.theme().danger),
            ),
            _ => (
                icon.text_color(cx.theme().warning),
                label.text_color(cx.theme().warning),
            ),
        };
        design::inline_row().child(icon).child(label)
    }

    fn time(&self, task: &TaskRow, cx: &Context<LibraryWindow>) -> Div {
        let Some((date, time)) = task.local_time.split_once(' ') else {
            return div().child(design::muted(task.local_time.clone(), self.scale, cx));
        };
        design::compact_field()
            .gap_0()
            .child(design::muted(time.to_owned(), self.scale, cx))
            .child(
                design::caption(Label::new(date.to_owned()), self.scale)
                    .text_color(cx.theme().muted_foreground),
            )
    }
}

impl LibraryWindow {
    pub(super) fn task_events(&self, cx: &mut Context<Self>) -> Div {
        let a = &self.state.activity;
        let scale = self.manager.text_scale;
        let mut panel = design::field();
        if a.events.is_empty() {
            return panel.child(design::muted(zh!("host.task.noLogs"), scale, cx));
        }
        for (i, e) in a.events.iter().enumerate() {
            let mut row = design::compact_field().id(("diagnostic-event", i)).child(
                design::auxiliary(
                    Label::new(format!(
                        "{} · {} · {} · {} · {}",
                        e.time, e.plugin, e.origin, e.level, e.code
                    )),
                    scale,
                )
                .whitespace_normal(),
            );
            if let Some(id) = &e.execution {
                row = row.child(self.execution_id(id, Some(i), cx));
            }
            panel = panel.child(row);
        }
        panel
    }

    fn task_diagnostic(&self, task: &TaskRow, cx: &mut Context<Self>) -> Div {
        let scale = self.manager.text_scale;
        let mut content = design::compact_field()
            .child(design::muted(
                format!("{} / {}", task.plugin, task.action),
                scale,
                cx,
            ))
            .child(self.execution_id(&task.id, None, cx));
        if let Some(code) = &task.code {
            content = content.child(design::muted(code.clone(), scale, cx));
        }
        if let Some(config) = &task.config {
            content = content.child(design::muted(
                format!(zh!("host.task.configurationId"), config = config),
                scale,
                cx,
            ));
        }
        if let Some(parent) = &task.parent {
            content = content.child(design::muted(
                format!(zh!("host.task.parentExecution"), task.root, parent = parent),
                scale,
                cx,
            ));
        }
        if let Some(force) = &task.force_stop {
            content = content.child(design::muted(
                format!(
                    zh!("host.task.forceEvidence"),
                    runtime = force.runtime,
                    generation = force.generation,
                    pid = force.pid
                ),
                scale,
                cx,
            ));
        }
        if task.detail_current() {
            let expanded = self.state.activity.detail_id.as_deref() == Some(&task.id);
            let selection = (!expanded).then(|| task.id.clone());
            content = content.child(
                design::actions().child(
                    main_style::button(format!("task-detail-{}", task.id))
                        .ghost()
                        .label(if expanded {
                            zh!("task.collapseDetail")
                        } else {
                            zh!("task.showDetail")
                        })
                        .disabled(self.task_filters_locked())
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.send(
                                Command::Activity(ActivityCommand::TaskDetail(selection.clone())),
                                cx,
                            );
                        })),
                ),
            );
            if expanded && let Some(detail) = &task.detail {
                content = content.child(
                    design::auxiliary(Label::new(detail.clone()), scale).whitespace_normal(),
                );
            }
        }
        content
    }

    pub(super) fn task_row(
        &self,
        task: &TaskRow,
        name: Div,
        result: Option<&Execution>,
        columns: &Columns,
        view: &Entity<TaskView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<Div> {
        let scale = columns.scale;
        let technical = view.read(cx).technical.as_ref() == Some(&task.id);
        let shown = result.is_some() && self.task_feedback.expanded(&task.id);
        let mut operations = design::actions().justify_end();
        if result.is_some() {
            let id = task.id.clone();
            operations = operations.child(
                main_style::button("show-task-result")
                    .ghost()
                    .label(if shown {
                        zh!("host.task.hideResult")
                    } else {
                        zh!("host.task.showResult")
                    })
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.task_feedback.expand((!shown).then(|| id.clone()));
                        cx.notify();
                    })),
            );
        } else if task.plugin == AI_SERVICE && matches!(task.status.as_str(), "等待调度" | "执行中")
        {
            operations = operations.child(self.ai_cancel_button(&task.id, cx));
        }
        let id = task.id.clone();
        operations = operations.child(
            main_style::button("task-technical")
                .ghost()
                .selected(technical)
                .toggled(technical)
                .icon(palette::kit_icon(if technical {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                }))
                .label(zh!("host.task.diagnostics"))
                .on_click(window.listener_for(view, move |state, _, _, cx| {
                    state.technical = (!technical).then(|| id.clone());
                    cx.notify();
                })),
        );
        let mut row = design::compact_field()
            .id(format!("task-{}", task.id))
            .border_t(design::HAIRLINE.pixels())
            .border_color(cx.theme().border)
            .py(design::ROW_PADDING_Y)
            .child(columns.line(
                name,
                columns.state(task, cx),
                columns.time(task, cx),
                operations,
            ));
        let error = self.task_feedback.execution_error(&task.id).or_else(|| {
            task.code.as_deref().map(|code| {
                let hint = failure_text(code);
                if hint == zh!("host.task.failed") {
                    zh!("host.task.reasonMissing")
                } else {
                    hint
                }
            })
        });
        if let Some(text) = error {
            row = row.child(design::feedback_row(
                design::FeedbackTone::Error,
                text,
                scale,
                cx,
            ));
        }
        if task.plugin != AI_SERVICE && task.status == "已完成" && !task.session_feedback_current()
        {
            row = row.child(design::muted(zh!("feedback.historyExpired"), scale, cx));
        }
        row = self.channel_controls(task, row, cx);
        if shown && let Some(result) = result {
            row = row.child(self.task_result(result, scale, cx));
        }
        // Keep failures and receipts visible even when the result text is folded.
        row = row.children(self.delivery_controls(task, shown && task.status == "已完成", cx));
        if technical {
            row = row.child(self.task_diagnostic(task, cx));
        }
        row
    }
}
