mod overlay;
mod toolbar;
use crate::{
    annotation::{self, COLORS, Mark, Tool},
    geometry::{Area, Pt},
    ipc::{Ticket, Ui},
    live, native, views,
};
use gpui_kit::{
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        input::{InputEvent, InputState},
        slider::{Slider, SliderState},
    },
    *,
};
use image::RgbaImage;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, atomic::Ordering},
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

    pub fn active(&self, owner: AnyWindowHandle) -> bool {
        !self.ended.get()
            && !self.ticket.cancelled.load(Ordering::Acquire)
            && self.views.borrow().contains(&owner)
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
            if !run.active(owner) || run.dialog.borrow().is_some() {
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
                        .unwrap_or_else(|_| Err("保存对话框已退出".into()));
                    run.dialog.borrow_mut().take();
                    picked
                }
                Err(e) => Err(e),
            };
            if !run.active(owner) {
                return Ok(None);
            }
            if let Err(e) = &choice {
                run.ticket.error("SAVE_DIALOG_FAILED", e);
            }
            choice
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
            if !run.active(owner) {
                return Ok(());
            }
            let prepared = worker
                .spawn(async move {
                    let image = pixels()?;
                    native::prepare_image(&image, &path)
                })
                .await;
            if !run.active(owner) {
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
                && run.active(owner)
            {
                run.ticket.error("IMAGE_SAVE_FAILED", e);
            }
            result
        })
    }
}
pub fn texture(mut img: RgbaImage) -> Arc<RenderImage> {
    for p in img.pixels_mut() {
        p.0.swap(0, 2)
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(img)]))
}
fn crop(img: &RgbaImage, r: Area, b: Area) -> RgbaImage {
    image::imageops::crop_imm(
        img,
        (r.x - b.x) as u32,
        (r.y - b.y) as u32,
        r.w as u32,
        r.h as u32,
    )
    .to_image()
}

fn selection_image(
    frame: &RgbaImage,
    selected: Area,
    desktop: Area,
    marks: &[Mark],
) -> Result<RgbaImage, String> {
    let base = crop(frame, selected, desktop);
    if marks.is_empty() {
        Ok(base)
    } else {
        annotation::render_at(&base, marks, None, Pt::default())
    }
}

