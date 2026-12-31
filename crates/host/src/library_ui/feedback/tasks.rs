//! Transient feedback belongs to one task page. The catalog remains authoritative
//! for delivery status, history and permission to read the result.
use super::*;
use crate::catalog::activity::TaskRow;
use std::collections::HashMap;

#[derive(Default)]
pub(in crate::library_ui) struct TaskFeedback {
    pub(super) scope: Arc<()>,
    rows: HashMap<String, RowFeedback>,
    // A diagnostic event and a task can both display the same execution ID.
    copies: HashMap<String, (Option<usize>, &'static str)>,
    expanded: Option<String>,
    completed_retry: Option<FeedbackChannel>,
    pub(super) reveal: Reveal,
}

#[derive(Default)]
struct RowFeedback {
    execution: Option<&'static str>,
    channels: HashMap<FeedbackChannel, String>,
}

impl TaskFeedback {
    pub(super) fn retain_visible(&mut self, state: &LibraryState) {
        let activity = &state.activity;
        let task = |id: &str| activity.tasks.iter().find(|t| t.id == id);
        if let Some(id) = self.expanded.as_deref()
            && !task(id).is_some_and(|row| {
                row.session_feedback_current()
                    && state
                        .sessions
                        .get(&row.plugin)
                        .into_iter()
                        .flat_map(|s| &s.executions)
                        .chain(state.previous.get(&row.plugin).into_iter().flatten())
                        .any(|e| e.id == id && e.result_current())
            })
        {
            self.expand(None);
        }
        if activity.closing {
            self.reveal.pending = None;
        }
        if activity.history_read_error.is_some() {
            return;
        }
        self.rows.retain(|id, _| task(id).is_some());
        self.copies.retain(|id, (event, _)| match *event {
            None => task(id).is_some(),
            Some(index) => {
                activity
                    .events
                    .get(index)
                    .and_then(|e| e.execution.as_ref())
                    == Some(id)
            }
        });
    }

    pub(in crate::library_ui) fn expanded(&self, id: &str) -> bool {
        self.expanded.as_deref() == Some(id)
    }

    pub(in crate::library_ui) fn expand(&mut self, id: Option<String>) {
        self.expanded = id;
        self.reveal = Reveal::default();
    }

    pub(super) fn failure(
        &mut self,
        id: &str,
        channel: Option<FeedbackChannel>,
        text: &'static str,
    ) {
        let row = self.rows.entry(id.to_owned()).or_default();
        if let Some(channel) = channel {
            row.channels.insert(channel, text.into());
        } else {
            row.execution = Some(text);
        }
    }

    pub(super) fn retry_failed(&mut self, id: &str, channel: FeedbackChannel, text: String) {
        self.rows
            .entry(id.to_owned())
            .or_default()
            .channels
            .insert(channel, text);
    }

    pub(super) fn retry_succeeded(&mut self, id: &str, channel: FeedbackChannel) {
        self.completed_retry = Some(channel);
        if let Some(row) = self.rows.get_mut(id) {
            row.channels.remove(&channel);
        }
    }

    pub(in crate::library_ui) fn execution_error(&self, id: &str) -> Option<&'static str> {
        self.rows.get(id)?.execution
    }
}

fn retry_label(channel: FeedbackChannel) -> &'static str {
    match channel {
        FeedbackChannel::Copy => zh!("feedback.retryCopy"),
        FeedbackChannel::Window => zh!("host.task.retryWindow"),
        FeedbackChannel::Notification => zh!("host.task.retryNotification"),
    }
}

