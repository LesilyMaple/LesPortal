//! File receipts belong to one task view. Do not publish their paths in snapshots.
use super::*;
use crate::{
    catalog::activity::TaskRow,
    library::{ActivityCommand, RuntimeCommand, TaskFileError, TaskFileOutput, TaskFileRequest},
    main_style, platform_log,
};
use gpui_kit::Div;
use lesportal_ui::{design::FeedbackTone, zh};
use std::{collections::HashMap, path::PathBuf};

#[derive(Clone, PartialEq, Eq, Hash)]
enum Target {
    Report,
    Result(String),
}

enum Receipt {
    Saved {
        path: Arc<PathBuf>,
        missing: bool,
        previous: bool,
        possibly_incomplete: bool,
    },
    Failed(&'static str),
    Rejected(TaskFileError),
}

struct Pending {
    id: u64,
    target: Target,
    reply: async_channel::Receiver<Result<TaskFileOutput, TaskFileError>>,
    slow: bool,
    detached: bool,
}

#[derive(Default)]
pub(super) struct TaskFiles {
    scope: Arc<()>,
    pending: Option<Pending>,
    receipts: HashMap<Target, Receipt>,
    last_retry: Option<Target>,
}

impl TaskFiles {
    pub(super) fn write_failed(&self, task: &TaskRow) -> bool {
        task.delivery == "failed"
            || matches!(
                self.receipts.get(&Target::Result(task.id.clone())),
                Some(Receipt::Rejected(TaskFileError::Write))
            )
    }

    pub(super) fn reset_retry(&mut self) {
        self.last_retry = None;
    }

    pub(super) fn invalidate(&mut self) {
        self.reset_retry();
        self.scope = Arc::default();
        self.receipts.clear();
        if let Some(pending) = &mut self.pending {
            // Still consume failures, never attach a late path to a new view.
            pending.detached = true;
        }
    }
}

impl Target {
    fn execution(&self) -> Option<&str> {
        match self {
            Self::Report => None,
            Self::Result(id) => Some(id),
        }
    }

    fn current(&self, state: &LibraryState) -> bool {
        self.execution()
            .is_none_or(|id| state.activity.tasks.iter().any(|t| t.id == id))
    }
}

impl LibraryWindow {
    fn file_busy(&self) -> bool {
        self.page != ShellPage::Tasks
            || self.picking
            || self.pending.is_some()
            || self.exit_requested
            || self.state.activity.closing
    }