#[derive(Clone, Copy)]
enum Gesture {
    New(Pt),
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
    marks: Vec<Mark>,
    redo: Vec<Mark>,
    draft: Option<Mark>,
    number: u32,
    thickness: f32,
    typing: Option<InlineText>,
    mosaic_updated: Option<Instant>,
    color: usize,
    notice: String,
    revision: u64,
    preview: Option<AnnotationPreview>,
    busy: bool,
    recognizing: Option<Rc<()>>,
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
    fn target(&self, p: Pt) -> Option<Area> {
        native::window_at(p, &self.overlays)
            .and_then(|r| r.intersect(self.bounds))
            .or_else(|| self.monitors.iter().copied().find(|r| r.has(p)))
    }
    fn shows_loupe(&self) -> bool {
        self.selected.is_none() || matches!(self.gesture, Some(Gesture::New(_)))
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
    fn final_image(&self) -> Result<RgbaImage, String> {
        let r = self.selected.ok_or("请先框选")?;
        selection_image(&self.frame, r, self.bounds, &self.marks)
    }
    fn annotation_preview(&mut self) -> Option<&(Area, RgbaImage)> {
        if self
            .preview
            .as_ref()
            .is_none_or(|p| p.revision != self.revision)
        {
            let patch = self.selected.and_then(|r| {
                let local = annotation::paint_bounds(
                    &self.marks,
                    self.draft.as_ref(),
                    Area::new(0, 0, r.w, r.h),
                )?;
                let bounds = Area::new(r.x + local.x, r.y + local.y, local.w, local.h);
                let base = crop(&self.frame, bounds, self.bounds);
                let pixels = match self.render_patch(&base, Pt::new(local.x, local.y)) {
                    Ok(pixels) => {
                        self.preview_error = None;
                        pixels
                    }
                    Err(e) => {
                        if self.preview_error.as_ref() != Some(&e) {
                            self.run.ticket.error("ANNOTATION_PREVIEW_FAILED", &e);
                            self.notice = e.clone();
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
        self.preview.as_ref()?.patch.as_ref()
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
                let pt = p.relative(r);
                let mut mark = Mark::new(self.tool, pt, COLORS[self.color], self.thickness);
                if self.tool == Tool::Badge {
                    self.number += 1;
                    mark.text = self.number.to_string();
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
        self.hover = self.target(p);
        self.selected = None;
        self.gesture = Some(Gesture::New(p));
        self.marks.clear();
        self.redo.clear();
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
            Some(Gesture::New(a)) => {
                self.selected = Some(Area::from_edges(a, p));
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
                    .relative(r);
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
                        mark.update_mosaic(&self.frame, r, self.bounds);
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
            if matches!(gesture, Gesture::New(_)) {
                self.selected = self
                    .selected
                    .filter(|r| r.w >= 3 && r.h >= 3)
                    .or_else(|| self.hover.filter(|r| r.w >= 3 && r.h >= 3));
                if self.selected.is_some() {
                    self.hover = None;
                }
            }
            if let Some(mut mark) = self.draft.take().filter(Mark::keep) {
                if mark.tool == Tool::Mosaic
                    && let Some(r) = self.selected
                {
                    mark.update_mosaic(&self.frame, r, self.bounds);
                }
                self.marks.push(mark);
                self.redo.clear();
            }
            self.revision += 1;
        }
    }
    fn undo(&mut self, redo: bool) {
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
        m.commit_text(cx);
        m.discard_draft();
        if m.gesture.is_some() {
            return;
        }
        let Some(r) = m.selected else { return };
        if !matches!(id, "文字识别" | "二维码" | "撤销" | "重做") {
            m.recognizing = None;
        }
        let run = m.run.clone();
        let h = native::hwnd(w);
        let result = (|| -> Result<(), String> {
            match id {
                "确认" => {
                    native::copy_image(h, &m.final_image()?, &run.ticket)?;
                    run.complete("copied", r, cx);
                }
                "另存" | "钉图" => {
                    let owner = w.window_handle();
                    let task = if id == "钉图" {
                        views::pin(m.final_image()?, r, run.clone(), owner, cx)
                    } else {
                        let frame = m.frame.clone();
                        let bounds = m.bounds;
                        let marks = m.marks.clone();
                        run.save_image(w, native::SaveFormat::Image, r, cx, move || {
                            selection_image(&frame, r, bounds, &marks).map(Arc::new)
                        })
                    };
                    m.busy = true;
                    let model = self.model.clone();
                    cx.spawn(async move |_, cx| {
                        let result = task.await;
                        if !run.active(owner) {
                            return;
                        }
                        cx.update(|cx| {
                            let mut m = model.borrow_mut();
                            m.busy = false;
                            if let Err(e) = result {
                                if id == "钉图" {
                                    run.ticket.error("PIN_FAILED", &e);
                                }
                                m.notice = e;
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
                    let recognition = Rc::new(());
                    m.recognizing = Some(recognition.clone());
                    let owner = w.window_handle();
                    m.notice = if id == "二维码" {
                        "正在识别二维码…"
                    } else {
                        "正在识别文字…"
                    }
                    .into();
                    let raw = crop(&m.frame, r, m.bounds);
                    let shared = self.model.clone();
                    let cancel = run.ticket.cancelled.clone();
                    let task = cx.background_executor().spawn(async move {
                        let answer = views::recognize(&raw, id, &cancel);
                        (raw, answer)
                    });
                    cx.spawn(async move |_, cx| {
                        let (raw, result) = task.await;
                        cx.update(|cx| {
                            if !run.active(owner) {
                                return;
                            }
                            let mut m = shared.borrow_mut();
                            if !m
                                .recognizing
                                .as_ref()
                                .is_some_and(|active| Rc::ptr_eq(active, &recognition))
                            {
                                return;
                            }
                            m.recognizing = None;
                            if m.selected != Some(r) || m.gesture.is_some() || m.typing.is_some() {
                                m.notice.clear();
                                cx.refresh_windows();
                                return;
                            }
                            drop(m);
                            match result.and_then(|data| {
                                data.map(|data| {
                                    views::recognition(raw, data, r, run.ticket.clone(), cx)
                                })
                                .transpose()
                            }) {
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
                                    shared.borrow_mut().notice = why;
                                }
                            }
                            cx.refresh_windows();
                        });
                    })
                    .detach();
                }
                "长截图" | "录屏" => {
                    if id == "长截图" && (r.w < 32 || r.h < 64) {
                        return Err("长截图请选取至少 32 × 64 像素的区域".into());
                    }
                    if id == "录屏" && (r.w < 8 || r.h < 8) {
                        return Err("录屏请选取至少 8 × 8 像素的区域".into());
                    }
                    run.clear(cx);
                    let monitors = m.monitors.clone();
                    let displays = m.recording_displays.clone();
                    cx.defer(move |cx| {
                        if !run.ended.get() {
                            native::flush();
                            run.ticket.release();
                            if run.ticket.cancelled.load(Ordering::Acquire) {
                                run.finish(Ok(None), cx);
                                return;
                            }
                            if let Err(e) = live::open(id, r, &monitors, &displays, run.clone(), cx)
                            {
                                run.finish(Err(e), cx);
                            }
                        }
                    });
                }
                _ => {}
            }
            Ok(())
        })();
        if let Err(e) = result {
            if !m.run.ticket.cancelled.load(Ordering::Acquire) {
                m.run.ticket.error("EDITOR_ACTION_FAILED", &e);
            }
            m.notice = e;
        }
        cx.refresh_windows();
    }
    fn key(&mut self, k: &Keystroke, w: &mut Window, cx: &mut Context<Self>) {
        let key = k.key.as_str();
        if !self.model.borrow().run.input_ready() {
            if key == "escape" {
                self.model.borrow().run.finish(Ok(None), cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.model.borrow().typing.is_some() && self.input.read(cx).has_selection_focus(w, cx) {
            if key == "escape" {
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
            self.cmd("确认", w, cx);
            return;
        }
        let mut m = self.model.borrow_mut();
        if m.busy {
            return;
        }
        if k.modifiers.control {
            match key {
                "z" if m.tool != Tool::Select => {
                    m.discard_draft();
                    m.undo(k.modifiers.shift);
                }
                "y" if m.tool != Tool::Select => {
                    m.discard_draft();
                    m.undo(true);
                }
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
                            m.notice = e;
                        }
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
            m.selected = if k.modifiers.shift {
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
            m.revision += 1;
        }
        cx.stop_propagation();
        cx.refresh_windows();
    }
}
fn start(run: Rc<Run>, cx: &mut App) -> Result<(), String> {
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
        number: 0,
        color: 0,
        thickness: 4.,
        typing: None,
        mosaic_updated: None,
        notice: String::new(),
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
        let bg = texture(crop(&model.borrow().frame, monitor, bounds));
        let options = WindowOptions {
            show: false,
            focus: false,
            titlebar: None,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        };
        let (handle, _) = gpui_kit::open_window(options, cx, |w, cx| {
            let focus = cx.focus_handle();
            let input = cx.new(|c| InputState::new(w, c));
            let close = run.clone();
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
        })
        .map_err(|e| e.to_string())?;
        run.views.borrow_mut().push(handle);
        let hwnd = handle
            .update(cx, |_, w, _| native::hwnd(w))
            .map_err(|e| e.to_string())?;
        model.borrow_mut().overlays.push(hwnd);
        popups.push((handle, hwnd, monitor));
    }
    // Win32 positioning can immediately dispatch WM_SIZE and WM_DPICHANGED.
    // Register every exclusion first, then reveal without holding a GPUI update borrow.
    popups.sort_by_key(|(_, _, screen)| *screen == current);
    cx.spawn(async move |cx| {
        for (handle, hwnd, monitor) in popups {
            if run.ended.get() || run.ticket.cancelled.load(Ordering::Acquire) {
                return;
            }
            let primary = monitor == current;
            if let Err(e) = native::popup(hwnd, monitor, primary && !run.ticket.foreground_handoff)
            {
                cx.update(|cx| run.finish(Err(e), cx));
                return;
            }
            if primary && run.ticket.foreground_handoff {
                cx.update(|cx| run.announce_first_frame(handle, cx));
            }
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
                            Ui::Start(ticket) => cx.update(|cx| {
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
                                if let Err(e) = start(run.clone(), cx) {
                                    run.finish(Err(e), cx);
                                }
                                current = Some(run);
                            }),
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
