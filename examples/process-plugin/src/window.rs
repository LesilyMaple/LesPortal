use std::sync::mpsc::Sender;
use std::time::Instant;

use async_channel::Receiver;
use gpui_kit::component::{ActiveTheme, label::Label};
use gpui_kit::{
    App, Context, QuitMode, Window, WindowBounds, WindowOptions, div, prelude::*, px, size,
};

pub(crate) struct OpenRequest {
    pub deadline: Instant,
    pub reply: Sender<Result<(), &'static str>>,
}

struct ExampleWindow;

impl Render for ExampleWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .p_8()
            .gap_3()
            .justify_center()
            .text_color(cx.theme().foreground)
            .child(Label::new(lesportal_ui::zh!("window.sample")).text_xl())
            .child(Label::new(format!(
                lesportal_ui::zh!("window.pid"),
                std::process::id()
            )))
    }
}

fn open(request: OpenRequest, cx: &mut App) {
    if Instant::now() >= request.deadline {
        let _ = request.reply.send(Err("WINDOW_OPEN_TIMEOUT"));
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(size(px(400.), px(220.)), cx)),
        ..Default::default()
    };
    let Ok((handle, _)) =
        lesportal_ui::open_window(lesportal_ui::zh!("window.sample"), options, cx, |_, cx| {
            cx.new(|_| ExampleWindow)
        })
    else {
        let _ = request.reply.send(Err("WINDOW_OPEN_FAILED"));
        return;
    };
    cx.activate(true);
    let _ = handle.update(cx, |_, window, _| {
        window.on_next_frame(move |window, _| {
            if Instant::now() >= request.deadline {
                let _ = request.reply.send(Err("WINDOW_OPEN_TIMEOUT"));
                window.remove_window();
            } else if request.reply.send(Ok(())).is_err() {
                // Host 已停止或等待者已超时，收回迟到窗口。
                window.remove_window();
            }
        });
    });
}

/// 仅窗口动作触发 GPUI 初始化。关闭任意示例窗口不影响 IPC 线程及在途调用。
pub(crate) fn serve(requests: Receiver<OpenRequest>) {
    let Ok(first) = requests.recv_blocking() else {
        return;
    };
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_kit::component::set_locale("zh-CN");
            let path = std::env::var_os("LESPORTAL_APPEARANCE_FILE").map(Into::into);
            lesportal_ui::when_appearance_ready(path, cx, move |cx| {
                open(first, cx);
                cx.spawn(async move |cx| {
                    while let Ok(reply) = requests.recv().await {
                        cx.update(|cx| open(reply, cx));
                    }
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        });
}
