use super::overview_motion::{OverviewFrame, Section};
use super::{plugin_settings_header::Installation, *};
use crate::{library::GovernanceCommand, main_style, platform_log};
use gpui_kit::{Div, Task, component::WindowExt};
use lesportal_recording_tool::{Ffmpeg, FfmpegSettings};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) enum RecordingSave {
    Idle,
    Pending {
        request: u64,
        slow: bool,
        _timer: Task<()>,
    },
    Failed(String),
}

#[derive(Default)]
pub(super) enum RecordingEdit {
    #[default]
    Idle,
    Checking {
        cancelled: Arc<AtomicBool>,
        in_dialog: bool,
    },
    Failed(String),
    Current(Arc<FfmpegSettings>),
    Ready {
        tool: Ffmpeg,
        save: RecordingSave,
        in_dialog: bool,
    },
}

impl RecordingEdit {
    pub(super) fn dirty(&self) -> bool {
        matches!(self, Self::Checking { .. } | Self::Ready { .. }) && !self.saving()
    }

    pub(super) fn saving(&self) -> bool {
        matches!(
            self,
            Self::Ready {
                save: RecordingSave::Pending { .. },
                ..
            }
        )
    }

    pub(super) fn finish_save(&mut self, id: u64, result: Result<(), String>) {
        if let Self::Ready { save, .. } = self
            && matches!(save, RecordingSave::Pending { request, .. } if *request == id)
        {
            // Release the timer on either outcome. A failed write keeps the
            // checked executable available for retry, or for explicit cancel.
            match result {
                Ok(()) => *self = Self::Idle,
                Err(message) => *save = RecordingSave::Failed(message),
            }
        }
    }

    pub(super) fn in_dialog(&self) -> bool {
        match self {
            Self::Checking { in_dialog, .. } | Self::Ready { in_dialog, .. } => *in_dialog,
            _ => false,
        }
    }

    fn sync_selection(&mut self, state: &LibraryState) {
        let saved = state.recording_tool.as_ref().and_then(|s| s.as_ref().ok());
        match (&*self, saved) {
            (
                Self::Ready {
                    tool,
                    save: RecordingSave::Idle | RecordingSave::Failed(_),
                    ..
                },
                Some(settings),
            ) if tool.settings() == settings.as_ref() => {
                // Retain the feedback, not the handle pinning the executable.
                *self = Self::Current(settings.clone());
            }
            (Self::Current(previous), current) if Some(previous) != current => *self = Self::Idle,
            _ => {}
        }
    }
}

impl Drop for RecordingEdit {
    fn drop(&mut self) {
        // Leaving the page or replacing the installation cancels the worker,
        // including a file selection that has not returned yet.
        if let Self::Checking { cancelled, .. } = self {
            cancelled.store(true, Ordering::Release);
        }
    }
}

impl LibraryWindow {
    pub(super) fn settle_recording_edit(&mut self, replaced: bool) {
        if matches!(self.recording_edit, RecordingEdit::Idle) {
            return;
        }
        if replaced
            || self.state.activity.closing
            || self.package().is_none_or(|p| {
                !p.supports_recording_settings() || self.settings_blocked_reason(p).is_some()
            })
        {
            self.recording_edit = RecordingEdit::Idle;
        } else {
            self.recording_edit.sync_selection(&self.state);
        }
    }

