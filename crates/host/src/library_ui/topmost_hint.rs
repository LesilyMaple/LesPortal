//! One passive, click-through surface for results without a visible owner.
mod queue;
use super::{LibraryWindow, ShellPage};
use crate::catalog::activity::{FeedbackChannel, FeedbackStatus};
use crate::desktop::WheelFailure;
use crate::library::{Command, LibraryState, SubmissionFailure, TargetId, TaskFileError};
use lesportal_ui::zh;
pub(super) use queue::{Summary, install};
use std::{
    collections::HashSet,
    io,
    sync::{OnceLock, mpsc},
    time::Instant,
};
use windows_sys::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};

struct Hint {
    point: [i32; 2],
    text: &'static str,
    execution: Option<String>,
    key: HintKey,
    created: Instant,
    automatic: bool,
}

/// Identity only. No query, file name, configuration value or diagnostic
/// string is used as desktop content or as a persistent aggregation key.
#[derive(PartialEq, Eq)]
pub(super) enum HintKey {
    Topmost,
    PanelOpen,
    PanelSubmit,
    Hotkey(TargetId, SubmissionFailure),
    Wheel(Option<TargetId>, WheelFailure),
    Page(Option<ShellPage>),
    Edit(&'static str, Option<String>),
    Appearance,
    Report(TaskFileError),
    File(String, TaskFileError),
    Retry(String, FeedbackChannel),
    Execution(String, Cause),
    Task(String, String, Cause),
}

#[derive(PartialEq, Eq)]
pub(super) enum Cause {
    Handoff,
    Paste(&'static str),
    BlockedShortcut(String),
    Delivery(FeedbackChannel),
    Failed(String),
    Interrupted,
}

enum Message {
    Show(Hint),
    ActionFailed(String, String, Cause, &'static str),
    PanelFinished(String, String, bool),
    Retire(mpsc::Sender<()>),
    Resume,
    Expire,
    Finished(u64, Result<(), lesportal_ui::HintError>),
}

/// A visible panel has first refusal on a handoff failure. Closing it before
/// the error frame must leave a fallback, even if the UI task was dropped.
pub(crate) struct PanelFailure {
    plugin: String,
    pub(crate) execution: String,
    reserved: bool,
    presented: bool,
}

impl PanelFailure {
    pub(crate) fn new(plugin: String, execution: String) -> Self {
        Self {
            plugin,
            execution,
            reserved: false,
            presented: false,
        }
    }

    pub(super) fn reserve(&mut self, owner: &mut LibraryWindow) -> bool {
        if owner.announcement_claimed(&self.execution) {
            self.presented = true;
            return false;
        }
        self.reserved = owner.pending_announcements.insert(self.execution.clone());
        self.reserved
    }

