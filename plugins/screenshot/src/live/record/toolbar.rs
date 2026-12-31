mod hints;
pub(super) use hints::ToolbarHints;

use super::*;
use crate::toolbar_icons::ToolbarIcon;
use gpui_kit::{component::ActiveTheme, prelude::*};
use lesportal_ui::{
    ScrollContainer,
    design::{self, Disableable},
};

impl Controls {
    fn recording_row(&self, panel: Div, cx: &mut Context<Self>) -> Div {
        let foreground = cx.theme().popover_foreground;
        let icon_button =
            |id: &'static str, tip: &'static str, icon: ToolbarIcon, enabled: bool| {
                design::media::toolbar_button(id, design::COMPACT_HEIGHT, tip)
                    .p_0()
                    .disabled(!enabled)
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
        design::floating_toolbar(panel, cx)
            .on_children_prepainted(move |children, w, _| {
                if let [_, _, pause, stop] = children.as_slice() {
                    hints
                        .borrow_mut()
                        .set(w, *pause, *stop, paused, can_pause, can_stop);
                }
            })
            .child(
                design::media::recording_dot(paused)
                    .id("record-light")
                    .aria_label(if paused { "已暂停" } else { "录制中" }),
            )
            .child(
                design::media::recording_time(self.clock.clone())
                    .flex_none()
                    .ml(design::FIELD_GAP)
                    .mr(design::GROUP_GAP),
            )
            .child(
                icon_button("record-pause", tip, ToolbarIcon::Pause, can_pause)
                    .on_click(cx.listener(move |v, _, window, cx| v.send(cmd(), window, cx))),
            )
            .child(
                icon_button("record-stop", "停止", ToolbarIcon::Stop, can_stop)
                    .ml(design::FIELD_GAP)
                    .on_click(cx.listener(|v, _, window, cx| v.send(Command::Stop, window, cx))),
            )
    }

    fn status_row(&self, panel: Div, cx: &mut Context<Self>) -> Div {
        let detailed = self.phase == Phase::Error;
        let mut actions = design::inline_row()
            .flex_none()
            .gap(design::COMPACT_INSET)
            .when(detailed, |row| row.flex_wrap());
        let commands: &[(&str, fn() -> Command)] = match self.phase {
            Phase::Preparing => &[("取消录屏", || Command::Keep)],
            Phase::Error => &[("关闭", || Command::Keep)],
            _ => &[],
        };
        for &(label, command) in commands {
            actions = actions.child(
                design::tool_button(label)
                    .h(design::TOOL_HEIGHT)
                    .label(label)
                    .on_click(cx.listener(move |v, _, w, cx| {
                        // A click on the rendered error's own Close button also
                        // confirms a passive bar that never received keyboard focus.
                        if detailed && v.phase == Phase::Error {
                            v.session.displayed_failure.set(v.session.failure.get());
                        }
                        v.send(command(), w, cx)
                    })),
            );
        }
        let notice = div()
            .min_w_0()
            .map(|d| design::auxiliary(d, 1.))
            .child(self.notice.clone())
            .when_some(
                self.directory
                    .clone()
                    .filter(|_| self.phase == Phase::Error),
                |this, directory| {
                    this.child(
                        design::link("rec-folder")
                            .child("打开恢复目录")
                            .on_click(move |_, _, cx| cx.reveal_path(&directory)),
                    )
                },
            );
        let panel = design::floating_toolbar(panel, cx)
            .items_stretch()
            .px(design::FIELD_GAP)
            .gap(design::FIELD_GAP);
        if detailed && self.current_bounds == self.bounds.compact {
            panel.child(
                ScrollContainer::vertical(
                    div()
                        .id("record-status-compact-detail")
                        .size_full()
                        .child(design::compact_field().child(notice).child(actions)),
                )
                .with_subtle_scrollbar(),
            )
        } else if detailed {
            panel
                .flex_col()
                .child(
                    ScrollContainer::vertical(
                        div()
                            .id("record-status-detail")
                            .min_h_0()
                            .flex_1()
                            .child(notice),
                    )
                    .with_subtle_scrollbar(),
                )
                .child(actions)
        } else {
            panel.items_center().justify_center().child(actions)
        }
    }
}

impl Render for Controls {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.phase == Phase::Error
            && let Some(stage) = self.session.failure.get()
            && self.session.displayed_failure.get() != Some(stage)
            && window.viewport_size().height > px(1.)
            && window.viewport_size().width > px(1.)
        {
            let session = Rc::downgrade(&self.session);
            window.on_next_frame(move |w, _| {
                if let Some(session) = session.upgrade()
                    && session.failure.get() == Some(stage)
                    && w.is_window_active()
                {
                    session.displayed_failure.set(Some(stage));
                }
            });
        }
        let panel = div()
            .size_full()
            .flex()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key != "escape" || e.is_held {
                    return;
                }
                match v.phase {
                    Phase::Finalizing | Phase::Organizing | Phase::Closing => {}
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
            if self.phase == Phase::Organizing {
                design::floating_toolbar(panel, cx)
                    .items_center()
                    .justify_center()
                    .child(design::hint("正在整理录像…", cx))
            } else if matches!(self.phase, Phase::Preparing | Phase::Error) {
                self.status_row(panel, cx)
            } else {
                panel
            }
        }
    }
}
