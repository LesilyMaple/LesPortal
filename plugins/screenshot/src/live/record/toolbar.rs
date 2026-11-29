mod hints;
pub(super) use hints::ToolbarHints;

use super::*;
use crate::toolbar_icons::ToolbarIcon;
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        link::Link,
    },
    prelude::*,
};

impl Controls {
    fn recording_row(&self, panel: Div, cx: &mut Context<Self>) -> Div {
        let (background, foreground, hover) = if cx.theme().mode.is_dark() {
            (rgba(0x181929e6), rgb(0xffffff), rgba(0xffffff1f))
        } else {
            (rgba(0xe1eaefe6), rgb(0x303345), rgba(0x18192914))
        };
        let style = ButtonCustomVariant::new(cx)
            .foreground(foreground.into())
            .hover(hover.into())
            .active(hover.into());
        let icon_button =
            |id: &'static str, tip: &'static str, icon: ToolbarIcon, enabled: bool| {
                Button::new(id)
                    .custom(style)
                    .small()
                    .w(px(32.))
                    .h(px(28.))
                    .p_0()
                    .rounded(px(4.))
                    .disabled(!enabled)
                    .accessibility_label(tip)
                    .child(icon.icon().text_color(foreground))
            };
        let paused = matches!(self.phase, Phase::Paused | Phase::Resuming);
        let (tip, cmd): (&'static str, fn() -> Command) = if paused {
            ("继续", || Command::Resume)
        } else {
            ("暂停", || Command::Pause)
        };
        let can_pause = matches!(self.phase, Phase::Recording | Phase::Paused);
        let can_stop = matches!(
            self.phase,
            Phase::Recording | Phase::Pausing | Phase::Paused | Phase::Resuming
        );
        let hints = self.hints.clone();
        panel
            .on_children_prepainted(move |children, w, _| {
                if let [_, _, pause, stop] = children.as_slice() {
                    hints
                        .borrow_mut()
                        .set(w, *pause, *stop, paused, can_pause, can_stop);
                }
            })
            .flex_row()
            .items_center()
            .px(px(10.))
            .py(px(5.))
            .rounded(px(4.))
            .bg(background)
            .text_color(foreground)
            .child(
                div()
                    .id("record-light")
                    .aria_label(if paused { "已暂停" } else { "录制中" })
                    .flex_none()
                    .size(px(10.))
                    .rounded_full()
                    .bg(rgb(if paused {
                        PAUSED_COLOR
                    } else {
                        RECORDING_COLOR
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .ml(px(8.))
                    .mr(px(14.))
                    .font_family("Consolas")
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(14.))
                    .whitespace_nowrap()
                    .child(self.clock.clone()),
            )
            .child(
                icon_button("record-pause", tip, ToolbarIcon::Pause, can_pause)
                    .on_click(cx.listener(move |v, _, window, cx| v.send(cmd(), window, cx))),
            )
            .child(
                icon_button("record-stop", "停止", ToolbarIcon::Stop, can_stop)
                    .ml(px(6.))
                    .on_click(cx.listener(|v, _, window, cx| v.send(Command::Stop, window, cx))),
            )
    }

    fn status_row(&self, panel: Div, cx: &mut Context<Self>) -> Div {
        let detailed = matches!(self.phase, Phase::Confirm | Phase::Error);
        let mut actions = div()
            .flex()
            .items_center()
            .flex_none()
            .gap_1()
            .when(detailed, |row| row.flex_wrap());
        let commands: &[(&str, fn() -> Command)] = match self.phase {
            Phase::Confirm => &[
                ("开始倒计时", || Command::Start),
                ("取消", || Command::Keep),
            ],
            Phase::Countdown | Phase::Starting => &[("取消", || Command::Keep)],
            Phase::Error => &[("关闭", || Command::Keep)],
            _ => &[],
        };
        for &(label, command) in commands {
            actions = actions.child(
                Button::new(label)
                    .small()
                    .label(label)
                    .when(label == "开始倒计时", |b| b.primary())
                    .on_click(cx.listener(move |v, _, w, cx| v.send(command(), w, cx))),
            );
        }
        let notice = div()
            .min_w_0()
            .text_sm()
            .child(self.notice.clone())
            .when_some(
                self.directory
                    .clone()
                    .filter(|_| self.phase == Phase::Error),
                |this, directory| {
                    this.child(
                        Link::new("rec-folder")
                            .child(format!("恢复目录　{}", directory.display()))
                            .on_click(move |_, _, cx| cx.reveal_path(&directory)),
                    )
                },
            );
        let panel = panel
            .px_2()
            .py_1()
            .gap_2()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .text_color(cx.theme().popover_foreground);
        if detailed && self.current_bounds == self.bounds.compact {
            panel.child(lesportal_ui::ScrollContainer::vertical(
                div()
                    .id("record-status-compact-detail")
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(notice)
                    .child(actions),
            ))
        } else if detailed {
            panel
                .flex_col()
                .child(lesportal_ui::ScrollContainer::vertical(
                    div()
                        .id("record-status-detail")
                        .min_h_0()
                        .flex_1()
                        .child(notice),
                ))
                .child(actions)
        } else {
            panel
                .items_center()
                .justify_between()
                .child(notice)
                .child(actions)
        }
    }
}

impl Render for Controls {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = div()
            .size_full()
            .flex()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key != "escape" {
                    return;
                }
                match v.phase {
                    Phase::Finalizing | Phase::Closing => {}
                    Phase::Recording | Phase::Paused | Phase::Pausing | Phase::Resuming => {
                        v.send(Command::Stop, window, cx)
                    }
                    _ => v.send(Command::Keep, window, cx),
                }
                cx.stop_propagation();
            }));
        if self.phase.shows_clock() {
            self.recording_row(panel, cx)
        } else {
            self.hints.borrow_mut().clear();
            self.status_row(panel, cx)
        }
    }
}
