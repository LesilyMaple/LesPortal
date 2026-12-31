use super::*;
use crate::desktop::{KeyUse, ShortcutCapture};
use gpui_kit::{FocusHandle, Subscription, Task};

/// One explicitly focused button owns the hook capture and its result subscription.
pub(super) struct ShortcutRecording {
    pub(super) focus: FocusHandle,
    _capture: ShortcutCapture,
    _blur: Subscription,
    _activation: Subscription,
    _result: Task<()>,
}

impl ShortcutRecording {
    pub(super) fn start<V: 'static>(
        window: &mut Window,
        cx: &mut Context<V>,
        focus: &FocusHandle,
        commands: CommandSender,
        plugin: String,
        cancel: fn(&mut V, &mut Window, &mut Context<V>),
        finish: impl FnOnce(&mut V, Result<Option<String>, String>, &mut Window, &mut Context<V>)
        + 'static,
    ) -> Result<Self, String> {
        let report_failure = move || {
            let _ = commands.send(Command::Panel(
                crate::library::PanelCommand::ShortcutCaptureFailed {
                    plugin: plugin.clone(),
                },
            ));
        };
        Self::start_with_report(
            window,
            cx,
            focus,
            KeyUse::Action,
            report_failure,
            cancel,
            finish,
        )
    }

    pub(super) fn start_with_report<V: 'static>(
        window: &mut Window,
        cx: &mut Context<V>,
        focus: &FocusHandle,
        usage: KeyUse,
        report_failure: impl Fn() + 'static,
        cancel: fn(&mut V, &mut Window, &mut Context<V>),
        finish: impl FnOnce(&mut V, Result<Option<String>, String>, &mut Window, &mut Context<V>)
        + 'static,
    ) -> Result<Self, String> {
        focus.focus(window, cx);
        let (capture, receiver) =
            ShortcutCapture::start(window, usage).inspect_err(|_| report_failure())?;
        let blur = cx.on_blur(focus, window, cancel);
        let activation = cx.observe_window_activation(window, move |view, window, cx| {
            if !window.is_window_active() {
                cancel(view, window, cx);
            }
        });
        let focused = focus.clone();
        let result = cx.spawn_in(window, async move |view, cx| {
            let recorded = receiver
                .recv()
                .await
                .unwrap_or_else(|_| Err(lesportal_ui::zh!("keys.captureUnavailable").into()));
            if recorded.is_err() {
                report_failure();
            }
            let _ = cx.update(|window, app| {
                view.update(app, |view, cx| {
                    if focused.is_focused(window) && window.is_window_active() {
                        finish(view, recorded, window, cx);
                    } else {
                        cancel(view, window, cx);
                    }
                })
            });
        });
        Ok(Self {
            focus: focus.clone(),
            _capture: capture,
            _blur: blur,
            _activation: activation,
            _result: result,
        })
    }
}
