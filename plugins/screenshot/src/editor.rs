mod overlay;
pub(crate) mod popup;
mod recording_tool;
mod toolbar;
use crate::{
    annotation::{self, COLORS, Mark, Tool},
    geometry::{Area, Pt},
    ipc::{Ticket, Ui},
    live, native, views,
};
use gpui_kit::{
    component::{
        ActiveTheme,
        button::Button,
        input::{InputEvent, InputState},
        slider::SliderState,
    },
    prelude::FluentBuilder,
    *,
};
use image::RgbaImage;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::Foundation::HWND;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Foreground {
    Preparing,
    Ready(u64),
    AwaitingConfirmation,
    Active,
}

pub struct Run {
    pub ticket: Ticket,
    pub views: RefCell<Vec<AnyWindowHandle>>,
    pub ended: Cell<bool>,
    dialog: RefCell<Option<Rc<native::SaveDialog>>>,
    foreground: Cell<Foreground>,
}
impl Run {
    fn input_ready(&self) -> bool {
        self.foreground.get() == Foreground::Active
            && !self.ended.get()
            && !self.ticket.cancelled.load(Ordering::Acquire)
    }

    fn announce_first_frame(self: &Rc<Self>, window: AnyWindowHandle, cx: &mut App) {
        let run = self.clone();
        let registered = window.update(cx, |_, w, _| {
            w.on_next_frame(move |w, _| {
                if run.ended.get() || run.ticket.cancelled.load(Ordering::Acquire) {
                    return;
                }
                let hwnd = native::hwnd(w) as usize as u64;
                run.foreground.set(Foreground::Ready(hwnd));
                let _ = run.ticket.events.send(crate::ipc::Event::ForegroundReady(
                    run.ticket.id.clone(),
                    hwnd,
                ));
            });
        });
        if registered.is_err() {
            self.finish(Err("无法建立置顶窗口".into()), cx);
        }
    }

    fn present(&self, expected: u64) {
        let Foreground::Ready(hwnd) = self.foreground.get() else {
            return;
        };
        let _guard = self
            .ticket
            .commit_gate
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if self.ended.get() || self.ticket.cancelled.load(Ordering::Acquire) {
            return;
        }
        self.foreground.set(Foreground::AwaitingConfirmation);
        let result = lesportal_ui::request_window_foreground(hwnd, expected);
        let _ = self
            .ticket
            .events
            .send(crate::ipc::Event::ForegroundAttempted(
                self.ticket.id.clone(),
                result,
            ));
    }