    fn choose_recording_tool(
        &mut self,
        target: Installation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !target.can_change(self, cx)
            || self.selected != target.id
            || self.recording_edit.dirty()
            || self.recording_edit.saving()
        {
            return;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let in_dialog = window.has_active_dialog(cx);
        self.recording_edit = RecordingEdit::Checking {
            cancelled: cancelled.clone(),
            in_dialog,
        };
        self.picking = true;
        self.local_error = None;
        cx.notify();
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择可信的 ffmpeg.exe，打开后将运行检测".into()),
        });
        let worker = cx.background_executor().clone();
        cx.spawn(async move |view, cx| {
            let selection = paths.await;
            let Ok(Some(path)) = view.update(cx, |view, cx| {
                view.picking = false;
                cx.notify();
                if cancelled.load(Ordering::Acquire) {
                    return None;
                }
                if !target.can_change(view, cx) || view.selected != target.id {
                    view.recording_edit = RecordingEdit::Idle;
                    return None;
                }
                match selection {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => paths.into_iter().next(),
                    Ok(Ok(_)) => {
                        view.recording_edit = RecordingEdit::Idle;
                        None
                    }
                    failure => {
                        let code = failure
                            .ok()
                            .and_then(Result::err)
                            .and_then(|e| e.downcast_ref::<std::io::Error>()?.raw_os_error());
                        platform_log::record("FFMPEG_PICKER_FAILED", None, code);
                        view.recording_edit =
                            RecordingEdit::Failed(lesportal_ui::zh!("library.chooseFailed").into());
                        None
                    }
                }
            }) else {
                return;
            };
            let stop = cancelled.clone();
            let result = worker
                .spawn(async move { Ffmpeg::detect(path, &stop) })
                .await;
            let _ = view.update(cx, |view, cx| {
                if cancelled.load(Ordering::Acquire) {
                    return;
                }
                view.recording_edit = match result {
                    Ok(tool) => RecordingEdit::Ready {
                        tool,
                        save: RecordingSave::Idle,
                        in_dialog,
                    },
                    Err(error) => {
                        platform_log::record_failure(error.code, &error.cause);
                        RecordingEdit::Failed(error.message)
                    }
                };
                view.recording_edit.sync_selection(&view.state);
                cx.notify();
            });
        })
        .detach();
    }

    fn save_recording_tool(&mut self, target: &Installation, cx: &mut Context<Self>) {
        if !target.can_change(self, cx) || self.selected != target.id {
            return;
        }
        let Some(package) = target.current(self) else {
            return;
        };
        let RecordingEdit::Ready {
            tool,
            save: RecordingSave::Idle | RecordingSave::Failed(_),
            ..
        } = &self.recording_edit
        else {
            return;
        };
        let result = self.send_form(
            Command::Governance(GovernanceCommand::SaveRecordingTool {
                hash: package.content_hash.clone(),
                source: package.source.clone(),
                tool: tool.clone(),
            }),
            cx,
        );
        if let RecordingEdit::Ready { save, .. } = &mut self.recording_edit {
            *save = match result {
                Ok(request) => RecordingSave::Pending {
                    request,
                    slow: false,
                    _timer: Self::delayed_save(cx, move |view| {
                        if view.pending_page.as_ref() == Some(&view.page)
                            && let RecordingEdit::Ready { save, .. } = &mut view.recording_edit
                            && let RecordingSave::Pending {
                                request: current,
                                slow,
                                ..
                            } = save
                            && *current == request
                        {
                            *slow = true;
                        }
                    }),
                },
                Err(message) => {
                    cx.notify();
                    RecordingSave::Failed(message)
                }
            };
        }
    }

    fn can_cancel_recording_edit(&self) -> bool {
        self.pending.is_none() && !self.picking && self.recording_edit.dirty()
    }

    pub(super) fn recording_settings(
        &self,
        package: &InstalledPackage,
        frame: &OverviewFrame,
        show_save_feedback: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let target = Installation::new(package);
        let disabled = !target.can_change(self, cx);
        let scale = self.manager.text_scale;
        let zoom = frame.zoom;
        let hint = |key, text: String| {
            frame.paragraph(key, text, design::TYPE_AUXILIARY, scale, |value| {
                design::muted(value, scale, cx)
            })
        };
        let error = |key, text: String| {
            frame.paragraph(key, text, design::TYPE_AUXILIARY, scale, |value| {
                design::error(value, scale, cx)
            })
        };
        let value = |key: &'static str, text: String| {
            frame.paragraph(key, text, design::TYPE_BODY, scale, Label::new)
        };
        let mut group = frame.rows(Section::Recording).child(zoom.text(
            design::card_title(Label::new("录屏设置"), scale),
            design::TYPE_CARD_TITLE,
            scale,
        ));
        let configured = matches!(self.state.recording_tool, Some(Ok(_)));
        group = match &self.state.recording_tool {
            Some(Ok(settings)) => group.child(value(
                "recording-tool",
                format!("已保存 · {}", settings.label()),
            )),
            Some(Err(message)) => group.child(error("recording-tool", message.clone())),
            None if matches!(self.recording_edit, RecordingEdit::Ready { .. }) => group,
            None => group
                .child(value(
                    "recording-tool",
                    "尚未设置 FFmpeg · 只影响录屏".into(),
                ))
                .child(hint(
                    "recording-download",
                    "可从 ffmpeg.org/download.html 获取 Windows 版 6.0 或更高正式版。".into(),
                )),
        };
        if let Some(reason) = self.settings_blocked_reason(package) {
            return group
                .child(hint("recording-blocked", reason.into()))
                .into_element();
        }
        let mut actions = frame.actions();
        match &self.recording_edit {
            RecordingEdit::Ready { tool, save, .. } => {
                let (slow, failure) = match save {
                    _ if !show_save_feedback => (false, None),
                    RecordingSave::Idle => (false, None),
                    RecordingSave::Pending { slow, .. } => (*slow, None),
                    RecordingSave::Failed(message) => (false, Some(message.as_str())),
                };
                let feedback =
                    design::save_feedback(slow, failure, scale, cx).unwrap_or_else(|| {
                        let prompt = if configured {
                            "确认保存后替换当前设置，取消将保留原程序。"
                        } else {
                            "确认保存后，录屏将使用这个程序。"
                        };
                        hint("recording-confirm", prompt.into())
                    });
                group = group
                    .child(value(
                        "recording-ready",
                        format!("检测通过 · {}", tool.label()),
                    ))
                    .child(feedback);
                actions = actions.child(
                    frame
                        .button(
                            0,
                            main_style::button("save-recording-tool").primary(),
                            "确认保存",
                        )
                        .disabled(disabled || self.recording_edit.saving())
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.save_recording_tool(&target, cx);
                        })),
                );
            }
            RecordingEdit::Checking { .. } => {
                group = group.child(value(
                    "recording-check",
                    if self.picking {
                        "请选择 ffmpeg.exe".into()
                    } else {
                        "正在检测 FFmpeg 兼容性…".into()
                    },
                ));
            }
            edit => {
                if let RecordingEdit::Failed(message) = edit {
                    group = group.child(error("recording-failed", message.clone()));
                } else if matches!(edit, RecordingEdit::Current(_)) {
                    group =
                        group.child(hint("recording-current", "检测通过，已是当前设置。".into()));
                }
                group = group.child(hint(
                    "recording-trust",
                    "检测会运行选中的程序，请只选择可信的 bin\\ffmpeg.exe。".into(),
                ));
                return group
                    .child(
                        actions.child(
                            frame
                                .button(
                                    0,
                                    main_style::button("choose-recording-tool").when_else(
                                        configured,
                                        |b| b.outline(),
                                        |b| b.primary(),
                                    ),
                                    if configured {
                                        "更换并检测…"
                                    } else {
                                        "选择并检测…"
                                    },
                                )
                                .disabled(disabled)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.choose_recording_tool(target.clone(), window, cx);
                                })),
                        ),
                    )
                    .into_element();
            }
        }
        let cancel_index = usize::from(matches!(self.recording_edit, RecordingEdit::Ready { .. }));
        group
            .child(
                actions.child(
                    frame
                        .button(
                            cancel_index,
                            main_style::button("cancel-recording-tool").outline(),
                            lesportal_ui::zh!("library.cancel"),
                        )
                        .disabled(!self.can_cancel_recording_edit())
                        .on_click(cx.listener(|view, _, _, cx| {
                            if view.can_cancel_recording_edit() {
                                view.recording_edit = RecordingEdit::Idle;
                                cx.notify();
                            }
                        })),
                ),
            )
            .into_element()
    }
}
