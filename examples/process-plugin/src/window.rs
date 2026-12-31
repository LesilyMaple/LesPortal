use std::sync::mpsc::Sender;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Instant;

use async_channel::Receiver;
use gpui_kit::{
    AsyncApp, Context, Entity, QuitMode, Window, WindowBounds, WindowOptions, div, prelude::*, px,
    size,
};
use lesportal_ui::{
    IconAppearance, IconChoice, IconEvent, IconHistory, IconPicker, IconSurface, IconView,
    ScrollContainer, design,
};

pub(crate) struct OpenRequest {
    pub deadline: Instant,
    pub reply: Sender<Result<(), &'static str>>,
    pub foreground: Option<PreparedWindow>,
}

impl OpenRequest {
    fn expired(&self) -> bool {
        Instant::now() >= self.deadline
            || self
                .foreground
                .as_ref()
                .is_some_and(|p| !p.active.load(Ordering::Acquire))
    }
}

pub(crate) enum WindowUpdate {
    Ready(u64),
    Attempted(Result<(), Option<u32>>),
}

enum WindowCommand {
    Activate(u64),
    Commit,
}

pub(crate) struct PendingWindow {
    pub updates: mpsc::Receiver<WindowUpdate>,
    commands: async_channel::Sender<WindowCommand>,
    active: Arc<AtomicBool>,
}

pub(crate) struct PreparedWindow {
    updates: Sender<WindowUpdate>,
    commands: Receiver<WindowCommand>,
    active: Arc<AtomicBool>,
}

impl PendingWindow {
    pub fn prepare() -> (Self, PreparedWindow) {
        let (updates, responses) = mpsc::channel();
        let (commands, instructions) = async_channel::unbounded();
        let active = Arc::new(AtomicBool::new(true));
        (
            Self {
                updates: responses,
                commands,
                active: active.clone(),
            },
            PreparedWindow {
                updates,
                commands: instructions,
                active,
            },
        )
    }
    pub fn activate(&self, expected: u64) {
        let _ = self.commands.try_send(WindowCommand::Activate(expected));
    }
    pub fn commit(&self) {
        let _ = self.commands.try_send(WindowCommand::Commit);
    }
}

impl Drop for PendingWindow {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        self.commands.close();
    }
}

// 插件内部条目的外观只保存在本窗口。公开动作的图标偏好由 Host 管理。
#[derive(Default)]
struct ExampleWindow {
    appearance: IconAppearance,
    history: IconHistory,
    picker: Option<Entity<IconPicker>>,
}

impl ExampleWindow {
    fn inherited() -> IconAppearance {
        IconAppearance {
            choice: IconChoice::Builtin("app-window".into()),
            ..Default::default()
        }
    }

    fn edit_icon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.new(|cx| {
            IconPicker::new_styled(
                self.appearance.clone(),
                Self::inherited(),
                "恢复默认",
                self.history.clone(),
                false,
                window,
                cx,
            )
        });
        cx.subscribe_in(&picker, window, |view, picker, event: &IconEvent, _, cx| {
            match event {
                IconEvent::Apply(choice) => {
                    if *choice != view.appearance.choice {
                        view.history.remember(choice);
                    }
                    view.appearance = picker.read(cx).appearance();
                    view.picker = None;
                }
                IconEvent::Cancel => view.picker = None,
                IconEvent::History(history) => view.history = history.clone(),
                IconEvent::Failed(step, code) => eprintln!("icon_step={step} os_code={code:?}"),
            }
            cx.notify();
        })
        .detach();
        picker.update(cx, |p, cx| p.focus(window, cx));
        self.picker = Some(picker);
        cx.notify();
    }
}

impl Render for ExampleWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(picker) = &self.picker {
            return ScrollContainer::vertical(
                div()
                    .id("example-icon")
                    .size_full()
                    .flex()
                    .flex_col()
                    .p(design::LIST_INSET)
                    .pr(design::SCROLL_GUTTER)
                    .child(picker.clone()),
            )
            .with_scrollbar()
            .into_any_element();
        }
        let icon = self.appearance.resolved(&Self::inherited());
        design::actions()
            .size_full()
            .gap(design::GROUP_GAP)
            .p(design::CARD_PADDING)
            .justify_center()
            .child(IconView::styled(&icon, IconSurface::Detail, cx))
            .child(
                design::window_button("choose-icon")
                    .label("选择图标")
                    .on_click(cx.listener(|view, _, window, cx| view.edit_icon(window, cx))),
            )
            .child(
                design::window_button("close-example")
                    .label("关闭")
                    .tab_stop(true)
                    .on_click(|_, window, _| window.remove_window()),
            )
            .into_any_element()
    }
}