impl LibraryWindow {
    // The successful row leaves the server-side failed-feedback page. Surface
    // only the last retry from that scope, without firing another notification.
    pub(in crate::library_ui) fn feedback_retry_notice(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::Div> {
        let channel = self.task_feedback.completed_retry?;
        let text = format!("{} · {}", retry_label(channel), zh!("result.done"));
        Some(
            design::feedback_row(
                design::FeedbackTone::Success,
                text,
                self.manager.text_scale,
                cx,
            )
            .child(
                main_style::button("dismiss-retry")
                    .ghost()
                    .label(zh!("host.task.dismissHints"))
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.task_feedback.completed_retry = None;
                        cx.notify();
                    })),
            ),
        )
    }

    pub(in crate::library_ui) fn execution_id(
        &self,
        id: &str,
        event: Option<usize>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let execution = id.to_owned();
        let scale = self.manager.text_scale;
        let mut row = design::form_row()
            .flex_wrap()
            .child(
                design::auxiliary(
                    Label::new(format!(zh!("host.task.executionId"), id = id)),
                    scale,
                )
                .whitespace_normal(),
            )
            .child(
                main_style::button("copy-execution-id")
                    .ghost()
                    .label(zh!("host.task.copyId"))
                    .on_click(cx.listener(move |v, _, window, cx| {
                        match crate::desktop::copy_result(window, &execution) {
                            Ok(()) => {
                                v.task_feedback.copies.remove(&execution);
                            }
                            Err(error) => {
                                crate::platform_log::record(
                                    "copy_execution_id",
                                    Some(&execution),
                                    None,
                                );
                                let message = match error {
                                    crate::desktop::CopyError::ClearedWithoutCopy => {
                                        zh!("host.task.copyIdCleared")
                                    }
                                    _ => zh!("host.task.copyIdFailed"),
                                };
                                v.task_feedback
                                    .copies
                                    .insert(execution.clone(), (event, message));
                            }
                        }
                        cx.notify();
                    })),
            );
        if let Some((source, text)) = self.task_feedback.copies.get(id)
            && *source == event
        {
            row = row.child(design::feedback_row(
                design::FeedbackTone::Error,
                *text,
                scale,
                cx,
            ));
        }
        row
    }

    pub(in crate::library_ui) fn channel_controls(
        &self,
        task: &TaskRow,
        mut row: gpui_kit::Stateful<gpui_kit::Div>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        use FeedbackChannel::{Copy, Notification, Window};
        let messages = self.task_feedback.rows.get(&task.id);
        for channel in [Copy, Window, Notification] {
            let message = messages
                .and_then(|r| r.channels.get(&channel))
                .map(String::as_str);
            let failed = task.channel_failed(channel);
            if message.is_none()
                && !failed
                && !(channel == Copy && task.copy_status == FeedbackStatus::UnsupportedText)
            {
                continue;
            }
            let key = (task.id.clone(), channel);
            // A completed retry can precede the refreshed history row.
            if message.is_none() && self.feedback_retried.contains(&key) {
                continue;
            }
            let message = message.or_else(|| match (channel, task.copy_status) {
                (Copy, FeedbackStatus::UnsupportedText) => Some(zh!("feedback.copyUnsupported")),
                (Copy, FeedbackStatus::ClearedWithoutCopy) => Some(zh!("feedback.copyCleared")),
                _ => None,
            });
            let fallback = match channel {
                Copy => zh!("host.task.copyFailure"),
                Window => zh!("host.task.windowFailure"),
                Notification => zh!("host.task.notificationFailure"),
            };
            let mut issue = design::feedback_row(
                design::FeedbackTone::Error,
                message.unwrap_or(fallback).to_owned(),
                self.manager.text_scale,
                cx,
            );
            if failed {
                let label = retry_label(channel);
                let execution = task.id.clone();
                let plugin = task.plugin.clone();
                issue = issue.child(
                    main_style::button(format!("retry-{channel:?}-{execution}"))
                        .outline()
                        .label(label)
                        .disabled(
                            self.feedback_retried.contains(&key)
                                || self.feedback_loading.contains(&key),
                        )
                        .on_click(cx.listener(move |v, _, window, cx| {
                            v.task_feedback.completed_retry = None;
                            v.retry_feedback(&plugin, &execution, channel, window, cx)
                        })),
                );
            }
            row = row.child(issue);
        }
        row
    }
}