    pub fn clear(&self, cx: &mut App) {
        self.clear_then(cx, || {});
    }
    fn clear_then(&self, cx: &mut App, after: impl FnOnce() + 'static) {
        let windows = self.views.take();
        let close = move |cx: &mut App| {
            for win in windows {
                let _ = win.update(cx, |_, w, _| {
                    native::hide(native::hwnd(w));
                    w.remove_window();
                });
            }
            native::flush();
            after();
        };
        let dialog = self.dialog.borrow().clone();
        if let Some(dialog) = dialog {
            dialog.dismiss();
            cx.spawn(async move |cx| {
                dialog.wait().await;
                cx.update(close);
            })
            .detach();
        } else {
            cx.defer(close);
        }
    }
    pub fn finish(&self, r: Result<Option<(&'static str, u32, u32)>, String>, cx: &mut App) {
        if !self.ended.replace(true) {
            if matches!(&r, Ok(None)) {
                self.ticket.cancel();
            }
            let ticket = self.ticket.clone();
            self.clear_then(cx, move || ticket.done(r));
        }
    }
    pub fn complete(&self, name: &'static str, a: Area, cx: &mut App) {
        self.finish(Ok(Some((name, a.w as u32, a.h as u32))), cx);
    }

    pub fn dismiss_recording_error(&self, stage: &'static str, cx: &mut App) {
        if !self.ended.replace(true) {
            let ticket = self.ticket.clone();
            self.clear_then(cx, move || ticket.dismiss_recording_error(stage));
        }
    }

    pub fn owns_window(&self, owner: AnyWindowHandle) -> bool {
        !self.ended.get()
            && !self.ticket.cancelled.load(Ordering::Acquire)
            && self.views.borrow().contains(&owner)
    }

    // A preview may finish opening after the capture has been cancelled.
    pub fn attach_result(&self, window: AnyWindowHandle, cx: &mut App) {
        if self.ended.get() || self.ticket.cancelled.load(Ordering::Acquire) {
            let _ = window.update(cx, |_, w, _| w.remove_window());
            self.finish(Ok(None), cx);
            return;
        }
        if !self.views.borrow().is_empty() {
            self.clear(cx);
        }
        self.views.borrow_mut().push(window);
    }

    pub fn choose_path(
        self: &Rc<Self>,
        w: &Window,
        format: native::SaveFormat,
        cx: &App,
    ) -> Task<Result<Option<std::path::PathBuf>, String>> {
        let run = self.clone();
        let owner = w.window_handle();
        let hwnd = native::hwnd(w);
        cx.spawn(async move |_| {
            if !run.owns_window(owner) || run.dialog.borrow().is_some() {
                return Ok(None);
            }
            run.ticket.diagnostic("info", "SAVE_DIALOG_OPEN");
            let choice = match native::open_save_dialog(hwnd, format, run.ticket.cancelled.clone())
            {
                Ok((dialog, result)) => {
                    *run.dialog.borrow_mut() = Some(Rc::new(dialog));
                    let picked = result
                        .recv()
                        .await
                        .unwrap_or_else(|_| Err("文件对话框已退出".into()));
                    run.dialog.borrow_mut().take();
                    picked
                }
                Err(e) => Err(e),
            };
            if !run.owns_window(owner) {
                return Ok(None);
            }
            choice.map_err(|reason| {
                run.ticket.error("SAVE_DIALOG_FAILED", &reason);
                match reason.as_str() {
                    "录屏文件请使用 .mp4 扩展名"
                    | "长截图请使用 .png 扩展名"
                    | "图片请使用 .png、.jpg 或 .jpeg 扩展名" => reason,
                    _ => "无法打开保存窗口，请重试".into(),
                }
            })
        })
    }

    pub fn copy_image(
        self: &Rc<Self>,
        w: &Window,
        pixels: impl FnOnce() -> Result<Arc<RgbaImage>, String> + Send + 'static,
        cx: &App,
        on_copied: impl FnOnce(&Run, &mut App) + 'static,
    ) -> Task<Result<(), String>> {
        let run = self.clone();
        let owner = w.window_handle();
        let hwnd = native::hwnd(w);
        let ticket = self.ticket.clone();
        let expected = native::ClipboardImage::sequence();
        let prepared = cx.background_executor().spawn(async move {
            views::check_cancelled(&ticket.cancelled)?;
            let image = pixels()?;
            native::ClipboardImage::prepare(&image, &ticket)
        });
        cx.spawn(async move |cx| {
            let data = prepared.await.map_err(|error| {
                if run.owns_window(owner) {
                    run.ticket.error("CLIPBOARD_IMAGE_PREPARE_FAILED", &error);
                }
                "无法准备图片，请重试或另存".to_owned()
            })?;
            data.publish(hwnd, &run.ticket, expected, cx, || run.owns_window(owner))
                .await?;
            // Record the successful copy before another input event can dismiss the view.
            cx.update(|cx| on_copied(&run, cx));
            Ok(())
        })
    }

    pub fn save_image(
        self: &Rc<Self>,
        w: &Window,
        format: native::SaveFormat,
        area: Area,
        cx: &App,
        pixels: impl FnOnce() -> Result<Arc<RgbaImage>, String> + Send + 'static,
    ) -> Task<Result<(), String>> {
        let choice = self.choose_path(w, format, cx);
        let run = self.clone();
        let owner = w.window_handle();
        let worker = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            let Some(path) = choice.await? else {
                return Ok(());
            };
            if !run.owns_window(owner) {
                return Ok(());
            }
            let cancelled = run.ticket.cancelled.clone();
            let prepared = worker
                .spawn(async move {
                    views::check_cancelled(&cancelled)?;
                    let image = pixels()?;
                    views::check_cancelled(&cancelled)?;
                    native::prepare_image(&image, &path)
                })
                .await;
            if !run.owns_window(owner) {
                return Ok(());
            }
            let result = prepared.and_then(|(tmp, destination)| {
                cx.update(|cx| {
                    run.ticket.commit_if_active(|| {
                        tmp.persist(destination).map_err(|e| e.to_string())?;
                        let outcome = if format == native::SaveFormat::LongPng {
                            "long-saved"
                        } else {
                            "saved"
                        };
                        run.complete(outcome, area, cx);
                        Ok(())
                    })
                })
            });
            if let Err(e) = &result
                && run.owns_window(owner)
            {
                run.ticket.error("IMAGE_SAVE_FAILED", e);
                return Err("保存失败，请检查保存位置后重试".into());
            }
            result
        })
    }
}

fn crop(img: &RgbaImage, r: Area, b: Area) -> RgbaImage {
    use image::{GenericImage as _, GenericImageView as _};
    let view = image::imageops::crop_imm(
        img,
        (r.x - b.x) as u32,
        (r.y - b.y) as u32,
        r.w as u32,
        r.h as u32,
    );
    // Preserve crop_imm's clipped bounds and the source color space. For an
    // RGBA view, copy_from can transfer a row at a time instead of pixels.
    let mut output = img.buffer_with_dimensions(view.width(), view.height());
    if output.copy_from(&*view, 0, 0).is_err() {
        return view.to_image();
    }
    output
}

fn selected_frame(frame: Arc<RgbaImage>, selected: Area, desktop: Area) -> Arc<RgbaImage> {
    if selected == desktop {
        frame
    } else {
        Arc::new(crop(&frame, selected, desktop))
    }
}

fn selection_image(
    frame: Arc<RgbaImage>,
    selected: Area,
    desktop: Area,
    marks: &[Mark],
) -> Result<Arc<RgbaImage>, String> {
    let base = selected_frame(frame, selected, desktop);
    if marks.is_empty() {
        Ok(base)
    } else {
        let origin = Pt::new(selected.x, selected.y).relative(desktop);
        annotation::render_at(&base, marks, None, origin).map(Arc::new)
    }
}