async fn open(request: OpenRequest, cx: &mut AsyncApp) {
    if request.expired() {
        let _ = request.reply.send(Err("WINDOW_OPEN_TIMEOUT"));
        return;
    }
    let opening = cx.update(|cx| {
        let options = WindowOptions {
            focus: request.foreground.is_none(),
            window_bounds: Some(WindowBounds::centered(None, size(px(540.), px(520.)), cx)),
            ..Default::default()
        };
        lesportal_ui::open_window(lesportal_ui::zh!("window.sample"), options, cx, |_, cx| {
            cx.new(|_| ExampleWindow::default())
        })
    });
    let Ok((handle, _)) = opening.await else {
        let _ = request.reply.send(Err("WINDOW_OPEN_FAILED"));
        return;
    };
    if request.expired() {
        let _ = handle.update(cx, |_, w, _| w.remove_window());
        let _ = request.reply.send(Err("WINDOW_OPEN_TIMEOUT"));
        return;
    }
    if let Some(surface) = request.foreground {
        let hwnd = handle
            .update(cx, |_, window, _| {
                lesportal_ui::foreground_window_handle(window)
            })
            .unwrap_or(0);
        if hwnd == 0 || surface.updates.send(WindowUpdate::Ready(hwnd)).is_err() {
            let _ = handle.update(cx, |_, w, _| w.remove_window());
            let _ = request.reply.send(Err("WINDOW_OPEN_FAILED"));
            return;
        }
        cx.spawn(async move |cx| {
            let mut attempted = false;
            while let Ok(command) = surface.commands.recv().await {
                if !surface.active.load(Ordering::Acquire) {
                    break;
                }
                if Instant::now() >= request.deadline {
                    let _ = request.reply.send(Err("WINDOW_OPEN_TIMEOUT"));
                    break;
                }
                match command {
                    WindowCommand::Activate(expected) if !attempted => {
                        attempted = true;
                        let live = handle
                            .update(cx, |_, w, _| lesportal_ui::foreground_window_handle(w))
                            .ok()
                            == Some(hwnd);
                        // Win32 may synchronously deliver GPUI input while activating.
                        let result = if live && surface.active.load(Ordering::Acquire) {
                            lesportal_ui::request_window_foreground(hwnd, expected)
                        } else {
                            Err(None)
                        };
                        let _ = surface.updates.send(WindowUpdate::Attempted(result));
                    }
                    WindowCommand::Commit => {
                        if handle.update(cx, |_, _, _| ()).is_err() {
                            let _ = request.reply.send(Err("WINDOW_OPEN_FAILED"));
                            return;
                        }
                        if request.reply.send(Ok(())).is_ok() {
                            return;
                        }
                        break;
                    }
                    _ => {}
                }
            }
            let _ = handle.update(cx, |_, w, _| w.remove_window());
        })
        .detach();
        return;
    }
    cx.update(|cx| cx.activate(true));
    let reply = request.reply.clone();
    let scheduled = handle.update(cx, |_, window, _| {
        window.on_next_frame(move |window, _| {
            if Instant::now() >= request.deadline {
                let _ = reply.send(Err("WINDOW_OPEN_TIMEOUT"));
                window.remove_window();
            } else if reply.send(Ok(())).is_err() {
                // Host 已停止或等待者已超时，收回迟到窗口。
                window.remove_window();
            }
        });
    });
    if scheduled.is_err() {
        let _ = request.reply.send(Err("WINDOW_OPEN_FAILED"));
    }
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
                cx.spawn(async move |cx| {
                    open(first, cx).await;
                    while let Ok(reply) = requests.recv().await {
                        open(reply, cx).await;
                    }
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        });
}
