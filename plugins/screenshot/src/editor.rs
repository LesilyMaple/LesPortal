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
};

pub struct Run {
    pub ticket: Ticket,
    pub views: RefCell<Vec<AnyWindowHandle>>,
    pub ended: Cell<bool>,
    dialog: RefCell<Option<Rc<native::SaveDialog>>>,
}
impl Run {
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
    draft: Option<&Mark>,
) -> Result<RgbaImage, String> {
    let base = crop(frame, selected, desktop);
    if marks.is_empty() && draft.is_none() {
        Ok(base)
    } else {
        annotation::render(&base, marks, draft)
    }
}

#[derive(Clone, Copy)]
enum Gesture {
    New(Pt),
    Move(Pt, Area),
    Resize(i32, i32, Area),
    Draw,
}
struct AnnotationPreview {
    revision: u64,
    patch: Option<(Area, RgbaImage)>,
}
struct Model {
    run: Rc<Run>,
    bounds: Area,
    frame: Arc<RgbaImage>,
    monitors: Vec<Area>,
    windows: Vec<Area>,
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
    thickness: i32,
    text: String,
    color: usize,
    notice: String,
    revision: u64,
    preview: Option<AnnotationPreview>,
    busy: bool,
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
        self.windows
            .iter()
            .find(|r| r.has(p))
            .and_then(|r| r.intersect(self.bounds))
            .or_else(|| self.monitors.iter().copied().find(|r| r.has(p)))
    }
    fn final_image(&self) -> Result<RgbaImage, String> {
        let r = self.selected.ok_or("请先框选")?;
        selection_image(
            &self.frame,
            r,
            self.bounds,
            &self.marks,
            self.draft.as_ref(),
        )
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
                let pixels = annotation::render_at(
                    &base,
                    &self.marks,
                    self.draft.as_ref(),
                    Pt::new(local.x, local.y),
                )
                .ok()?;
                Some((bounds, pixels))
            });
            self.preview = Some(AnnotationPreview {
                revision: self.revision,
                patch,
            });
        }
        self.preview.as_ref()?.patch.as_ref()
    }
    fn down(&mut self, p: Pt, text: String, scale: f32) {
        if self.busy {
            return;
        }
        self.pointer = p;
        self.notice.clear();
        if let Some(r) = self.selected {
            if self.tool == Tool::Select {
                if let Some((_, x, y)) = r.handles().into_iter().find(|(q, _, _)| {
                    (q.x - p.x).abs() <= ((5. * scale) as i32)
                        && (q.y - p.y).abs() <= ((5. * scale) as i32)
                }) {
                    self.gesture = Some(Gesture::Resize(x, y, r));
                    return;
                }
                if r.has(p) {
                    self.gesture = Some(Gesture::Move(p, r));
                    return;
                }
            } else if r.has(p) {
                let pt = p.relative(r);
                let text = match self.tool {
                    Tool::Text if text.trim().is_empty() => {
                        self.notice = "在工具栏输入文字，再点击选区放置".into();
                        return;
                    }
                    Tool::Badge => {
                        self.number += 1;
                        self.number.to_string()
                    }
                    _ => text,
                };
                self.draft = Some(Mark {
                    tool: self.tool,
                    points: vec![pt, pt],
                    thickness: self.thickness,
                    color: COLORS[self.color],
                    text,
                });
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
        self.number = 0;
        self.revision += 1;
    }
    fn motion(&mut self, p: Pt) {
        if self.busy {
            return;
        }
        self.pointer = self.bounds.clamp(p);
        let p = self.pointer;
        match self.gesture {
            Some(Gesture::New(a)) => {
                if (p.x - a.x).abs().max((p.y - a.y).abs()) >= 3 {
                    self.selected = Some(Area::between(a, p));
                }
            }
            Some(Gesture::Move(a, r)) => {
                self.selected = Some(r.moved(p.x - a.x, p.y - a.y, self.bounds));
                self.revision += 1;
            }
            Some(Gesture::Resize(hx, hy, r)) => {
                self.selected = Some(r.resize(p, hx, hy));
                self.revision += 1;
            }
            Some(Gesture::Draw) => {
                if let (Some(r), Some(mark)) = (self.selected, &mut self.draft) {
                    let q = r.clamp(p).relative(r);
                    if matches!(mark.tool, Tool::Text | Tool::Badge)
                        || mark.points.last() == Some(&q)
                    {
                        return;
                    }
                    if mark.tool == Tool::Pen {
                        mark.points.push(q);
                    } else {
                        *mark.points.last_mut().unwrap() = q;
                    }
                    self.revision += 1;
                }
            }
            None if self.selected.is_none() => self.hover = self.target(p),
            _ => {}
        }
    }
    fn up(&mut self, p: Pt) {
        self.motion(p);
        if let Some(gesture) = self.gesture.take() {
            if matches!(gesture, Gesture::New(_)) && self.selected.is_none() {
                self.selected = self.hover;
            }
            if let Some(mark) = self.draft.take() {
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
        let Some(r) = m.selected else { return };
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
                        let draft = m.draft.clone();
                        run.save_image(w, native::SaveFormat::Image, r, cx, move || {
                            selection_image(&frame, r, bounds, &marks, draft.as_ref()).map(Arc::new)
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
                "取消" => run.finish(Ok(None), cx),
                "文字识别" | "二维码" => {
                    m.busy = true;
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
                            if run.ended.get() || run.ticket.cancelled.load(Ordering::Acquire) {
                                return;
                            }
                            let mut m = shared.borrow_mut();
                            m.busy = false;
                            match result.and_then(|result| views::recognition(raw, result, cx)) {
                                Ok(()) => {
                                    run.complete(if id == "二维码" { "qr" } else { "ocr" }, r, cx)
                                }
                                Err(why) => {
                                    run.ticket.error("RECOGNITION_FAILED", &why);
                                    m.notice = why;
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
                    if id == "录屏" && (r.w < 32 || r.h < 32) {
                        return Err("请选取至少 32 × 32 像素的区域".into());
                    }
                    run.clear(cx);
                    let monitors = m.monitors.clone();
                    cx.defer(move |cx| {
                        if !run.ended.get() {
                            native::flush();
                            run.ticket.release();
                            if run.ticket.cancelled.load(Ordering::Acquire) {
                                run.finish(Ok(None), cx);
                                return;
                            }
                            if let Err(e) = live::open(id, r, &monitors, run.clone(), cx) {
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
        if self.input.read(cx).has_selection_focus(w, cx) {
            if key == "escape" || key == "enter" {
                w.focus(&self.focus, cx);
                cx.stop_propagation();
            }
            return;
        }
        if key == "escape" {
            let mut model = self.model.borrow_mut();
            if model.draft.take().is_some() {
                model.gesture = None;
                model.revision += 1;
                native::release_mouse();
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
                "z" => m.undo(k.modifiers.shift),
                "y" => m.undo(true),
                "c" if m.selected.is_none() => {
                    let p = m.bounds.clamp(m.pointer).relative(m.bounds);
                    let c = m.frame.get_pixel(p.x as u32, p.y as u32);
                    cx.write_to_clipboard(ClipboardItem::new_string(format!(
                        "#{:02X}{:02X}{:02X}",
                        c[0], c[1], c[2]
                    )));
                }
                _ => return,
            }
        } else if let Some(r) = m.selected
            && m.tool == Tool::Select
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
        run.finish(Ok(None), cx);
        return Ok(());
    }
    let monitors = native::monitors();
    let bounds = monitors
        .iter()
        .copied()
        .reduce(Area::union)
        .ok_or("没有可用显示器")?;
    let frame = native::capture(bounds)?;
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
        windows: native::window_candidates(),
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
        thickness: 4,
        text: String::new(),
        notice: String::new(),
        revision: 0,
        preview: None,
        busy: false,
    }));
    model.borrow_mut().motion(p);
    let weight = cx.new(|_| {
        SliderState::new()
            .min(2.)
            .max(10.)
            .step(1.)
            .default_value(4.)
    });
    for monitor in monitors {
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
            let input = cx.new(|c| InputState::new(w, c).placeholder("输入文字，然后点击选区放置"));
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
                    |v: &mut Overlay, editor, event: &InputEvent, _, c| {
                        if matches!(event, InputEvent::Change) {
                            v.model.borrow_mut().text = editor.read(c).value().to_string();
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
        handle
            .update(cx, |_, w, _| {
                native::popup(native::hwnd(w), monitor, monitor == current)
            })
            .map_err(|e| e.to_string())??;
    }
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
                        cx.update(|cx| match msg {
                            Ui::Start(ticket) => {
                                let run = Rc::new(Run {
                                    ticket,
                                    views: Default::default(),
                                    ended: Cell::new(false),
                                    dialog: Default::default(),
                                });
                                if let Err(e) = start(run.clone(), cx) {
                                    run.finish(Err(e), cx);
                                }
                                current = Some(run);
                            }
                            Ui::Cancel(id) => {
                                if let Some(run) = &current
                                    && run.ticket.id == id
                                    && !live::cancel(&id)
                                {
                                    run.finish(Ok(None), cx);
                                }
                            }
                        });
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
