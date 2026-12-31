use super::{Player, SPEEDS};
use gpui_kit::{
    component::{ActiveTheme, Selectable, button::ButtonVariants},
    prelude::*,
    *,
};

use lesportal_ui::design::{self, Disableable};

impl Player {
    fn toolbars(&self, w: &Window, cx: &mut Context<Self>) -> (Div, Div) {
        let button = |action: &'static str,
                      caption: String,
                      tip: &'static str,
                      enabled: bool,
                      cx: &mut Context<Self>| {
            design::tool_button(action)
                .map(|button| match action {
                    "保存" => button.primary(),
                    "丢弃" => button.danger().outline(),
                    "循环" => button.ghost().selected(self.repeat).toggled(self.repeat),
                    _ => button.secondary(),
                })
                .flex_none()
                .w(px(52.))
                .p_0()
                .tab_stop(true)
                .disabled(self.busy || !enabled)
                .label(caption)
                .when(!tip.is_empty(), |b| b.tooltip(tip))
                .on_click(cx.listener(move |v, _, w, cx| v.command(action, w, cx)))
        };
        // Playback stays with the timeline. Allow extra space for both hour fields.
        let narrow = w.viewport_size().width < px(if self.duration >= 3600. { 620. } else { 570. });
        let controls = || {
            design::inline_row()
                .flex_none()
                .when(narrow, |row| row.gap(design::COMPACT_INSET))
        };
        let left = controls()
            .child(button(
                "播放",
                if self.playing { "暂停" } else { "播放" }.into(),
                "播放/暂停（空格）",
                self.opened,
                cx,
            ))
            .child(button(
                "快退",
                "快退".into(),
                "后退 5 秒（←）",
                self.opened,
                cx,
            ))
            .child(button(
                "快进",
                "快进".into(),
                "前进 5 秒（→）",
                self.opened,
                cx,
            ));
        let speed = if SPEEDS[self.speed] == 1. {
            "1.0x".into()
        } else {
            format!("{}x", SPEEDS[self.speed])
        };
        let right = controls()
            .child(button("倍速", speed, "倍速（点击切换）", self.opened, cx))
            .child(button(
                "循环",
                "循环".into(),
                if self.repeat {
                    "已开启循环，按 L 关闭"
                } else {
                    "已关闭循环，按 L 开启"
                },
                true,
                cx,
            ));
        // Keep the destructive action away from the close button, which retains the MP4.
        let files_ready = self.pending_copy.is_none();
        let slow_copy = self.pending_copy.as_ref().is_some_and(|copy| copy.slow);
        let files = design::actions()
            .child(button(
                "丢弃",
                "丢弃".into(),
                if self.copied.is_some() {
                    "直接丢弃原录像，保留已复制的副本"
                } else {
                    "直接丢弃原录像。按 Esc 关闭预览可保留录像"
                },
                files_ready,
                cx,
            ))
            .child(design::media::divider(design::space::ZERO, cx).h(design::TOOLBAR_LABEL_HEIGHT))
            .child(button(
                "复制",
                if slow_copy { "复制中" } else { "复制" }.into(),
                "复制 MP4 文件（Ctrl+C）",
                files_ready,
                cx,
            ))
            .child(button(
                "保存",
                "保存".into(),
                "另存完整的 MP4 录像",
                files_ready,
                cx,
            ));
        let header = crate::views::result_bar(
            format!("录屏 · {} × {} px", self.area.w, self.area.h),
            files,
            "关闭预览并保留录像",
            |v: &mut Self, w, cx| v.command("关闭", w, cx),
            w,
            cx,
        );
        // Match both clocks to the full duration so seeking across a minute
        // or hour boundary never moves the slider under the pointer.
        let duration = self.duration as u64;
        let stamp = |seconds: f64| {
            let s = (seconds as u64).min(duration);
            let text = if duration >= 3600 {
                let width = (duration / 3600).ilog10() as usize + 1;
                format!("{:0width$}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
            } else if duration >= 600 {
                format!("{:02}:{:02}", s / 60, s % 60)
            } else {
                format!("{}:{:02}", s / 60, s % 60)
            };
            design::monospaced(div()).flex_none().child(text)
        };
        let progress = design::inline_row()
            .flex_1()
            .child(stamp(if self.dragging {
                f64::from(self.slider.read(cx).value().end())
            } else {
                self.at
            }))
            .child(div().flex_1().min_w_0().child(design::slider_with_disabled(
                &self.slider,
                "视频进度",
                self.busy || !self.opened,
            )))
            .child(stamp(self.duration));
        let row = || design::inline_row().gap(design::GROUP_GAP).w_full();
        let layout = if narrow {
            design::compact_field()
                .child(
                    design::filters()
                        .w_full()
                        .justify_between()
                        .child(left)
                        .child(right),
                )
                .child(row().child(progress))
        } else {
            row().child(left).child(progress).child(right)
        };
        let playback = div()
            .flex_none()
            .w_full()
            .p(design::FIELD_GAP)
            .bg(cx.theme().popover)
            .map(|d| design::caption(d, 1.))
            .text_color(cx.theme().popover_foreground)
            .child(layout)
            .when(
                !self.notice.is_empty() || !self.copy_error.is_empty(),
                |panel| {
                    let dir = self.dir.clone();
                    panel.child(
                        design::actions()
                            .mt(design::COMPACT_INSET)
                            .child(
                                design::compact_field()
                                    .flex_1()
                                    .min_w(px(200.))
                                    .max_w_full()
                                    .children(
                                        [&self.notice, &self.copy_error]
                                            .into_iter()
                                            .filter(|message| !message.is_empty())
                                            .map(|message| design::error(message.clone(), 1., cx)),
                                    ),
                            )
                            .child(
                                design::link("preview-recovery")
                                    .child("打开恢复目录")
                                    .on_click(move |_, _, cx| cx.reveal_path(&dir)),
                            ),
                    )
                },
            );
        (header, playback)
    }
}

impl Render for Player {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = div()
            .id("record-preview-picture")
            .w_full()
            .flex_1()
            .min_h_0()
            .bg(design::media::CANVAS_BACKGROUND)
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, |event, w, cx| {
                if event.click_count == 2 {
                    lesportal_ui::toggle_maximized(w);
                    cx.stop_propagation();
                }
            })
            .when_some(self.image.as_ref(), |screen, image| {
                screen.child(design::capture_image(
                    image.clone(),
                    design::CapturePlacement::Player,
                ))
            });
        let (header, playback) = self.toolbars(w, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            // Let the slider handle its own arrow keys and Kit activate focused buttons.
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, w, cx| {
                let modifiers = e.keystroke.modifiers;
                let action = match e.keystroke.key.as_str() {
                    "c" | "C" if modifiers == Modifiers::control() && !e.is_held => "复制",
                    _ if modifiers.modified() => return,
                    "space" | " " if v.focus.is_focused(w) && !e.is_held => "播放",
                    "left" => "快退",
                    "right" => "快进",
                    "," => "前一帧",
                    "." => "后一帧",
                    "l" | "L" if !e.is_held => "循环",
                    "escape" if !e.is_held => "关闭",
                    _ => return,
                };
                v.command(action, w, cx);
                cx.stop_propagation();
            }))
            .child(header)
            .child(screen)
            .child(playback)
    }
}