const MIN_SELECTION: i32 = 3;

#[derive(Clone, Copy)]
enum Gesture {
    New { start: Pt, previous: Option<Area> },
    Move(Pt, Area),
    Resize(i32, i32, Area, Pt),
    Draw,
}
struct AnnotationPreview {
    revision: u64,
    patch: Option<(Area, RgbaImage)>,
}
struct InlineText {
    editor: Entity<InputState>,
    monitor: Area,
    mark: Mark,
}
struct PendingRecognition {
    progress: &'static str,
    cancel: Arc<AtomicBool>,
}
impl Drop for PendingRecognition {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
struct Model {
    run: Rc<Run>,
    bounds: Area,
    frame: Arc<RgbaImage>,
    monitors: Vec<Area>,
    recording_displays: Vec<crate::media::RecordingDisplay>,
    overlays: Vec<HWND>,
    hover_checked: Option<Instant>,
    pointer: Pt,
    selected: Option<Area>,
    hover: Option<Area>,
    gesture: Option<Gesture>,
    tool: Tool,
    last_shape: Tool,
    palette_open: bool,
    // All marks use frozen frame pixels. Moving the crop changes only the render
    // origin, including for marks outside the crop or waiting in the redo stack.
    marks: Vec<Mark>,
    redo: Vec<Mark>,
    draft: Option<Mark>,
    thickness: f32,
    typing: Option<InlineText>,
    mosaic_updated: Option<Instant>,
    color: usize,
    notice: String,
    color_copy_failed: bool,
    revision: u64,
    preview: Option<AnnotationPreview>,
    busy: bool,
    recognizing: Option<Rc<PendingRecognition>>,
    preview_error: Option<String>,
    drawing_engine: Option<Arc<annotation::Engine>>,
}
impl Model {
    fn toolbar_screen(&self, selection: Area) -> Option<Area> {
        let corner = Pt::new(selection.right() - 1, selection.bottom() - 1);
        // A staggered multi-monitor desktop can have a gap at the selection corner.
        self.monitors.iter().copied().min_by_key(|screen| {
            let p = screen.clamp(corner);
            let dx = i64::from(p.x) - i64::from(corner.x);
            let dy = i64::from(p.y) - i64::from(corner.y);
            (selection.intersect(*screen).is_none(), dx * dx + dy * dy)
        })
    }
    fn valid_selection(&self, rect: Area) -> bool {
        rect.w >= MIN_SELECTION
            && rect.h >= MIN_SELECTION
            && rect.intersect(self.bounds) == Some(rect)
            && self
                .monitors
                .iter()
                .any(|screen| rect.intersect(*screen).is_some())
    }
    fn target(&self, p: Pt) -> Option<Area> {
        native::window_at(p, &self.overlays)
            .and_then(|r| r.intersect(self.bounds))
            .or_else(|| self.monitors.iter().copied().find(|r| r.has(p)))
    }
    fn shows_loupe(&self) -> bool {
        self.selected.is_none() || matches!(self.gesture, Some(Gesture::New { .. }))
    }
    fn handle_at(&self, p: Pt, scale: f32) -> Option<(i32, i32)> {
        let reach = (6. * scale).round() as i32;
        self.selected?
            .handles()
            .into_iter()
            .find(|(h, _, _)| (h.x - p.x).abs() <= reach && (h.y - p.y).abs() <= reach)
            .map(|(_, x, y)| (x, y))
    }
    fn commit_text(&mut self, cx: &App) {
        if let Some(mut typing) = self.typing.take() {
            typing.mark.text = typing.editor.read(cx).value().to_string();
            if typing.mark.keep() {
                self.marks.push(typing.mark);
                self.redo.clear();
                self.revision += 1;
            }
        }
    }
    fn discard_draft(&mut self) {
        if self.draft.take().is_some() {
            self.gesture = None;
            self.revision += 1;
            native::release_mouse();
        }
    }
    fn annotation_preview(&mut self, screen: Area) -> Option<(Area, RgbaImage)> {
        if matches!(self.gesture, Some(Gesture::New { .. })) {
            self.preview = None;
            return None;
        }
        if self
            .preview
            .as_ref()
            .is_none_or(|p| p.revision != self.revision)
        {
            self.preview = None;
            let patch = self.selected.and_then(|r| {
                let local = annotation::paint_bounds(
                    &self.marks,
                    self.draft.as_ref(),
                    Area::new(r.x - self.bounds.x, r.y - self.bounds.y, r.w, r.h),
                )?;
                let bounds = Area::new(
                    self.bounds.x + local.x,
                    self.bounds.y + local.y,
                    local.w,
                    local.h,
                );
                let base = crop(&self.frame, bounds, self.bounds);
                let pixels = match self.render_patch(&base, Pt::new(local.x, local.y)) {
                    Ok(pixels) => {
                        self.preview_error = None;
                        pixels
                    }
                    Err(e) => {
                        if self.preview_error.as_ref() != Some(&e) {
                            self.run.ticket.error("ANNOTATION_PREVIEW_FAILED", &e);
                            self.notice = "无法预览标注，请撤销后重试".into();
                            self.preview_error = Some(e);
                        }
                        return None;
                    }
                };
                Some((bounds, pixels))
            });
            self.preview = Some(AnnotationPreview {
                revision: self.revision,
                patch,
            });
        }
        let preview = self.preview.as_mut()?;
        let (bounds, pixels) = preview.patch.as_ref()?;
        let clip = bounds.intersect(screen)?;
        // Each overlay retains its own texture until the revision changes.
        // Hand the buffer to the sole viewer only if it needs the entire patch.
        if clip == *bounds
            && self
                .monitors
                .iter()
                .filter(|monitor| bounds.intersect(**monitor).is_some())
                .count()
                == 1
        {
            return preview.patch.take();
        }
        Some((clip, crop(pixels, clip, *bounds)))
    }
    fn render_patch(&mut self, base: &RgbaImage, origin: Pt) -> Result<RgbaImage, String> {
        if self.drawing_engine.is_none() {
            self.drawing_engine = Some(annotation::engine()?);
        }
        annotation::render_at(base, &self.marks, self.draft.as_ref(), origin)
    }
    fn down(&mut self, p: Pt, scale: f32) {
        if self.busy {
            return;
        }
        self.pointer = p;
        self.notice.clear();
        self.color_copy_failed = false;
        self.recognizing = None;
        if let Some(r) = self.selected {
            if self.tool == Tool::Select {
                if let Some((x, y)) = self.handle_at(p, scale) {
                    self.gesture = Some(Gesture::Resize(x, y, r, p));
                    return;
                }
                if r.has(p) {
                    self.gesture = Some(Gesture::Move(p, r));
                    return;
                }
            } else if r.has(p) {
                let pt = p.relative(self.bounds);
                let mut mark = Mark::new(self.tool, pt, COLORS[self.color], self.thickness);
                if self.tool == Tool::Badge {
                    let badges = self.marks.iter().filter(|m| m.tool == Tool::Badge).count();
                    mark.text = (badges + 1).to_string();
                    self.marks.push(mark);
                    self.redo.clear();
                    self.revision += 1;
                    return;
                }
                self.draft = Some(mark);
                self.mosaic_updated = None;
                self.gesture = Some(Gesture::Draw);
                self.revision += 1;
                return;
            }
        }
        if self.tool != Tool::Select {
            return;
        }
        let p = self.bounds.clamp(p);
        self.hover = self.target(p);
        self.gesture = Some(Gesture::New {
            start: p,
            previous: self.selected.take(),
        });
        self.tool = Tool::Select;
        self.revision += 1;
    }
    fn motion(&mut self, p: Pt) {
        if self.busy {
            return;
        }
        self.pointer = self.bounds.clamp(p);
        let p = Pt::new(
            p.x.clamp(self.bounds.x, self.bounds.right()),
            p.y.clamp(self.bounds.y, self.bounds.bottom()),
        );
        match self.gesture {
            Some(Gesture::New { start, .. }) => {
                let rect = Area::from_edges(start, p);
                // Once the pointer leaves click tolerance on either axis, even a
                // thin drag or a return to the origin must never snap to the window.
                if rect.w >= MIN_SELECTION || rect.h >= MIN_SELECTION {
                    self.hover = None;
                }
                self.selected = Some(rect);
            }
            Some(Gesture::Move(a, r)) => {
                self.selected = Some(r.moved(p.x - a.x, p.y - a.y, self.bounds));
                self.revision += 1;
            }
            Some(Gesture::Resize(hx, hy, r, anchor)) => {
                let x = if hx > 0 { r.right() } else { r.x };
                let y = if hy > 0 { r.bottom() } else { r.y };
                let edge = Pt::new(
                    (x + p.x - anchor.x).clamp(self.bounds.x, self.bounds.right()),
                    (y + p.y - anchor.y).clamp(self.bounds.y, self.bounds.bottom()),
                );
                self.selected = Some(r.resize(edge, hx, hy));
                self.revision += 1;
            }
            Some(Gesture::Draw) => {
                if let (Some(r), Some(mark)) = (self.selected, &mut self.draft) {
                    let q = if mark.tool == Tool::Mosaic {
                        r.clamp(p)
                    } else {
                        p
                    }
                    .relative(self.bounds);
                    if matches!(mark.tool, Tool::Text | Tool::Badge)
                        || mark.points.last() == Some(&q)
                    {
                        return;
                    }
                    if mark.tool == Tool::Pen {
                        let last = *mark.points.last().unwrap();
                        if (last.x - q.x).abs() + (last.y - q.y).abs() < 2 {
                            return;
                        }
                        mark.points.push(q);
                    } else {
                        *mark.points.last_mut().unwrap() = q;
                    }
                    if mark.tool == Tool::Mosaic
                        && self
                            .mosaic_updated
                            .is_none_or(|t| t.elapsed() >= Duration::from_millis(40))
                    {
                        mark.update_mosaic(&self.frame, self.bounds, self.bounds);
                        self.mosaic_updated = Some(Instant::now());
                    }
                    self.revision += 1;
                }
            }
            None if self.selected.is_none()
                && self
                    .hover_checked
                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(12)) =>
            {
                self.hover = self.target(p);
                self.hover_checked = Some(Instant::now());
            }
            _ => {}
        }
    }
    fn up(&mut self, p: Pt) {
        self.motion(p);
        if let Some(gesture) = self.gesture.take() {
            if let Gesture::New { previous, .. } = gesture {
                self.selected = self
                    .selected
                    .filter(|r| self.valid_selection(*r))
                    .or_else(|| self.hover.filter(|r| self.valid_selection(*r)))
                    .or(previous);
                if self.selected != previous {
                    self.marks.clear();
                    self.redo.clear();
                }
                if self.selected.is_some() {
                    self.hover = None;
                    self.color_copy_failed = false;
                }
            } else if let Gesture::Move(_, original) | Gesture::Resize(_, _, original, _) = gesture
                && self.selected.is_none_or(|r| !self.valid_selection(r))
            {
                self.selected = Some(original);
            }
            if let Some(mut mark) = self.draft.take().filter(Mark::keep) {
                if mark.tool == Tool::Mosaic {
                    mark.update_mosaic(&self.frame, self.bounds, self.bounds);
                }
                self.marks.push(mark);
                self.redo.clear();
            }
            self.revision += 1;
        }
    }
    fn cancel_selection_drag(&mut self) {
        self.selected = match self.gesture {
            Some(Gesture::New { previous, .. }) => previous,
            Some(Gesture::Move(_, rect) | Gesture::Resize(_, _, rect, _)) => Some(rect),
            _ => return,
        };
        self.gesture = None;
        self.hover = None;
        self.revision += 1;
        native::release_mouse();
    }
    fn undo(&mut self, redo: bool) {
        if self.draft.is_some() {
            self.discard_draft();
            return;
        }
        if redo {
            if let Some(m) = self.redo.pop() {
                self.marks.push(m)
            }
        } else if let Some(m) = self.marks.pop() {
            self.redo.push(m)
        }
        self.revision += 1;
    }
}
struct Overlay {
    model: Rc<RefCell<Model>>,
    monitor: Area,
    bg: Arc<RenderImage>,
    paint: Option<(u64, Area, Arc<RenderImage>)>,
    focus: FocusHandle,
    weight: Entity<SliderState>,
    input: Entity<InputState>,
    loupe: Option<(Pt, Arc<RenderImage>)>,
}
impl Overlay {
    fn cmd(&mut self, id: &'static str, w: &mut Window, cx: &mut Context<Self>) {
        let m = &mut *self.model.borrow_mut();
        if (m.busy && id != "取消")
            || m.run.ended.get()
            || m.run.ticket.cancelled.load(Ordering::Acquire)
        {
            return;
        }
        if id == "取消" {
            m.run.finish(Ok(None), cx);
            return;
        }
        // The preview includes the draft, but delivery only includes committed marks.
        // Keep the gesture intact until mouse-up, then require a new command.
        if m.gesture.is_some() || m.draft.is_some() {
            return;
        }
        m.commit_text(cx);
        let Some(r) = m.selected else { return };
        if !matches!(id, "文字识别" | "二维码" | "撤销" | "重做") {
            m.recognizing = None;
        }
        let run = m.run.clone();
        if !matches!(id, "撤销" | "重做")
            && (!m.valid_selection(r)
                || !native::monitors()
                    .iter()
                    .any(|screen| r.intersect(*screen).is_some()))
        {
            m.recognizing = None;
            run.ticket.diagnostic("error", "SELECTION_OFF_SCREEN");
            m.notice = "选区不在可用屏幕内，请重新框选".into();
            cx.refresh_windows();
            return;
        }
        let result = (|| -> Result<(), String> {
            match id {
                "确认" | "另存" | "钉图" => {
                    let owner = w.window_handle();
                    let frame = m.frame.clone();
                    let bounds = m.bounds;
                    let marks = m.marks.clone();
                    let task = if id == "钉图" {
                        m.palette_open = false;
                        let source = move || {
                            if marks.is_empty() {
                                // Tile directly from the frozen frame, including across monitors.
                                Ok((frame, Pt::new(r.x, r.y).relative(bounds)))
                            } else {
                                let image = selection_image(frame, r, bounds, &marks)?;
                                Ok((image, Pt::default()))
                            }
                        };
                        views::pin(source, r, run.clone(), owner, cx)
                    } else {
                        let pixels = move || selection_image(frame, r, bounds, &marks);
                        if id == "确认" {
                            run.copy_image(w, pixels, cx, move |run, cx| {
                                run.complete("copied", r, cx)
                            })
                        } else {
                            run.save_image(w, native::SaveFormat::Image, r, cx, pixels)
                        }
                    };
                    m.busy = true;
                    let model = Rc::downgrade(&self.model);
                    cx.spawn(async move |_, cx| {
                        let result = task.await;
                        if !run.owns_window(owner) {
                            return;
                        }
                        cx.update(|cx| {
                            let Some(model) = model.upgrade() else { return };
                            let mut m = model.borrow_mut();
                            m.busy = false;
                            if let Err(e) = result {
                                m.notice = match id {
                                    "钉图" => {
                                        run.ticket.error("PIN_FAILED", &e);
                                        "钉图失败，请重试".into()
                                    }
                                    "确认" => {
                                        run.ticket.error("IMAGE_COPY_FAILED", &e);
                                        e
                                    }
                                    _ => e,
                                };
                            }
                            cx.refresh_windows();
                        });
                    })
                    .detach();
                }
                "撤销" | "重做" => m.undo(id == "重做"),
                "文字识别" | "二维码" => {
                    if m.recognizing.is_some() {
                        return Ok(());
                    }
                    let cancel = run.ticket.recognition_cancel_flag();
                    let progress = if id == "二维码" {
                        "正在识别二维码…"
                    } else {
                        "正在识别文字…"
                    };
                    let active = Rc::new(PendingRecognition {
                        progress,
                        cancel: cancel.clone(),
                    });
                    // Only the model keeps this operation alive. Replacing it signals
                    // cancellation even if the background result is still pending.
                    let pending = Rc::downgrade(&active);
                    m.recognizing = Some(active);
                    let owner = w.window_handle();
                    m.notice.clear();
                    let frame = m.frame.clone();
                    let bounds = m.bounds;
                    let shared = Rc::downgrade(&self.model);
                    let task = cx.background_executor().spawn(async move {
                        if cancel.load(Ordering::Acquire) {
                            return Ok(None);
                        }
                        let raw = selected_frame(frame, r, bounds);
                        views::recognize(raw, id, &cancel)
                    });
                    cx.spawn(async move |_, cx| {
                        let result = task.await;
                        let (Some(shared), Some(recognition)) =
                            (shared.upgrade(), pending.upgrade())
                        else {
                            return;
                        };
                        if !run.owns_window(owner) {
                            return;
                        }
                        {
                            let mut m = shared.borrow_mut();
                            if !m
                                .recognizing
                                .as_ref()
                                .is_some_and(|active| Rc::ptr_eq(active, &recognition))
                            {
                                return;
                            }
                            if m.selected != Some(r) || m.gesture.is_some() || m.typing.is_some() {
                                m.recognizing = None;
                                drop(m);
                                cx.update(|cx| cx.refresh_windows());
                                return;
                            }
                            m.busy = true;
                        }
                        let result = match result {
                            Ok(Some(data)) => views::recognition(data, r, run.ticket.clone(), cx)
                                .await
                                .map(Some),
                            Ok(None) => Ok(None),
                            Err(e) => Err(e),
                        };
                        cx.update(|cx| {
                            if !run.owns_window(owner) {
                                if let Ok(Some(handle)) = result {
                                    let _ = handle.update(cx, |_, w, _| w.remove_window());
                                }
                                return;
                            }
                            {
                                let mut m = shared.borrow_mut();
                                m.recognizing = None;
                                m.busy = false;
                            }
                            match result {
                                Ok(Some(handle)) => {
                                    let committed = run.ticket.commit_if_active(|| {
                                        run.complete(
                                            if id == "二维码" { "qr" } else { "ocr" },
                                            r,
                                            cx,
                                        );
                                        Ok(())
                                    });
                                    if committed.is_err() {
                                        let _ = handle.update(cx, |_, w, _| w.remove_window());
                                        run.finish(Ok(None), cx);
                                    }
                                }
                                Ok(None) => {
                                    shared.borrow_mut().notice =
                                        "未识别到二维码，可调整选区后重试".into()
                                }
                                Err(why) => {
                                    run.ticket.error("RECOGNITION_FAILED", &why);
                                    shared.borrow_mut().notice = "识别失败，请重试".into();
                                }
                            }
                            cx.refresh_windows();
                        });
                    })
                    .detach();
                }
                "长截图" => {
                    if r.w < 32 || r.h < 64 {
                        return Err("长截图请选取至少 32 × 64 像素的区域".into());
                    }
                    m.start_live(r, None, cx);
                }
                "录屏" => {
                    if r.w < 8 || r.h < 8 {
                        return Err("录屏请选取至少 8 × 8 像素的区域".into());
                    }
                    self.recording_command(m, r, w, cx);
                }
                _ => {}
            }
            Ok(())
        })();
        if let Err(e) = result {
            if !m.run.ticket.cancelled.load(Ordering::Acquire) {
                m.run.ticket.error("EDITOR_ACTION_FAILED", &e);
            }
            m.notice = match id {
                "长截图" | "录屏" => e,
                _ => "无法生成截图，请检查选区和标注".into(),
            };
        }
        cx.refresh_windows();
    }
    fn key(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        let key = k.key.as_str();
        // One press can change focus, the active tool or the overlay itself.
        if key == "escape" && event.is_held {
            cx.stop_propagation();
            return;
        }
        if !self.model.borrow().run.input_ready() {
            if key == "escape" {
                self.model.borrow().run.finish(Ok(None), cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.model.borrow().typing.is_some() && self.input.read(cx).has_selection_focus(w, cx) {
            if key == "escape" && !self.input.read(cx).is_composing() {
                self.model.borrow_mut().typing = None;
                w.focus(&self.focus, cx);
                cx.stop_propagation();
                cx.refresh_windows();
            }
            // The Kit editor owns IME composition and emits PressEnter once the text is accepted.
            return;
        }
        if key == "escape" {
            let mut model = self.model.borrow_mut();
            if model.typing.take().is_some() {
                w.focus(&self.focus, cx);
                cx.refresh_windows();
            } else if model.draft.is_some() {
                model.discard_draft();
                cx.refresh_windows();
            } else if model.gesture.is_some() {
                model.cancel_selection_drag();
                cx.refresh_windows();
            } else if model.palette_open {
                model.palette_open = false;
                cx.refresh_windows();
            } else if !model.busy && model.tool != Tool::Select {
                model.tool = Tool::Select;
                model.palette_open = false;
                cx.refresh_windows();
            } else {
                model.run.finish(Ok(None), cx);
            }
            cx.stop_propagation();
            return;
        }
        if key == "enter" {
            cx.stop_propagation();
            if !event.is_held {
                self.cmd("确认", w, cx);
            }
            return;
        }
        let mut m = self.model.borrow_mut();
        if m.busy {
            return;
        }
        if k.modifiers.control {
            match key {
                "z" | "y" | "c" if event.is_held => {
                    cx.stop_propagation();
                    return;
                }
                "z" if m.tool != Tool::Select => {
                    m.undo(k.modifiers.shift);
                }
                "y" if m.tool != Tool::Select => m.undo(true),
                "c" if m.shows_loupe()
                    && !k.modifiers.shift
                    && !k.modifiers.alt
                    && !k.modifiers.platform =>
                {
                    let p = m.bounds.clamp(m.pointer).relative(m.bounds);
                    let c = m.frame.get_pixel(p.x as u32, p.y as u32);
                    let color = format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
                    if let Err(e) = m
                        .run
                        .ticket
                        .commit_if_active(|| native::copy_text(w, &color))
                    {
                        if !m.run.ticket.cancelled.load(Ordering::Acquire) {
                            m.run.ticket.error("COLOR_COPY_FAILED", &e);
                            m.color_copy_failed = true;
                        }
                    } else {
                        m.color_copy_failed = false;
                    }
                }
                _ => return,
            }
        } else if let Some(r) = m.selected
            && m.tool == Tool::Select
            && m.gesture.is_none()
        {
            let step: i32 = 1;
            let (dx, dy) = match key {
                "left" => (-step, 0),
                "right" => (step, 0),
                "up" => (0, -step),
                "down" => (0, step),
                _ => return,
            };
            let next = if k.modifiers.shift {
                Area::new(
                    r.x + dx.min(0),
                    r.y + dy.min(0),
                    r.w + dx.abs(),
                    r.h + dy.abs(),
                )
                .intersect(m.bounds)
            } else {
                Some(r.moved(dx, dy, m.bounds))
            };
            if let Some(next) = next
                && next != r
                && m.valid_selection(next)
            {
                m.selected = Some(next);
                m.recognizing = None;
                m.revision += 1;
            }
        }
        cx.stop_propagation();
        cx.refresh_windows();
    }
}
async fn start(run: Rc<Run>, cx: &mut AsyncApp) -> Result<(), String> {
    if run.ticket.cancelled.load(Ordering::Acquire) {
        // The IPC worker queues cancellation or the precise foreground failure after Start.
        return Ok(());
    }
    let monitors = native::monitors();
    let bounds = monitors
        .iter()
        .copied()
        .reduce(Area::union)
        .ok_or("没有可用显示器")?;
    let recording_displays = if run.ticket.phase >= 4 {
        monitors
            .iter()
            .copied()
            .filter_map(crate::media::RecordingDisplay::snapshot)
            .collect()
    } else {
        Vec::new()
    };
    if run.ticket.cancelled.load(Ordering::Acquire) {
        return Ok(());
    }
    let frame = native::capture(bounds)?;
    if run.ticket.cancelled.load(Ordering::Acquire) {
        return Ok(());
    }
    let p = native::cursor();
    let current = monitors
        .iter()
        .copied()
        .find(|r| r.has(p))
        .unwrap_or(monitors[0]);
    let model = Rc::new(RefCell::new(Model {
        run: run.clone(),
        bounds,
        frame: Arc::new(frame),
        monitors: monitors.clone(),
        recording_displays,
        overlays: Vec::new(),
        hover_checked: None,
        pointer: p,
        selected: None,
        hover: None,
        gesture: None,
        tool: Tool::Select,
        last_shape: Tool::Rect,
        palette_open: false,
        marks: vec![],
        redo: vec![],
        draft: None,
        color: 0,
        thickness: 4.,
        typing: None,
        mosaic_updated: None,
        notice: String::new(),
        color_copy_failed: false,
        revision: 0,
        preview: None,
        busy: false,
        recognizing: None,
        preview_error: None,
        drawing_engine: None,
    }));
    model.borrow_mut().motion(p);
    let weight = cx.new(|_| {
        SliderState::new()
            .min(2.)
            .max(10.)
            .step(0.)
            .default_value(4.)
    });
    let mut popups = Vec::new();
    for monitor in monitors {
        if run.ticket.cancelled.load(Ordering::Acquire) {
            return Ok(());
        }
        let m = model.clone();
        let weight = weight.clone();
        let bg =
            lesportal_ui::design::capture_texture(crop(&model.borrow().frame, monitor, bounds));
        let options = popup::options(monitor);
        let close = run.clone();
        let build = move |w: &mut Window, cx: &mut App| {
            let focus = cx.focus_handle();
            let input = cx.new(|c| InputState::new(w, c));
            w.on_window_should_close(cx, move |_, cx| {
                close.finish(Ok(None), cx);
                false
            });
            w.focus(&focus, cx);
            cx.new(|c| {
                c.subscribe_in(
                    &input,
                    w,
                    |v: &mut Overlay, editor, event: &InputEvent, w, c| {
                        if v.model
                            .borrow()
                            .typing
                            .as_ref()
                            .is_some_and(|t| &t.editor == editor)
                        {
                            if matches!(event, InputEvent::PressEnter { .. }) {
                                v.model.borrow_mut().commit_text(c);
                                w.focus(&v.focus, c);
                            }
                            c.refresh_windows();
                        }
                    },
                )
                .detach();
                c.observe(&weight, |_, _, c| c.notify()).detach();
                Overlay {
                    model: m,
                    monitor,
                    bg,
                    paint: None,
                    focus,
                    weight,
                    input,
                    loupe: None,
                }
            })
        };
        let (handle, _) = cx
            .update(|cx| gpui_kit::open_window(options, cx, build))
            .await
            .map_err(|e| e.to_string())?;
        if run.ended.get() {
            let _ = handle.update(cx, |_, w, _| w.remove_window());
            return Ok(());
        }
        run.views.borrow_mut().push(handle);
        let hwnd = handle
            .update(cx, |_, w, _| native::hwnd(w))
            .map_err(|e| e.to_string())?;
        model.borrow_mut().overlays.push(hwnd);
        popups.push((handle, hwnd, monitor));
    }
    // Register every exclusion first. Reveal the pointer's monitor last and
    // keep the command loop available for cancellation throughout staging.
    popups.sort_by_key(|(_, _, screen)| *screen == current);
    let &(primary, hwnd, _) = popups.last().ok_or("没有可用显示器")?;
    cx.spawn(async move |cx| {
        let activate = (!run.ticket.foreground_handoff).then_some(hwnd);
        if let Err(e) = popup::reveal(&run, &popups, activate, cx).await {
            if !run.ended.get() && !run.ticket.cancelled.load(Ordering::Acquire) {
                cx.update(|cx| run.finish(Err(e), cx));
            }
            return;
        }
        if run.owns_window(primary) && run.ticket.foreground_handoff {
            cx.update(|cx| run.announce_first_frame(primary, cx));
        }
        cx.update(|cx| cx.refresh_windows());
    })
    .detach();
    Ok(())
}
pub fn serve(rx: async_channel::Receiver<Ui>) {
    let Ok(first) = rx.recv_blocking() else {
        return;
    };
    gpui_kit::application()
        .with_assets(crate::toolbar_icons::ScreenshotAssets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_kit::component::set_locale("zh-CN");
            let appearance = std::env::var_os("LESPORTAL_APPEARANCE_FILE").map(Into::into);
            lesportal_ui::when_appearance_ready(appearance, cx, move |cx| {
                cx.spawn(async move |cx| {
                    let mut cmd = Some(first);
                    let mut current: Option<Rc<Run>> = None;
                    while let Some(msg) = cmd.take() {
                        match msg {
                            Ui::Start(ticket) => {
                                let run = Rc::new(Run {
                                    foreground: Cell::new(if ticket.foreground_handoff {
                                        Foreground::Preparing
                                    } else {
                                        Foreground::Active
                                    }),
                                    ticket,
                                    views: Default::default(),
                                    ended: Cell::new(false),
                                    dialog: Default::default(),
                                });
                                if let Err(e) = start(run.clone(), cx).await {
                                    cx.update(|cx| run.finish(Err(e), cx));
                                }
                                current = Some(run);
                            }
                            Ui::Present(id, expected) => {
                                // SetForegroundWindow may synchronously run window callbacks.
                                if let Some(run) = &current
                                    && run.ticket.id == id
                                {
                                    run.present(expected);
                                }
                            }
                            Ui::ForegroundConfirmed(id) => {
                                if let Some(run) = &current
                                    && run.ticket.id == id
                                    && matches!(
                                        run.foreground.get(),
                                        Foreground::Ready(_) | Foreground::AwaitingConfirmation
                                    )
                                    && !run.ended.get()
                                    && !run.ticket.cancelled.load(Ordering::Acquire)
                                {
                                    run.foreground.set(Foreground::Active);
                                    cx.update(|cx| cx.refresh_windows());
                                }
                            }
                            Ui::ForegroundFailed(id, reason) => {
                                if let Some(run) = &current
                                    && run.ticket.id == id
                                {
                                    cx.update(|cx| run.finish(Err(reason.into()), cx));
                                }
                            }
                            Ui::Cancel(id) => {
                                if let Some(run) = &current
                                    && run.ticket.id == id
                                    && !live::cancel(&id)
                                {
                                    cx.update(|cx| run.finish(Ok(None), cx));
                                }
                            }
                        }
                        cmd = rx.recv().await.ok();
                    }
                    if let Some(run) = current {
                        cx.update(|cx| run.finish(Ok(None), cx));
                        let dialog = run.dialog.borrow().clone();
                        if let Some(dialog) = dialog {
                            dialog.wait().await;
                        }
                    }
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        });
}
