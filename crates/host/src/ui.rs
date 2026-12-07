use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::{
    ActiveTheme,
    button::ButtonVariants,
    empty::{Empty, EmptyHeader, EmptyTitle},
    label::Label,
};
use gpui_kit::{Context, FocusHandle, KeyDownEvent, Window, div, prelude::*};

use crate::{
    main_style,
    plugin_process::{PluginControl, PluginState},
};

pub(crate) struct DevExample {
    pub path: PathBuf,
    pub control: PluginControl,
}

pub(crate) struct MainWindow {
    example: Option<DevExample>,
    state: PluginState,
    focus: FocusHandle,
}

impl MainWindow {
    pub(crate) fn new(
        example: Option<DevExample>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            example,
            state: PluginState::Idle,
            focus,
        }
    }

    fn can_start(&self) -> bool {
        self.example.is_some() && !self.state.is_active()
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let Some(example) = &self.example else {
            return;
        };
        if !self.can_start() {
            return;
        }
        if let Err(error) = example.control.start(&example.path) {
            self.state = PluginState::Failed(error.to_string());
            cx.notify();
            return;
        }
        self.state = PluginState::Starting;
        cx.notify();

        // 只在一次启动之后观察状态。等待与绘制解耦，静止的空窗口无需轮询。
        let control = example.control.clone();
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let state = control.state();
                let active = state.is_active();
                let updated = view.update(cx, |view, cx| {
                    if view.state != state {
                        view.state = state;
                        cx.notify();
                    }
                });
                if updated.is_err() || !active {
                    break;
                }
            }
        })
        .detach();
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        main_style::prepare(window);
        let heading = match self.state {
            PluginState::Starting => lesportal_ui::zh!("host.development.starting"),
            PluginState::Running(_) => lesportal_ui::zh!("host.development.running"),
            _ => lesportal_ui::zh!("library.empty"),
        };
        let mut panel = div()
            .id("main-window")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .text_size(main_style::BODY)
            .text_color(cx.theme().foreground)
            .font_family("Microsoft YaHei UI");

        if let Some(example) = &self.example {
            panel = panel
                .items_start()
                .p(main_style::PAGE_PADDING)
                .gap_3()
                .child(Label::new(heading).text_size(main_style::PAGE_TITLE));
            let detail = match &self.state {
                PluginState::Idle | PluginState::Starting => {
                    let name = example.path.file_name().unwrap_or(example.path.as_os_str());
                    format!(
                        lesportal_ui::zh!("host.development.source"),
                        name.to_string_lossy()
                    )
                }
                PluginState::Running(pid) => {
                    format!(lesportal_ui::zh!("host.development.pid"), pid = pid)
                }
                PluginState::Exited { pid, status } => match status.code() {
                    Some(code) => format!(
                        lesportal_ui::zh!("host.development.exitedCode"),
                        pid = pid,
                        code = code
                    ),
                    None => format!(lesportal_ui::zh!("host.development.exited"), pid = pid),
                },
                PluginState::Failed(error) => {
                    format!(lesportal_ui::zh!("host.development.failed"), error = error)
                }
            };
            panel = panel.child(
                Label::new(detail)
                    .text_size(main_style::AUXILIARY)
                    .text_color(cx.theme().muted_foreground),
            );
            if self.can_start() {
                panel = panel
                    .on_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
                        if event.keystroke.key == "enter"
                            && !event.keystroke.modifiers.modified()
                            && !event.is_held
                        {
                            view.start(cx);
                        }
                    }))
                    .child(
                        main_style::button("start-example")
                            .primary()
                            .label(lesportal_ui::zh!("host.development.start"))
                            .on_click(cx.listener(|view, _, window, cx| {
                                // 启动后按钮离开界面，保持窗口的键盘焦点。
                                view.focus.focus(window, cx);
                                view.start(cx);
                            })),
                    );
            }
        } else {
            panel = panel.child(
                Empty::new().header(
                    EmptyHeader::new().title(
                        EmptyTitle::new()
                            .text_size(main_style::PAGE_TITLE)
                            .child(Label::new(heading)),
                    ),
                ),
            );
        }
        panel
    }
}
