use super::*;
use crate::desktop::foreground;
use gpui_kit::{App, WindowBounds, WindowOptions, px, size};

struct LaunchHint {
    hwnd: usize,
}
impl Drop for LaunchHint {
    fn drop(&mut self) {
        foreground::retire_hint(self.hwnd);
    }
}
impl Render for LaunchHint {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .p_4()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(Label::new(lesportal_ui::zh!("foreground.pending")))
            .child(
                Button::new("cancel-launch")
                    .outline()
                    .label(lesportal_ui::zh!("palette.cancel"))
                    .on_click(cx.listener(|_, _, _, _| foreground::cancel_hint())),
            )
    }
}
pub(super) fn install(
    desktop: std::rc::Rc<crate::desktop::Desktop>,
    cx: &mut Context<LibraryWindow>,
) {
    let (tx, rx) = async_channel::unbounded::<foreground::HintCommand>();
    let observer = foreground::connect_hint(&desktop, tx);
    if observer.is_none() {
        crate::plugin_process::host_log(format_args!(
            "event=foreground_observer_install_failed system_error={:?}",
            std::io::Error::last_os_error().raw_os_error()
        ));
    }
    cx.spawn(async move |view, cx| {
        let _observer = observer;
        while let Ok(command) = rx.recv().await {
            if let Some(notice) = command.handle() {
                let _ = view.read_with(cx, |view, _| {
                    view.state.activity.notify_if_enabled(&notice.plugin, || {
                        let message = format!(
                            lesportal_ui::zh!("foreground.failed"),
                            title = notice.action_title
                        );
                        if !desktop.show_notification(lesportal_ui::zh!("foreground.title"), &message)
                        {
                            crate::plugin_process::host_log(format_args!(
                                "event=foreground_notification_failed execution_id={} system_error={:?}",
                                notice.execution,
                                std::io::Error::last_os_error().raw_os_error()
                            ));
                        }
                    });
                });
            }
        }
    })
    .detach();
    cx.defer(move |app: &mut App| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(336.), px(122.)), app)),
            show: false,
            focus: false,
            ..Default::default()
        };
        let opened = lesportal_ui::open_window(
            lesportal_ui::zh!("foreground.title"),
            options,
            app,
            |w, app| {
                let hwnd = lesportal_ui::foreground_window_handle(w) as usize;
                let handle = w.window_handle();
                w.on_window_should_close(app, |_, _| {
                    foreground::cancel_hint();
                    false
                });
                app.new(|cx| {
                    cx.intercept_keystrokes(move |e, w, cx| {
                        if w.window_handle() == handle && e.keystroke.key == "escape" {
                            foreground::cancel_hint();
                            cx.stop_propagation();
                            w.prevent_default();
                        }
                    })
                    .detach();
                    foreground::install_hint(hwnd);
                    LaunchHint { hwnd }
                })
            },
        );
        if opened.is_err() {
            crate::plugin_process::host_log(format_args!("event=foreground_hint_create_failed"));
        }
    });
}
