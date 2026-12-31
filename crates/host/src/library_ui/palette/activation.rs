use super::*;
use crate::{
    desktop::{PanelActivationError, foreground},
    platform_log::PanelFailure,
};
use std::time::{Duration, Instant};

const CONFIRM_BUDGET: Duration = Duration::from_millis(500);
const POLL_INTERVAL: Duration = Duration::from_millis(12);

#[derive(Clone)]
pub(super) struct Layer {
    request: PanelActivation,
    hwnd: u64,
    reused: bool,
}

impl Layer {
    pub(super) fn id(&self) -> u64 {
        self.request.id()
    }

    pub(super) fn change(&self, enabled: bool) -> Result<(), PanelActivationError> {
        lesportal_ui::set_window_temporarily_topmost(self.hwnd, enabled).map_err(|code| {
            PanelActivationError {
                stage: if enabled {
                    "raise_panel"
                } else {
                    "lower_panel"
                },
                code,
            }
        })
    }

    pub(super) fn lower(&self, commands: &CommandSender) -> bool {
        if let Err(error) = self.change(false) {
            report_error(commands, &self.request, self.reused, error);
            return false;
        }
        true
    }
}

pub(super) fn report(
    commands: &CommandSender,
    request: &PanelActivation,
    reused: bool,
    stage: &'static str,
    status: &'static str,
    system_code: Option<u32>,
) {
    let _ = commands.send(Command::PanelActivationFailed(PanelFailure {
        request_id: request.id(),
        entry: request.entry(),
        elapsed: request.elapsed(),
        reused,
        stage,
        status,
        system_code,
    }));
}

pub(super) fn report_error(
    commands: &CommandSender,
    request: &PanelActivation,
    reused: bool,
    error: PanelActivationError,
) {
    let status = match error.stage {
        "superseded" => return,
        "cancelled" => "focus_changed",
        "set_foreground" => "denied",
        "waiting_for_window" | "foreground_verified" => "timeout",
        _ => "unavailable",
    };
    report(commands, request, reused, error.stage, status, error.code);
    // A focus change is an intentional dismissal. Lowering is cleanup and
    // can fail alongside the original request, which owns the feedback.
    if request.is_latest() && !matches!(error.stage, "cancelled" | "lower_panel") {
        topmost_hint::attention(
            topmost_hint::HintKey::PanelOpen,
            lesportal_ui::zh!("host.palette.openFailed"),
            None,
        );
    }
}

impl Palette {
    /// Native Z-order updates can reenter GPUI. Re-read the desired state when the UI task runs.
    pub(super) fn sync_layer(&self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(layer) = self.layer.clone() else {
            return;
        };
        let commands = self.commands.clone();
        cx.spawn_in(w, async move |view, cx| {
            let desired = cx.update(|_, app| {
                view.read_with(app, |p, _| {
                    (p.layer.as_ref()?.id() == layer.id() && p.activation.is_none())
                        .then(|| p.handoff.is_none() && foreground::front() == layer.hwnd as usize)
                })
            });
            if let Ok(Ok(Some(raised))) = desired
                && (!raised || layer.request.is_latest())
                && let Err(error) = layer.change(raised)
            {
                report_error(&commands, &layer.request, layer.reused, error);
                // A retained, inactive panel must never cover the user's current window.
                let _ = cx.update(|w, _| {
                    if layer.request.is_latest() {
                        w.remove_window();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn begin_activation(
        &mut self,
        request: PanelActivation,
        reused: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(old) = self.activation.replace(request.clone()) {
            old.cancel();
        }
        let hwnd = lesportal_ui::foreground_window_handle(w) as usize;
        let layer = Layer {
            request: request.clone(),
            hwnd: hwnd as u64,
            reused,
        };
        self.layer = Some(layer.clone());
        let layout = surface::Layout::for_window(w, self);
        let height = self.target_height(w, layout.extra_height);
        let commands = self.commands.clone();
        let deadline = Instant::now() + CONFIRM_BUDGET;
        cx.spawn_in(w, async move |view, cx| {
            // Native show/activation can synchronously send messages into GPUI.
            // Run outside an App or Window update and keep the GUI message loop free.
            let result = async {
                request.check(hwnd)?;
                if Instant::now() >= deadline {
                    return Err(PanelActivationError {
                        stage: "foreground_verified",
                        code: None,
                    });
                }
                if !reused || foreground::front() != hwnd {
                    placement::position(hwnd, height, true);
                }
                request.reveal(hwnd)?;
                if hwnd != 0 && foreground::front() == hwnd {
                    return request.check(hwnd);
                }
                let receipt = request.activate(hwnd);
                let mut accepted = false;
                loop {
                    request.check_pending(hwnd)?;
                    if Instant::now() >= deadline {
                        return Err(PanelActivationError {
                            stage: "foreground_verified",
                            code: None,
                        });
                    }
                    if hwnd != 0 && foreground::front() == hwnd {
                        return Ok(());
                    }
                    if !accepted {
                        match receipt.try_recv() {
                            Ok(result) => {
                                result?;
                                accepted = true;
                            }
                            Err(async_channel::TryRecvError::Closed) => {
                                return Err(PanelActivationError {
                                    stage: "messaging",
                                    code: None,
                                });
                            }
                            Err(async_channel::TryRecvError::Empty) => {}
                        }
                    }
                    cx.background_executor().timer(POLL_INTERVAL).await;
                }
            }
            .await
            .and_then(|()| {
                request.check(hwnd)?;
                if foreground::front() != hwnd {
                    return Err(PanelActivationError {
                        stage: "cancelled",
                        code: None,
                    });
                }
                layer.change(true)?;
                request.check(hwnd)?;
                if foreground::front() != hwnd {
                    return Err(PanelActivationError {
                        stage: "cancelled",
                        code: None,
                    });
                }
                Ok(())
            });
            // A newer request or a plugin handoff may already own this same HWND.
            if !matches!(
                view.read_with(cx, |p, _| p.activation.as_ref().map(PanelActivation::id)),
                Ok(Some(id)) if id == request.id()
            ) {
                return;
            }
            let lowered = result.is_ok() || !request.is_latest() || layer.lower(&commands);
            let hide = cx.update(|w, app| {
                view.update(app, |p, cx| {
                    if p.activation.as_ref().map(PanelActivation::id) != Some(request.id()) {
                        return false;
                    }
                    p.activation = None;
                    request.cancel();
                    // A newer hotkey can already be queued while GPUI still holds this entity.
                    // Preserve it for that request, including its editor and pending input.
                    if !request.is_latest() || matches!(result, Err(e) if e.stage == "superseded") {
                        p.sync_layer(w, cx);
                        return false;
                    }
                    let Err(error) = result else { return false };
                    p.layer = None;
                    let stage = error.stage;
                    report_error(&commands, &request, reused, error);
                    if reused && !p.state.activity.desktop.close_on_blur {
                        // A retained editor keeps its text, selected row and composition state.
                        return !lowered || stage != "cancelled";
                    }
                    w.remove_window();
                    false
                })
            });
            if matches!(hide, Ok(Ok(true))) && request.is_latest() {
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                        hwnd as _,
                        windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE,
                    );
                }
            }
        })
        .detach();
    }
}
