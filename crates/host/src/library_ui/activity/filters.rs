//! Only feedback failures are backed by a dedicated, paged query. All other
//! statuses narrow the regular history snapshot, never the export or clear scope.
use super::*;
use crate::main_style;
use gpui_kit::{Div, assets::IconName, component::menu::DropdownMenu};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum TaskStatus {
    #[default]
    All,
    Done,
    Failed,
    Feedback,
    File,
    Running,
    Cancelled,
    Unknown,
}

impl TaskStatus {
    const ALL: [Self; 8] = [
        Self::All,
        Self::Done,
        Self::Failed,
        Self::Feedback,
        Self::File,
        Self::Running,
        Self::Cancelled,
        Self::Unknown,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => zh!("host.task.allStatuses"),
            Self::Done => zh!("result.done"),
            Self::Failed => zh!("host.task.failedStatus"),
            Self::Feedback => zh!("host.task.feedbackFailed"),
            Self::File => zh!("host.task.writeFailedStatus"),
            Self::Running => zh!("host.task.runningStatus"),
            Self::Cancelled => zh!("host.task.cancelledStatus"),
            Self::Unknown => zh!("host.task.unknownStatus"),
        }
    }

    pub(super) fn execution(task: &TaskRow) -> Self {
        match task.status.as_str() {
            "已完成" => Self::Done,
            "失败" | "调度失败" | "异常中断" | "强制中断" => Self::Failed,
            "等待调度" | "已排队" | "执行中" | "已请求取消" => Self::Running,
            "已取消" => Self::Cancelled,
            _ => Self::Unknown,
        }
    }

    pub(super) fn matches(self, task: &TaskRow, view: &LibraryWindow) -> bool {
        match self {
            Self::All | Self::Feedback => true,
            Self::File => view.task_files.write_failed(task),
            _ => self == Self::execution(task),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Panel {
    #[default]
    Closed,
    Options,
    More,
}

#[derive(Default)]
pub(super) struct TaskView {
    status: TaskStatus,
    panel: Panel,
    logs: bool,
    pub(super) technical: Option<String>,
}

impl TaskView {
    pub(super) fn diagnostics(&self) -> bool {
        self.panel == Panel::Options
    }

    pub(super) fn status(&self, owner: &LibraryWindow) -> TaskStatus {
        if owner.state.activity.failed_feedback_page.is_some() {
            TaskStatus::Feedback
        } else {
            self.status
        }
    }
}

impl LibraryWindow {
    pub(super) fn task_filters_locked(&self) -> bool {
        self.page != ShellPage::Tasks
            || self.picking
            || self.pending.is_some()
            || self.state.activity.closing
            || self.exit_requested
    }

    fn set_task_filter(
        &mut self,
        view: &Entity<TaskView>,
        source: Option<String>,
        status: TaskStatus,
        cx: &mut Context<Self>,
    ) {
        if self.task_filters_locked() {
            return;
        }
        let a = &self.state.activity;
        if source == a.filter && status == view.read(cx).status(self) {
            return;
        }
        // Keep the source and feedback page atomic when either dropdown changes.
        let command = if status == TaskStatus::Feedback {
            Some(ActivityCommand::FailedFeedbackPage { source, page: 0 })
        } else if source != a.filter || a.failed_feedback_page.is_some() {
            Some(ActivityCommand::Filter(source))
        } else {
            a.detail_id
                .is_some()
                .then_some(ActivityCommand::TaskDetail(None))
        };
        self.task_feedback.expand(None);
        self.task_files.reset_retry();
        view.update(cx, |state, cx| {
            state.technical = None;
            state.logs = false;
            state.status = if status == TaskStatus::Feedback {
                TaskStatus::All
            } else {
                status
            };
            cx.notify();
        });
        if let Some(command) = command {
            self.send(Command::Activity(command), cx);
        }
        cx.notify();
    }

    fn source_filter<'a>(
        &'a self,
        view: &Entity<TaskView>,
        sources: &mut HashMap<&'a str, TaskSource<'a>>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let active = self.state.activity.filter.clone();
        let mut options = vec![(None, zh!("host.task.allSources").to_owned())];
        for id in self
            .state
            .packages
            .iter()
            .chain(&self.state.retained)
            .map(|p| p.manifest.plugin_id.as_str())
            .chain(std::iter::once(AI_SERVICE))
        {
            if let std::collections::hash_map::Entry::Vacant(entry) = sources.entry(id) {
                let source = entry.insert(TaskSource::resolve(&self.state, id));
                options.push((Some(id.to_owned()), source.name.to_string()));
            }
        }
        let title = active
            .as_deref()
            .map(|id| plugin_name(&self.state, id))
            .unwrap_or_else(|| zh!("host.task.allSources").to_owned());
        let owner = cx.weak_entity();
        let view = view.clone();
        main_style::button("task-source")
            .outline()
            .disabled(self.task_filters_locked())
            .label(title.clone())
            .tooltip(title.clone())
            .accessibility_label(format!(zh!("host.task.sourceFilter"), title))
            .selected(active.is_some())
            .toggled(active.is_some())
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for (id, name) in &options {
                    let checked = *id == active;
                    let id = id.clone();
                    let owner = owner.clone();
                    let view = view.clone();
                    menu = menu.item(design::menu_item(name.clone()).checked(checked).on_click(
                        move |_, _, app| {
                            let _ = owner.update(app, |v, cx| {
                                let status = view.read(cx).status(v);
                                v.set_task_filter(&view, id.clone(), status, cx);
                            });
                        },
                    ));
                }
                menu
            })
    }

    fn status_filter(
        &self,
        view: &Entity<TaskView>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let current = view.read(cx).status(self);
        let owner = cx.weak_entity();
        let view = view.clone();
        main_style::button("task-status")
            .outline()
            .disabled(self.task_filters_locked())
            .label(current.label())
            .accessibility_label(format!(zh!("host.task.stateFilter"), current.label()))
            .selected(current != TaskStatus::All)
            .toggled(current != TaskStatus::All)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for status in TaskStatus::ALL {
                    let owner = owner.clone();
                    let view = view.clone();
                    menu = menu.item(
                        design::menu_item(status.label())
                            .checked(status == current)
                            .on_click(move |_, _, app| {
                                let _ = owner.update(app, |v, cx| {
                                    v.set_task_filter(
                                        &view,
                                        v.state.activity.filter.clone(),
                                        status,
                                        cx,
                                    );
                                });
                            }),
                    );
                }
                menu
            })
    }

    fn page_button(&self, next: bool, page: u32, cx: &mut Context<Self>) -> Button {
        let a = &self.state.activity;
        let source = a.filter.clone();
        let (key, title, destination, blocked) = if next {
            (
                "feedback-next-page",
                zh!("feedback.nextPage"),
                page.saturating_add(1),
                !a.more_failed_feedback,
            )
        } else {
            (
                "feedback-prev-page",
                zh!("feedback.previousPage"),
                page.saturating_sub(1),
                page == 0,
            )
        };
        main_style::button(key)
            .outline()
            .label(title)
            .disabled(blocked || self.task_filters_locked())
            .on_click(cx.listener(move |v, _, _, cx| {
                if !v.task_filters_locked()
                    && v.state.activity.failed_feedback_page == Some(page)
                    && source == v.state.activity.filter
                {
                    v.send(
                        Command::Activity(ActivityCommand::FailedFeedbackPage {
                            source: source.clone(),
                            page: destination,
                        }),
                        cx,
                    );
                }
            }))
    }

    pub(super) fn task_toolbar<'a>(
        &'a self,
        view: &Entity<TaskView>,
        sources: &mut HashMap<&'a str, TaskSource<'a>>,
        count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let a = &self.state.activity;
        let scale = self.manager.text_scale;
        let status = view.read(cx).status(self);
        let panel = view.read(cx).panel;
        let filtered = a.filter.is_some() || status != TaskStatus::All;
        let switch_panel = |target| {
            let view = view.clone();
            move |_: &gpui_kit::ClickEvent, _: &mut Window, app: &mut gpui_kit::App| {
                view.update(app, |state, cx| {
                    state.panel = if state.panel == target {
                        Panel::Closed
                    } else {
                        target
                    };
                    cx.notify();
                });
            }
        };
        let title = design::actions()
            .justify_between()
            .child(
                design::inline_row()
                    .when(!shell::sidebar_layout(window).0, |heading| {
                        heading.child(design::page_title(Label::new(zh!("task.nav")), scale))
                    })
                    .when(a.tasks_loaded, |heading| {
                        heading.child(design::muted(
                            format!(zh!("host.task.count"), count),
                            scale,
                            cx,
                        ))
                    }),
            )
            .child(
                main_style::button("task-diagnostics")
                    .outline()
                    .label(zh!("host.task.options"))
                    .selected(panel == Panel::Options)
                    .toggled(panel == Panel::Options)
                    .icon(palette::kit_icon(if panel == Panel::Options {
                        IconName::ChevronUp
                    } else {
                        IconName::ChevronDown
                    }))
                    .on_click(switch_panel(Panel::Options)),
            );
        let filters = design::actions()
            .child(self.source_filter(view, sources, cx))
            .child(self.status_filter(view, cx))
            .when(filtered, |filters| {
                let view = view.clone();
                filters.child(
                    main_style::button("task-reset-filters")
                        .ghost()
                        .disabled(self.task_filters_locked())
                        .label(zh!("host.task.resetFilters"))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.set_task_filter(&view, None, TaskStatus::All, cx)
                        })),
                )
            });
        let mut tools = design::group().child(title).child(
            design::actions().justify_between().child(filters).child(
                main_style::button("task-more")
                    .ghost()
                    .icon(palette::kit_icon(IconName::Ellipsis))
                    .label(zh!("palette.more"))
                    .selected(panel == Panel::More)
                    .toggled(panel == Panel::More)
                    .on_click(switch_panel(Panel::More)),
            ),
        );
        if panel != Panel::Closed {
            let mut actions = design::actions().child(self.export_button(cx));
            let logs = view.read(cx).logs && a.events_loaded;
            if panel == Panel::Options {
                let label = if a.events_loaded {
                    format!(zh!("host.task.logsCount"), a.events.len())
                } else {
                    zh!("task.diagnostics").to_owned()
                };
                actions = actions.child(self.logs_button(cx)).child(
                    main_style::button("task-events")
                        .ghost()
                        .selected(logs)
                        .toggled(logs)
                        .disabled(!a.events_loaded)
                        .label(label)
                        .on_click(window.listener_for(view, |state, _, _, cx| {
                            state.logs = !state.logs;
                            cx.notify();
                        })),
                );
            } else if let Some(id) = a.filter.as_deref() {
                actions = actions.child(self.clear_history_button(id, cx));
            } else {
                actions = actions
                    .child(
                        main_style::button("clear-history")
                            .outline()
                            .disabled(true)
                            .label(zh!("host.task.clearHistory")),
                    )
                    .child(design::muted(zh!("host.task.clearDisabled"), scale, cx));
            }
            let mut card = self
                .surfaces
                .card(cx)
                .child(actions)
                .child(self.report_feedback(count, cx));
            if panel == Panel::More && a.filter.is_some() {
                card = card.child(design::muted(zh!("host.task.clearRange"), scale, cx));
            }
            if panel == Panel::Options {
                if crate::platform_log::unavailable() {
                    card = card.child(design::error(zh!("host.task.logsUnavailable"), scale, cx));
                }
                if logs {
                    card = card.child(self.task_events(cx));
                }
            }
            tools = tools.child(card);
        }
        if let Some(page) = a.failed_feedback_page {
            tools = tools.child(
                design::actions()
                    .child(self.page_button(false, page, cx))
                    .child(design::muted(
                        format!(zh!("host.task.page"), page.saturating_add(1)),
                        scale,
                        cx,
                    ))
                    .child(self.page_button(true, page, cx))
                    .child(design::muted(zh!("host.task.feedbackScope"), scale, cx)),
            );
        } else if status != TaskStatus::All {
            tools = tools.child(design::muted(zh!("host.task.recentScope"), scale, cx));
            if status == TaskStatus::File {
                tools = tools.child(design::muted(zh!("host.task.deliveryScope"), scale, cx));
            }
        }
        tools
    }

    fn logs_button(&self, cx: &mut Context<Self>) -> Button {
        main_style::button("task-logs-folder")
            .outline()
            .label(zh!("host.task.logsFolder"))
            .on_click(
                cx.listener(|v, _, _, cx| match crate::installation::current() {
                    Ok(installation) => cx.open_with_system(crate::installation::log_directory(
                        &installation.profile.join("Data/Platform"),
                    )),
                    Err(e) => {
                        crate::platform_log::record("open_log_directory", None, e.raw_os_error());
                        v.local_error = Some(zh!("host.task.logsMissing").into());
                        cx.notify();
                    }
                }),
            )
    }
}
