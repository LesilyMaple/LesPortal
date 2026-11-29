use super::{Player, SPEEDS};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        link::Link,
        slider::Slider,
    },
    prelude::*,
    *,
};

impl Player {
    fn toolbar(&self, w: &Window, cx: &mut Context<Self>) -> Div {
        let dark = cx.theme().mode.is_dark();
        let (bar, face, ink, hover, pressed, border) = if dark {
            (
                rgba(0x101010e6),
                rgb(0x50566a),
                rgb(0xf0f6fa),
                rgb(0x60687d),
                rgb(0x707a8f),
                rgb(0x60687d),
            )
        } else {
            (
                rgba(0xe1eaefe6),
                rgb(0xf0f6fa),
                rgb(0x303345),
                rgb(0xc4d1d8),
                rgb(0xa8b6c0),
                rgb(0xa8b6c0),
            )
        };
        let button = |action: &'static str,
                      caption: String,
                      tip: &'static str,
                      enabled: bool,
                      cx: &mut Context<Self>| {
            let bg = match action {
                "保存" => rgba(0x2e9e5bff),
                "循环" if self.repeat => rgba(0x3b9eff55),
                _ => face,
            };
            let fg = if action == "保存" {
                white()
            } else {
                ink.into()
            };
            let style = ButtonCustomVariant::new(cx)
                .color(bg.into())
                .foreground(fg)
                .hover(hover.into())
                .active(pressed.into());
            Button::new(action)
                .custom(style)
                .small()
                .flex_none()
                .w(px(52.))
                .h(px(32.))
                .p_0()
                .rounded(px(4.))
                .bg(bg)
                .border_1()
                .border_color(border)
                .disabled(self.busy || !enabled)
                .label(caption)
                .when(!tip.is_empty(), |b| b.tooltip(tip))
                .on_click(cx.listener(move |v, _, w, cx| v.command(action, w, cx)))
        };
        let left = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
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
        let right = div()
            .flex()
            .flex_none()
            .items_center()
            .child(button("倍速", speed, "倍速（点击切换）", self.opened, cx))
            .child(button("循环", "循环".into(), "循环播放（L）", true, cx).ml(px(6.)))
            .child(div().w(px(1.)).h(px(24.)).mx(px(8.)).bg(border))
            .child(button("保存", "保存".into(), "", true, cx).ml(px(8.)))
            .child(button("丢弃", "丢弃".into(), "", true, cx).ml(px(6.)));
        let stamp = |seconds: f64| {
            let s = seconds as u64;
            let text = if s >= 3600 {
                format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
            } else {
                format!("{}:{:02}", s / 60, s % 60)
            };
            div().flex_none().font_family("Consolas").child(text)
        };
        let progress = div()
            .flex()
            .items_center()
            .min_w_0()
            .flex_1()
            .child(stamp(if self.dragging {
                f64::from(self.slider.read(cx).value().end())
            } else {
                self.at
            }))
            .child(
                div().flex_1().min_w_0().mx(px(8.)).child(
                    Slider::new(&self.slider)
                        .disabled(self.busy || !self.opened)
                        .accessibility_label("视频进度"),
                ),
            )
            .child(stamp(self.duration).ml(px(8.)));
        let narrow = w.viewport_size().width < px(if self.duration >= 3600. { 740. } else { 690. });
        let row = || div().flex().items_center().w_full();
        let layout = if narrow {
            div()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(row().justify_between().child(left).child(right))
                .child(row().child(progress))
        } else {
            row().child(left).child(progress.mx(px(12.))).child(right)
        };
        div()
            .flex_none()
            .w_full()
            .px(px(10.))
            .py(px(6.))
            .bg(bar)
            .text_size(px(13.))
            .text_color(ink)
            .child(layout)
            .when(!self.notice.is_empty(), |panel| {
                let dir = self.dir.clone();
                panel.child(
                    div().mt(px(4.)).child(self.notice.clone()).child(
                        Link::new("preview-recovery")
                            .child("打开恢复目录")
                            .on_click(move |_, _, cx| cx.reveal_path(&dir)),
                    ),
                )
            })
    }
}

impl Render for Player {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = div()
            .id("record-preview-picture")
            .w_full()
            .flex_1()
            .min_h_0()
            .bg(black())
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, |event, w, cx| {
                if event.click_count == 2 {
                    // GPUI's Windows zoom() only maximizes. Match the native
                    // title bar and post restore on the second double-click.
                    if w.is_maximized() {
                        use windows_sys::Win32::UI::WindowsAndMessaging::{
                            SW_RESTORE, ShowWindowAsync,
                        };
                        unsafe {
                            ShowWindowAsync(crate::native::hwnd(w), SW_RESTORE);
                        }
                    } else {
                        w.zoom_window();
                    }
                    cx.stop_propagation();
                }
            })
            .when_some(self.image.as_ref(), |screen, image| {
                screen.child(
                    img(image.clone())
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                )
            });
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(black())
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|v, e: &KeyDownEvent, w, cx| {
                let action = match e.keystroke.key.as_str() {
                    "space" => "播放",
                    "left" => "快退",
                    "right" => "快进",
                    "," => "前一帧",
                    "." => "后一帧",
                    "l" | "L" => "循环",
                    "escape" => "关闭",
                    _ => return,
                };
                v.command(action, w, cx);
                cx.stop_propagation();
            }))
            .child(screen)
            .child(self.toolbar(w, cx))
    }
}
