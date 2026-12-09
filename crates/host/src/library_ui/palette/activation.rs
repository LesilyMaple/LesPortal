use super::*;
use crate::{
    desktop::{PanelActivationError, foreground},
    platform_log::PanelFailure,
};
use std::time::{Duration, Instant};

const CONFIRM_BUDGET: Duration = Duration::from_millis(500);
const POLL_INTERVAL: Duration = Duration::from_millis(12);

pub(super) fn report(
    commands: &Sender<Command>,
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
    commands: &Sender<Command>,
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
}

impl Palette {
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
                request.reveal(hwnd)?;
                if hwnd != 0 && foreground::front() == hwnd {
                    return request.check(hwnd);
                }
                let receipt = request.activate(hwnd);
                let mut accepted = false;
                loop {
                    request.check(hwnd)?;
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
            .await;
            let hide = cx.update(|w, app| {
                view.update(app, |p, _| {
                    if p.activation.as_ref().map(PanelActivation::id) != Some(request.id()) {
                        return false;
                    }
                    p.activation = None;
                    let Err(error) = result else { return false };
                    request.cancel();
                    let stage = error.stage;
                    report_error(&commands, &request, reused, error);
                    if stage == "superseded" {
                        return false;
                    }
                    if reused && !p.state.activity.desktop.close_on_blur {
                        // A retained editor keeps its text, selected row and composition state.
                        return stage != "cancelled";
                    }
                    w.remove_window();
                    false
                })
            });
            if matches!(hide, Ok(Ok(true))) {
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