    pub(super) fn presented(mut self) {
        self.presented = true;
    }
}

impl Drop for PanelFailure {
    fn drop(&mut self) {
        if self.reserved {
            if post(Message::PanelFinished(
                self.plugin.clone(),
                self.execution.clone(),
                self.presented,
            ))
            .is_err()
            {
                crate::platform_log::record("launch_notice_failed", Some(&self.execution), None);
            }
        } else if !self.presented {
            report_launch_failure(&self.plugin, &self.execution);
        }
    }
}

static MESSAGES: OnceLock<async_channel::Sender<Message>> = OnceLock::new();

fn post(message: Message) -> io::Result<()> {
    MESSAGES
        .get()
        .ok_or(io::ErrorKind::NotConnected)?
        .try_send(message)
        .map_err(|_| io::ErrorKind::BrokenPipe.into())
}

pub(crate) fn show_topmost_hint(point: [i32; 2], topmost: bool, id: &str) -> io::Result<()> {
    let text = if topmost {
        zh!("host.topmost.pinned")
    } else {
        zh!("host.topmost.unpinned")
    };
    post(Message::Show(Hint {
        point,
        text,
        execution: Some(id.to_owned()),
        key: HintKey::Topmost,
        created: Instant::now(),
        automatic: false,
    }))
}

pub(crate) fn submission_failure(
    binding: &crate::catalog::activity::Binding,
    kind: SubmissionFailure,
) {
    let target = TargetId {
        plugin: binding.plugin.clone(),
        action: binding.action.clone(),
        config: binding.config.clone(),
    };
    attention(
        HintKey::Hotkey(target, kind),
        submission_text(kind, zh!("hint.shortcutChanged")),
        None,
    );
}

fn submission_text(kind: SubmissionFailure, changed: &'static str) -> &'static str {
    match kind {
        SubmissionFailure::BindingChanged | SubmissionFailure::Unavailable => changed,
        SubmissionFailure::Denied => zh!("hint.riskDenied"),
        SubmissionFailure::Running => zh!("hint.busy"),
        SubmissionFailure::QueueFull => zh!("hint.queueFull"),
        SubmissionFailure::NoTarget => zh!("hint.target"),
        SubmissionFailure::Other => zh!("hint.submit"),
    }
}

pub(super) fn attention(key: HintKey, text: &'static str, id: Option<&str>) {
    enqueue(key, text, id, false);
}

pub(super) fn automatic(pending: &mut HashSet<String>, key: HintKey, text: &'static str, id: &str) {
    if pending.insert(id.to_owned()) && !enqueue(key, text, Some(id), true) {
        pending.remove(id);
    }
}

fn enqueue(key: HintKey, text: &'static str, id: Option<&str>, automatic: bool) -> bool {
    let mut point = POINT::default();
    unsafe {
        GetCursorPos(&mut point);
    }
    if post(Message::Show(Hint {
        point: [point.x, point.y],
        text,
        execution: id.map(str::to_owned),
        key,
        created: Instant::now(),
        automatic,
    }))
    .is_err()
    {
        crate::platform_log::record("hint_unavailable", id, None);
        return false;
    }
    true
}

impl LibraryWindow {
    pub(super) fn announcement_claimed(&self, id: &str) -> bool {
        self.pending_announcements.contains(id) || self.announced.iter().any(|seen| seen == id)
    }

    pub(super) fn wheel_failure(&self, notice: crate::desktop::WheelNotice) {
        let text = match notice.kind {
            WheelFailure::Platform => zh!("hint.wheel"),
            WheelFailure::Elevated => zh!("desktop.elevatedWheelFailed"),
            WheelFailure::Replay => zh!("wheel.runtime.replay"),
            WheelFailure::TargetBlocked => zh!("wheel.runtime.targetBlocked"),
            WheelFailure::ContextPending => zh!("wheel.runtime.contextPending"),
            WheelFailure::ContextInterrupted => zh!("wheel.runtime.contextInterrupted"),
            WheelFailure::InvalidSlot => zh!("hint.invalidSlot"),
            WheelFailure::Submit(kind) => submission_text(kind, zh!("hint.wheelChanged")),
        };
        crate::platform_log::record_failure("wheel_action", &notice.reason);
        let mut delivered = false;
        if let (Some(target), Some(desktop)) = (&notice.plugin, &self.desktop) {
            self.state.activity.notify_if_enabled(&target.plugin, || {
                delivered = desktop.show_notification(zh!("host.wheel.title"), text);
                if !delivered {
                    crate::platform_log::record(
                        "wheel_notification",
                        None,
                        io::Error::last_os_error().raw_os_error(),
                    );
                }
            });
        }
        if !delivered {
            attention(HintKey::Wheel(notice.plugin, notice.kind), text, None);
        }
    }

    pub(super) fn notify_paste_failures(&mut self, state: &LibraryState) {
        let prior = self.state.clone();
        for (plugin, session) in &state.sessions {
            let previous = prior
                .sessions
                .get(plugin)
                .filter(|prior| prior.runtime_id == session.runtime_id);
            for (id, status) in &session.paste_notices {
                if previous.is_some_and(|s| s.paste_notices.iter().any(|(seen, _)| seen == id)) {
                    continue;
                }
                let text = match *status {
                    "clipboardChanged" => zh!("hint.clipboardChanged"),
                    _ => zh!("hint.paste"),
                };
                self.report_once(state, plugin, id, Cause::Paste(status), text);
            }
        }
    }

    fn action_failure(&mut self, plugin: &str, id: &str, cause: Cause, text: &'static str) {
        let state = self.state.clone();
        self.report_once(&state, plugin, id, cause, text);
    }

    fn report_once(
        &mut self,
        state: &LibraryState,
        plugin: &str,
        id: &str,
        cause: Cause,
        text: &'static str,
    ) {
        if self.announcement_claimed(id) {
            return;
        }
        let mut delivered = false;
        if let Some(desktop) = &self.desktop {
            state.activity.notify_if_enabled(plugin, || {
                delivered =
                    desktop.show_notification(&super::activity::plugin_name(state, plugin), text);
                if !delivered {
                    crate::platform_log::record(
                        "action_notification",
                        Some(id),
                        io::Error::last_os_error().raw_os_error(),
                    );
                    let _ = self.commands.send(Command::FeedbackOutcome {
                        execution: id.into(),
                        channel: FeedbackChannel::Notification,
                        status: FeedbackStatus::Retryable,
                    });
                }
            });
        }
        if delivered {
            remember(&mut self.announced, id);
        } else {
            let action = state
                .sessions
                .get(plugin)
                .and_then(|session| session.executions.iter().find(|e| e.id == id))
                .map(|e| &e.action_id)
                .or_else(|| {
                    state
                        .activity
                        .tasks
                        .iter()
                        .find(|t| t.id == id && t.plugin == plugin)
                        .map(|t| &t.action)
                });
            let key = match action {
                Some(action) => HintKey::Task(plugin.into(), action.clone(), cause),
                None => HintKey::Execution(id.into(), cause),
            };
            automatic(&mut self.pending_announcements, key, text, id);
        }
    }
}

pub(super) fn remember(recent: &mut std::collections::VecDeque<String>, id: &str) -> bool {
    if recent.iter().any(|seen| seen == id) {
        return false;
    }
    if recent.len() >= 256 {
        recent.pop_front();
    }
    recent.push_back(id.to_owned());
    true
}

pub(crate) fn report_launch_failure(plugin: &str, execution: &str) {
    let text = zh!("host.task.activate");
    if post(Message::ActionFailed(
        plugin.into(),
        execution.into(),
        Cause::Handoff,
        text,
    ))
    .is_err()
    {
        crate::platform_log::record("launch_notice_failed", Some(execution), None);
    }
}

pub(crate) fn report_blocked_chord(plugin: &str, execution: &str, step: &str) {
    let text = match step {
        "OUTPUT_HOTKEY_REGISTERED" => zh!("hint.chordBound"),
        "WAIT_FOR_KEY_RELEASE" => zh!("hint.releaseKeys"),
        "INPUT_BUSY" | "HISTORY_SYNC_BUSY" => zh!("hint.desktopBusy"),
        "PERMISSION" => zh!("hint.denied"),
        "INSTALL_KEYBOARD_HOOK"
        | "START_KEYBOARD_TIMER"
        | "START_KEYBOARD_THREAD"
        | "REGISTER_HISTORY_EVENT"
        | "INSTALL_HISTORY_EVENT"
        | "START_HISTORY_NOTIFIER"
        | "HISTORY_SYNC_UNAVAILABLE"
        | "HISTORY_SYNC_TIMEOUT"
        | "HISTORY_SYNC_ON_UI_THREAD" => {
            zh!("hint.interrupted")
        }
        _ => return,
    };
    if post(Message::ActionFailed(
        plugin.into(),
        execution.into(),
        Cause::BlockedShortcut(step.into()),
        text,
    ))
    .is_err()
    {
        crate::platform_log::record("chord_notice_failed", Some(execution), None);
    }
}

pub(crate) fn retire_hint() -> mpsc::Receiver<()> {
    let (tx, rx) = mpsc::channel();
    if MESSAGES.get().is_none() {
        let _ = tx.send(());
    } else {
        let _ = post(Message::Retire(tx));
    }
    rx
}

pub(crate) fn resume_hints() {
    let _ = post(Message::Resume);
}