    fn choose_output(&mut self, target: Target, cx: &mut Context<Self>) {
        if self.file_busy() || !target.current(&self.state) {
            return;
        }
        self.picking = true;
        let scope = self.task_files.scope.clone();
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                match target {
                    Target::Report => zh!("host.task.diagnosticDirectory"),
                    Target::Result(_) => zh!("host.task.deliverDirectory"),
                }
                .into(),
            ),
        });
        cx.notify();
        cx.spawn(async move |v, cx| {
            let result = selection.await;
            let _ = v.update(cx, |v, cx| {
                v.picking = false;
                cx.notify();
                if !Arc::ptr_eq(&scope, &v.task_files.scope)
                    || v.file_busy()
                    || !target.current(&v.state)
                {
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            v.write_file(target, Some(path), cx);
                        }
                    }
                    Ok(Ok(None)) => {
                        if let Some(Receipt::Saved { previous, .. }) =
                            v.task_files.receipts.get_mut(&target)
                        {
                            *previous = true;
                        }
                    }
                    _ => {
                        platform_log::record("choose_task_directory", target.execution(), None);
                        v.task_files
                            .receipts
                            .insert(target, Receipt::Failed(zh!("host.task.directoryFailed")));
                    }
                }
            });
        })
        .detach();
    }

    fn write_file(&mut self, target: Target, directory: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.file_busy() || !target.current(&self.state) {
            return;
        }
        if matches!(&target, Target::Result(_)) {
            self.task_files.last_retry = directory.is_none().then(|| target.clone());
        }
        let request = match &target {
            Target::Report => {
                let Some(directory) = directory else { return };
                TaskFileRequest::Export {
                    filter: self.state.activity.filter.clone(),
                    directory,
                }
            }
            Target::Result(id) => TaskFileRequest::Deliver {
                execution: id.clone(),
                directory,
            },
        };
        let (send, reply) = async_channel::bounded(1);
        let request_id = self.enqueue_page(
            Command::Activity(ActivityCommand::WriteFile {
                request,
                reply: send,
            }),
            cx,
        );
        let Ok(id) = request_id else {
            self.task_files
                .receipts
                .insert(target, Receipt::Failed(zh!("library.serviceEnded")));
            cx.notify();
            return;
        };
        self.task_files.receipts.remove(&target);
        self.task_files.pending = Some(Pending {
            id,
            target,
            reply,
            slow: false,
            detached: false,
        });
        let delay = design::feedback_delay(cx);
        cx.spawn(async move |view, cx| {
            delay.await;
            let _ = view.update(cx, |v, cx| {
                if let Some(pending) = &mut v.task_files.pending
                    && pending.id == id
                {
                    pending.slow = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn settle_task_files(&mut self, disconnected: bool) -> bool {
        let files = &mut self.task_files;
        if self.state.activity.history_read_error.is_none() {
            files
                .receipts
                .retain(|target, _| target.current(&self.state));
        }
        if !files
            .pending
            .as_ref()
            .is_some_and(|p| disconnected || p.id == self.state.page_ack)
        {
            return false;
        }
        let pending = files.pending.take().unwrap();
        if disconnected && self.pending == Some(pending.id) {
            self.pending = None;
            self.pending_page = None;
        }
        let result = pending
            .reply
            .try_recv()
            .unwrap_or(Err(TaskFileError::Unknown));
        if pending.detached
            || (self.state.activity.history_read_error.is_none()
                && !pending.target.current(&self.state))
        {
            if let Err(cause) = result
                && !self.exit_requested
                && !self.state.activity.closing
            {
                let key = match pending.target {
                    Target::Report => topmost_hint::HintKey::Report(cause),
                    Target::Result(id) => topmost_hint::HintKey::File(id, cause),
                };
                topmost_hint::attention(key, zh!("host.task.fileFailedAway"), None);
            }
            return true;
        }
        let receipt = match result {
            Ok(output) => Receipt::Saved {
                path: Arc::new(output.path),
                missing: false,
                previous: false,
                possibly_incomplete: output.possibly_incomplete,
            },
            Err(error) => Receipt::Rejected(error),
        };
        files.receipts.insert(pending.target, receipt);
        true
    }

    fn reveal_written_file(&mut self, target: Target, cx: &mut Context<Self>) {
        let Some(Receipt::Saved { path, .. }) = self.task_files.receipts.get(&target) else {
            return;
        };
        let path = path.clone();
        // A removable volume may block. Revalidate the exact receipt after the lookup.
        let check = cx.background_executor().spawn(async move {
            let exists = path.is_file();
            (path, exists)
        });
        cx.spawn(async move |view, cx| {
            let (path, exists) = check.await;
            let _ = view.update(cx, |v, cx| {
                let Some(Receipt::Saved {
                    path: current,
                    missing,
                    ..
                }) = v.task_files.receipts.get_mut(&target)
                else {
                    return;
                };
                if !Arc::ptr_eq(current, &path)
                    || !target.current(&v.state)
                    || v.exit_requested
                    || v.state.activity.closing
                {
                    return;
                }
                *missing = !exists;
                if exists {
                    cx.reveal_path(path.as_path());
                } else {
                    platform_log::record("reveal_result_file", target.execution(), None);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn resync_tasks_button(&self, cx: &mut Context<Self>) -> Button {
        main_style::button("retry-activity-read")
            .outline()
            .label(zh!("host.runtime.sync"))
            .disabled(self.file_busy())
            .on_click(cx.listener(|v, _, _, cx| {
                if v.file_busy() {
                    return;
                }
                v.send(Command::Runtime(RuntimeCommand::Resync), cx);
                // The refreshed list owns any remaining read error. Never repeat a write.
                if v.pending.is_some()
                    && matches!(
                        v.task_files.receipts.get(&Target::Report),
                        Some(Receipt::Rejected(TaskFileError::ReadReport))
                    )
                {
                    v.task_files.receipts.remove(&Target::Report);
                }
            }))
    }

    pub(super) fn export_button(&self, cx: &mut Context<Self>) -> Button {
        main_style::button("export-report")
            .outline()
            .label(zh!("task.export"))
            .disabled(self.file_busy())
            .on_click(cx.listener(|v, _, _, cx| v.choose_output(Target::Report, cx)))
    }

    fn file_feedback(&self, target: &Target, cx: &mut Context<Self>) -> Option<Div> {
        let scale = self.manager.text_scale;
        if let Some(p) = &self.task_files.pending
            && p.target == *target
            && !p.detached
            && p.slow
        {
            let text = match target {
                Target::Report => zh!("host.task.exporting"),
                Target::Result(_) => zh!("host.task.delivering"),
            };
            return Some(design::feedback_row(
                FeedbackTone::Information,
                text,
                scale,
                cx,
            ));
        }
        let receipt = self.task_files.receipts.get(target)?;
        let (tone, text) = match receipt {
            Receipt::Failed(text) => (FeedbackTone::Error, *text),
            Receipt::Rejected(error) => (
                FeedbackTone::Error,
                match error {
                    TaskFileError::ReadReport => zh!("host.task.reportReadFailed"),
                    TaskFileError::Write => zh!("host.task.writeFailed"),
                    TaskFileError::Expired => zh!("feedback.historyExpired"),
                    TaskFileError::Unknown => zh!("host.task.outcomeUnknown"),
                },
            ),
            Receipt::Saved { missing: true, .. } => {
                (FeedbackTone::Error, zh!("host.task.missingFile"))
            }
            Receipt::Saved {
                previous,
                possibly_incomplete: true,
                ..
            } => (
                FeedbackTone::Warning,
                if *previous {
                    zh!("host.task.lastIncompleteReport")
                } else {
                    zh!("host.task.incompleteReport")
                },
            ),
            Receipt::Saved { previous, .. } => (
                FeedbackTone::Success,
                match target {
                    Target::Report if *previous => zh!("host.task.lastExport"),
                    Target::Report => zh!("host.task.exported"),
                    Target::Result(_) => zh!("task.delivered"),
                },
            ),
        };
        let mut row = design::feedback_row(tone, text, scale, cx);
        let key = target.execution().unwrap_or("report");
        if matches!(receipt, Receipt::Rejected(TaskFileError::ReadReport))
            && self.state.activity.history_read_error.is_none()
        {
            row = row.child(self.resync_tasks_button(cx));
        }
        if matches!(receipt, Receipt::Saved { .. }) {
            let reveal = target.clone();
            row = row.child(
                main_style::button(format!("show-written-{key}"))
                    .outline()
                    .label(zh!("host.task.reveal"))
                    .on_click(
                        cx.listener(move |v, _, _, cx| v.reveal_written_file(reveal.clone(), cx)),
                    ),
            );
        }
        let dismiss = target.clone();
        Some(
            row.child(
                main_style::button(format!("dismiss-written-{key}"))
                    .ghost()
                    .label(zh!("host.task.dismissFile"))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.task_files.receipts.remove(&dismiss);
                        cx.notify();
                    })),
            ),
        )
    }

    // Reuse the original local receipt and reveal/dismiss actions exactly
    // once when a successful retry leaves the write-failures view.
    pub(super) fn file_retry_notice(&self, cx: &mut Context<Self>) -> Option<Div> {
        let target = self.task_files.last_retry.as_ref()?;
        let id = target.execution()?;
        if !matches!(
            self.task_files.receipts.get(target),
            Some(Receipt::Saved { .. })
        ) || !self
            .state
            .activity
            .tasks
            .iter()
            .any(|row| row.id == id && !self.task_files.write_failed(row))
        {
            return None;
        }
        self.file_feedback(target, cx)
    }

    pub(super) fn report_feedback(&self, matching: usize, cx: &mut Context<Self>) -> Div {
        let activity = &self.state.activity;
        let mut parts = Vec::new();
        if activity.tasks_loaded {
            // Ordinary status filters are applied to the same recent tasks the
            // report includes. A page of failed feedback has a different scope.
            let (total, hidden) = activity.feedback_report_counts.unwrap_or_else(|| {
                let total = activity.tasks.len();
                (total, total.saturating_sub(matching))
            });
            let mut tasks = format!(zh!("host.task.reportTasks"), total);
            if hidden > 0 {
                tasks.push_str(&format!(zh!("host.task.reportHidden"), hidden));
            }
            parts.push(tasks);
        }
        if activity.events_loaded {
            parts.push(format!(
                zh!("host.task.reportEvents"),
                activity.events.len()
            ));
        }
        parts.push(match &activity.filter {
            Some(id) => format!(
                zh!("host.task.exportPlugin"),
                activity::plugin_name(&self.state, id)
            ),
            None => zh!("host.task.exportAll").to_owned(),
        });
        parts.push(zh!("host.task.unfiltered").to_owned());
        let scope = parts.join(" · ");
        let scale = self.manager.text_scale;
        match self.file_feedback(&Target::Report, cx) {
            Some(row) => row.child(design::muted(scope, scale, cx).max_w_full()),
            None => design::feedback_row(FeedbackTone::Information, scope, scale, cx),
        }
    }

    pub(super) fn delivery_controls(
        &self,
        task: &TaskRow,
        can_save: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let target = Target::Result(task.id.clone());
        let scale = self.manager.text_scale;
        let writing = self
            .task_files
            .pending
            .as_ref()
            .is_some_and(|p| !p.detached && p.target == target);
        let receipt = self.task_files.receipts.get(&target);
        if task.delivery == "delivered" || matches!(receipt, Some(Receipt::Saved { .. })) {
            return Some(self.file_feedback(&target, cx).unwrap_or_else(|| {
                div().child(
                    design::auxiliary(Label::new(zh!("task.delivered")), scale).whitespace_normal(),
                )
            }));
        }
        let retry = matches!(task.delivery.as_str(), "failed" | "delivering");
        // The task row already explains an expired session result.
        if !retry
            && !task.session_feedback_current()
            && matches!(receipt, Some(Receipt::Rejected(TaskFileError::Expired)))
        {
            return None;
        }
        if !retry
            && (!can_save || matches!(receipt, Some(Receipt::Rejected(TaskFileError::Expired))))
        {
            return self.file_feedback(&target, cx);
        }
        let mut panel = design::actions();
        if retry && !writing {
            // Once registered, only the outbox may choose the directory.
            let message = match receipt {
                Some(Receipt::Failed(text)) => *text,
                Some(Receipt::Rejected(TaskFileError::Unknown)) => zh!("host.task.outcomeUnknown"),
                Some(Receipt::Rejected(TaskFileError::Expired)) => zh!("feedback.historyExpired"),
                _ if task.delivery == "delivering" => zh!("host.task.outcomeUnknown"),
                _ => zh!("host.task.originalFailed"),
            };
            panel = panel.child(design::feedback_row(
                FeedbackTone::Error,
                message,
                scale,
                cx,
            ));
        } else {
            panel = panel.children(self.file_feedback(&target, cx));
        }
        let label = if retry {
            zh!("task.retry")
        } else if self.task_files.receipts.contains_key(&target) {
            zh!("host.task.pickAgain")
        } else {
            zh!("task.saveFile")
        };
        Some(
            panel.child(
                main_style::button(format!("deliver-result-{}", task.id))
                    .outline()
                    .label(label)
                    .disabled(self.file_busy())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if retry {
                            v.write_file(target.clone(), None, cx);
                        } else {
                            v.choose_output(target.clone(), cx);
                        }
                    })),
            ),
        )
    }
}
