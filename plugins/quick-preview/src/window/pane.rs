use super::{Event, Selection};
use crate::{content, placement, toolbar, view::Preview};
use gpui_kit::{assets::IconName, prelude::*, *};
use lesportal_ui::design::{self, Disableable, FeedbackTone};
use std::{collections::BTreeMap, os::windows::fs::MetadataExt, path::Path};
use windows_sys::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Operation {
    Copy,
    Pin,
    Reveal,
    Open,
}

#[derive(Default)]
struct Details {
    size: String,
    modified: Option<String>,
}

fn details(path: &Path) -> Option<Details> {
    let meta = content::metadata(path)?;
    let size = content::size_label(meta.len());
    let ticks = meta.last_write_time();
    let time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        if FileTimeToSystemTime(&time, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0
        {
            return Some(Details {
                size,
                modified: None,
            });
        }
    }
    let modified = format!(
        "修改于 {:04}-{:02}-{:02} {:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute
    );
    Some(Details {
        size,
        modified: Some(modified),
    })
}

pub(super) struct Pane {
    id: String,
    pub(super) selection: Selection,
    pub(super) preview: Entity<Preview>,
    queue: async_channel::Sender<Event>,
    focus: FocusHandle,
    pinned: bool,
    pin_pending: bool,
    feedback: BTreeMap<Operation, (FeedbackTone, &'static str)>,
    info: Details,
    ready: bool,
    launching: bool,
    copy: Option<Task<()>>,
    copied: bool,
    read_info: Option<Task<()>>,
}

impl Pane {
    pub(super) fn new(
        id: String,
        selection: Selection,
        queue: async_channel::Sender<Event>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let preview = cx.new(|cx| Preview::new(focus.clone(), cx));
        let mut image = None;
        cx.observe(&preview, move |pane, preview, cx| {
            // Rotating the current file replaces its pixels without calling show.
            let generation = preview.read(cx).image_generation();
            if image != generation {
                image = generation;
                pane.copy = None;
                pane.copied = false;
                pane.feedback.remove(&Operation::Copy);
            }
            cx.notify();
        })
        .detach();
        cx.observe_window_activation(w, |pane, w, _| {
            if pane.ready && !w.is_window_active() && !pane.pinned && pane.selection.close_on_blur {
                pane.dismiss();
            }
        })
        .detach();
        w.focus(&focus, cx);
        Self {
            id,
            selection,
            preview,
            queue,
            focus,
            pinned: false,
            pin_pending: false,
            feedback: BTreeMap::new(),
            info: Details::default(),
            ready: false,
            launching: false,
            copy: None,
            copied: false,
            read_info: None,
        }
    }
    pub(super) fn start(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.ready = true;
        if placement::foreground() != lesportal_ui::foreground_window_handle(w)
            && self.selection.close_on_blur
        {
            self.dismiss();
            return;
        }
        self.show(w, cx);
    }
    fn show(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.info = Details::default();
        // Pinning belongs to the window. The other actions target the old file.
        self.feedback.retain(|op, _| *op == Operation::Pin);
        let path = self.selection.path().to_path_buf();
        self.preview
            .update(cx, |preview, cx| preview.load(path.clone(), w, cx));
        let job = cx
            .background_executor()
            .spawn(async move { details(&path) });
        self.read_info = Some(cx.spawn(async move |this, cx| {
            if let Some(info) = job.await {
                let _ = this.update(cx, |pane, cx| {
                    pane.info = info;
                    cx.notify();
                });
            }
        }));
        cx.notify();
    }
    fn busy(&self) -> bool {
        !self.ready || self.launching
    }
    fn step(&mut self, delta: isize, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        if let Some(index) = self.selection.index.checked_add_signed(delta)
            && index < self.selection.files.len()
        {
            self.selection.index = index;
            if self.selection.auto_size && !self.selection.keep_size {
                let _ = self.queue.try_send(Event::Resize(
                    self.id.clone(),
                    self.selection.path().to_owned(),
                ));
            }
            w.focus(&self.focus, cx);
            self.show(w, cx);
        }
    }
    fn dismiss(&self) {
        let _ = self.queue.try_send(Event::Dismiss(self.id.clone()));
    }
    fn toggle_pin(&mut self, cx: &mut Context<Self>) {
        if self.busy() || self.pin_pending {
            return;
        }
        self.pin_pending = true;
        self.feedback.remove(&Operation::Pin);
        if self
            .queue
            .try_send(Event::Pin(self.id.clone(), !self.pinned))
            .is_err()
        {
            self.finish_pin(!self.pinned, false, cx);
        } else {
            cx.notify();
        }
    }
    pub(super) fn finish_pin(&mut self, pinned: bool, ok: bool, cx: &mut Context<Self>) {
        self.pin_pending = false;
        if ok {
            self.pinned = pinned;
            self.feedback.remove(&Operation::Pin);
        } else {
            let message = if pinned {
                "置顶失败，请重试"
            } else {
                "取消置顶失败，请重试"
            };
            self.feedback
                .insert(Operation::Pin, (FeedbackTone::Error, message));
        }
        cx.notify();
    }
    fn launch(&mut self, reveal: bool, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let path = self.selection.path().to_owned();
        if !reveal && !placement::can_open(&path) {
            self.feedback.insert(
                Operation::Open,
                (
                    FeedbackTone::Information,
                    "源码只读预览，可用 Ctrl+Enter 定位文件",
                ),
            );
            cx.notify();
            return;
        }
        self.launching = true;
        let action = if reveal {
            Operation::Reveal
        } else {
            Operation::Open
        };
        self.feedback.remove(&action);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let opened = std::thread::spawn(move || placement::launch(&path, reveal));
            let ok = cx
                .background_executor()
                .spawn(async move { opened.join().unwrap_or(false) })
                .await;
            let _ = this.update(cx, |pane, cx| {
                pane.launching = false;
                if !ok {
                    let message = if reveal {
                        "定位失败，请检查文件是否已移动或删除"
                    } else {
                        "打开失败，请检查文件和默认应用"
                    };
                    pane.feedback.insert(action, (FeedbackTone::Error, message));
                } else if !pane.pinned {
                    pane.dismiss();
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn copy_image(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let preview = self.preview.read(cx);
        let Some(generation) = preview.image_generation() else {
            return false;
        };
        if self.busy() || self.copy.is_some() {
            return true;
        }
        let Some((width, height, tiles)) = preview.image_tiles() else {
            return false;
        };
        let sequence = super::copy::sequence();
        let hwnd = lesportal_ui::foreground_window_handle(w);
        self.feedback.remove(&Operation::Copy);
        self.copied = false;
        let job = cx
            .background_executor()
            .spawn(async move { super::copy::bitmap(width, height, tiles) });
        self.copy = Some(cx.spawn(async move |this, cx| {
            let bitmap = job.await;
            let _ = this.update(cx, |pane, cx| {
                if pane.preview.read(cx).image_generation() != Some(generation) {
                    return;
                }
                pane.copied = bitmap.is_some_and(|bitmap| bitmap.publish(hwnd, sequence));
                if !pane.copied {
                    pane.feedback.insert(
                        Operation::Copy,
                        (
                            FeedbackTone::Error,
                            "复制图片失败，剪贴板可能已变化或被占用，请重试",
                        ),
                    );
                }
                pane.copy = None;
                cx.notify();
            });
        }));
        cx.notify();
        true
    }
    fn key(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let modifiers = &key.modifiers;
        if matches!(
            key.key.as_str(),
            "left" | "right" | "up" | "down" | "home" | "end"
        ) && self.preview.read(cx).timeline_focused(w, cx)
        {
            return;
        }
        let editing = self.preview.read(cx).editing(w, cx);
        if editing && !matches!(key.key.as_str(), "escape" | "enter") {
            return;
        }
        if !self.preview.update(cx, |view, cx| view.key(event, w, cx)) {
            if editing && key.key == "escape" {
                w.focus(&self.focus, cx);
                cx.stop_propagation();
                w.prevent_default();
                return;
            }
            if editing || modifiers.alt || modifiers.platform || modifiers.shift {
                return;
            }
            // Kit activates the focused button on key-up only if it saw the key-down.
            if !modifiers.control
                && matches!(key.key.as_str(), "enter" | "space" | " ")
                && !self.focus.is_focused(w)
                && !self.preview.read(cx).source_focused(w, cx)
            {
                return;
            }
            match key.key.as_str() {
                "enter" if !event.is_held => self.launch(modifiers.control, cx),
                "c" if modifiers.control && !event.is_held && self.copy_image(w, cx) => {}
                _ if modifiers.control => return,
                "escape" => self.dismiss(),
                "space" | " " => {
                    if !event.is_held {
                        self.dismiss()
                    }
                }
                "left" => self.step(-1, w, cx),
                "right" => self.step(1, w, cx),
                "f11" if !event.is_held => lesportal_ui::toggle_maximized(w),
                _ => return,
            }
        }
        cx.stop_propagation();
        w.prevent_default();
    }
}

impl Pane {
    fn navigation(&self, cx: &mut Context<Self>) -> Div {
        let index = self.selection.index;
        let count = self.selection.files.len();
        let busy = self.busy();
        design::inline_row()
            .flex_none()
            .gap(design::COMPACT_INSET)
            .child(
                toolbar::icon("back", IconName::ChevronLeft, "上一个文件", "上一个文件  ←")
                    .disabled(busy || index == 0)
                    .on_click(cx.listener(|p, _, w, cx| p.step(-1, w, cx))),
            )
            .child(design::hint(format!("{} / {count}", index + 1), cx))
            .child(
                toolbar::icon(
                    "next",
                    IconName::ChevronRight,
                    "下一个文件",
                    "下一个文件  →",
                )
                .disabled(busy || index + 1 == count)
                .on_click(cx.listener(|p, _, w, cx| p.step(1, w, cx))),
            )
    }

    fn file_actions(&self, cx: &mut Context<Self>) -> Div {
        let busy = self.busy();
        let (pin, name) = if self.pinned {
            (IconName::PinOff, "取消置顶")
        } else {
            (IconName::Pin, "置顶")
        };
        let pin = toolbar::icon("pin", pin, name, name);
        design::inline_row()
            .gap(design::COMPACT_INSET)
            .flex_none()
            .when(self.preview.read(cx).image_generation().is_some(), |bar| {
                let (glyph, label, tip) = if self.copy.is_some() {
                    (IconName::LoaderCircle, "正在复制图片", "正在复制图片…")
                } else if self.copied {
                    (
                        IconName::CopyCheck,
                        "图片已复制",
                        "图片已复制，点击重新复制  Ctrl+C",
                    )
                } else {
                    (
                        IconName::Copy,
                        "复制图片",
                        "复制当前方向的图片，动图复制首帧  Ctrl+C",
                    )
                };
                bar.child(
                    toolbar::icon("copy-frame", glyph, label, tip)
                        .disabled(busy || self.copy.is_some())
                        .on_click(cx.listener(|pane, _, w, cx| {
                            pane.copy_image(w, cx);
                        })),
                )
            })
            .child(
                design::filter_control(pin, self.pinned, cx)
                    .disabled(busy || self.pin_pending)
                    .on_click(cx.listener(|p, _, _, cx| p.toggle_pin(cx))),
            )
            .child(
                toolbar::icon(
                    "reveal",
                    IconName::FolderSearch,
                    "定位文件",
                    "在资源管理器中定位  Ctrl+Enter",
                )
                .disabled(busy)
                .on_click(cx.listener(|p, _, _, cx| p.launch(true, cx))),
            )
            .when(placement::can_open(self.selection.path()), |bar| {
                bar.child(
                    toolbar::icon(
                        "open",
                        IconName::ExternalLink,
                        "打开文件",
                        "用默认应用打开  Enter",
                    )
                    .disabled(busy)
                    .on_click(cx.listener(|p, _, _, cx| p.launch(false, cx))),
                )
            })
            .child(
                toolbar::icon(
                    "preview-close",
                    IconName::Close,
                    "关闭预览",
                    "关闭预览  Esc",
                )
                .on_click(cx.listener(|p, _, _, _| p.dismiss())),
            )
    }

    fn header(&self, w: &Window, cx: &mut Context<Self>) -> Div {
        let tools = self.preview.update(cx, |view, cx| view.toolbar(cx));
        let name = self
            .selection
            .path()
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let label = design::emphasized_auxiliary(div().w_full().min_w_0(), 1.)
            .truncate()
            .text_ellipsis_middle()
            .id("preview-filename")
            .child(name.clone())
            .tooltip(move |w, cx| design::tooltip(name.clone(), w, cx));
        let left = design::inline_row()
            .flex_1()
            .when(self.selection.files.len() > 1, |bar| {
                bar.child(self.navigation(cx))
            });
        let actions = self.file_actions(cx);
        // Native drag hit testing must never include a button or the jump field.
        let drag = |content: Div| {
            div()
                .flex_1()
                .min_w_0()
                .child(lesportal_ui::floating_header(content, w, cx))
        };
        let left = left.child(drag(div().min_w_0().child(label)));
        let header = design::compact_field()
            .flex_none()
            .px(design::COMPACT_PADDING);
        let row = design::inline_row().child(left);
        let header = match tools {
            None => header.child(row.child(actions)),
            Some(group) if w.viewport_size().width < px(760.) => {
                header.child(row.child(actions)).child(
                    design::inline_row()
                        .child(drag(div()))
                        .child(group.flex_none().justify_center())
                        .child(drag(div())),
                )
            }
            Some(group) => header.child(
                row.child(group.flex_none().justify_center()).child(
                    design::inline_row()
                        .flex_1()
                        .child(drag(div()))
                        .child(actions),
                ),
            ),
        };
        header.children(self.feedback.iter().map(|(&action, &(tone, message))| {
            design::feedback_row(tone, message, 1., cx)
                .justify_end()
                .child(
                    design::icon_button(("preview-dismiss-feedback", action as usize))
                        .icon(lesportal_ui::kit_icon(IconName::Close))
                        .accessibility_label(format!("关闭提示，{message}"))
                        .tooltip("关闭这条提示")
                        .tab_stop(true)
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.feedback.remove(&action);
                            cx.notify();
                        })),
                )
        }))
    }

    fn footer(&self, cx: &App) -> Div {
        let row = design::inline_row().flex_none().px(design::CARD_PADDING);
        let status = self.preview.read(cx).status();
        let info = design::metadata_caption(div().flex_none(), 1., false, cx)
            .id("preview-metadata")
            .child(self.info.size.clone())
            .when_some(self.info.modified.clone(), |size, modified| {
                size.tooltip(move |w, cx| design::tooltip(modified.clone(), w, cx))
            });
        row.child(
            design::metadata_caption(div().flex_1().min_w_0().truncate(), 1., true, cx)
                .id("preview-status")
                .child(status.clone())
                .when(!status.is_empty(), |label| {
                    label.tooltip(move |w, cx| design::tooltip(status.clone(), w, cx))
                }),
        )
        .child(info)
    }
}

impl Render for Pane {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        design::compact_page()
            .px_0()
            .py(design::COMPACT_INSET)
            .gap(design::COMPACT_INSET)
            .track_focus(&self.focus)
            .on_modifiers_changed(cx.listener(|this, _, _, cx| {
                this.preview.update(cx, |_, cx| cx.notify());
            }))
            .capture_key_down(cx.listener(Self::key))
            .child(self.header(w, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .child(self.preview.clone()),
            )
            .child(self.footer(cx))
    }
}
