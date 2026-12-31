use super::*;
use crate::content::Picture;

/// Split oversized source images on the worker. Each tile has the same
/// animation timing. The sprite atlas never receives a full 32k screenshot.
pub(super) struct Raster {
    pub width: u32,
    pub height: u32,
    pub page: usize,
    pub pages: usize,
    pub(super) tiles: Vec<(u32, u32, Arc<RenderImage>)>,
}

impl Raster {
    pub fn prepare(picture: Picture) -> Self {
        const SIDE: u32 = 2048;
        let Picture {
            frames,
            width,
            height,
            page,
            pages,
        } = picture;
        let mut tiles = Vec::new();
        if width <= SIDE && height <= SIDE {
            tiles.push((0, 0, design::preview_texture(frames)));
        } else {
            for y in (0..height).step_by(SIDE as usize) {
                for x in (0..width).step_by(SIDE as usize) {
                    let tile = frames
                        .iter()
                        .map(|frame| {
                            let pixels = image::imageops::crop_imm(
                                frame.buffer(),
                                x,
                                y,
                                SIDE.min(width - x),
                                SIDE.min(height - y),
                            )
                            .to_image();
                            image::Frame::from_parts(pixels, 0, 0, frame.delay())
                        })
                        .collect();
                    tiles.push((x, y, design::preview_texture(tile)));
                }
            }
        }
        Self {
            width,
            height,
            page,
            pages,
            tiles,
        }
    }

    pub fn release(self, cx: &mut App) {
        for (_, _, texture) in self.tiles {
            cx.drop_image(texture, None);
        }
    }

    pub fn element(&self, scale: f32) -> Div {
        let mut body = div()
            .relative()
            .flex_none()
            .w(px(self.width as f32 * scale))
            .h(px(self.height as f32 * scale));
        for (x, y, texture) in &self.tiles {
            let size = texture.size(0);
            body = body.child(
                div()
                    .absolute()
                    .left(px(*x as f32 * scale))
                    .top(px(*y as f32 * scale))
                    .w(px(size.width.0 as f32 * scale))
                    .h(px(size.height.0 as f32 * scale))
                    .child(design::quick_preview_frame(
                        ("preview-tile", texture.id.0),
                        texture.clone(),
                    )),
            );
        }
        body
    }
}

#[derive(Clone, Copy)]
enum Zoom {
    Fit,
    Original,
    Long,
    Manual(f32),
}

pub(super) struct PictureView {
    pub raster: Raster,
    turns: u8,
    zoom: Zoom,
    pan: Point<Pixels>,
    drag: Option<Point<Pixels>>,
    scroll: Entity<ScrollHandle>,
    dpi: f32,
}

impl PictureView {
    pub fn new(raster: Raster, turns: u8, cx: &mut Context<Preview>) -> Self {
        let tall = raster.height >= 1200 && raster.height as f32 >= raster.width as f32 * 2.2;
        Self {
            raster,
            turns,
            zoom: if tall { Zoom::Long } else { Zoom::Fit },
            pan: Point::default(),
            drag: None,
            scroll: cx.new(|_| ScrollHandle::new()),
            dpi: 1.,
        }
    }

    fn scale(&self, area: Size<Pixels>) -> f32 {
        let width = if matches!(self.zoom, Zoom::Long) {
            area.width - design::SCROLL_GUTTER.pixels()
        } else {
            area.width
        };
        let width = width.as_f32().max(1.) / self.raster.width as f32;
        let height = area.height.as_f32().max(1.) / self.raster.height as f32;
        match self.zoom {
            Zoom::Fit => width.min(height).min(1. / self.dpi),
            Zoom::Original => 1. / self.dpi,
            Zoom::Long => width.min(1. / self.dpi),
            Zoom::Manual(s) => s,
        }
    }

    pub fn status(&self, area: Size<Pixels>) -> String {
        let percent = (100. * self.scale(area) * self.dpi).round();
        let frames = self.raster.tiles[0].2.frame_count();
        let motion = if frames > 1 {
            format!(" · {frames} 帧")
        } else {
            String::new()
        };
        format!(
            "{} × {} 像素{motion} · {percent}%",
            self.raster.width, self.raster.height
        )
    }

    fn clamp(&mut self, area: Size<Pixels>) {
        let scale = self.scale(area);
        let max_x = ((px(self.raster.width as f32 * scale) - area.width) * 0.5).max(Pixels::ZERO);
        let max_y = ((px(self.raster.height as f32 * scale) - area.height) * 0.5).max(Pixels::ZERO);
        self.pan.x = self.pan.x.clamp(-max_x, max_x);
        self.pan.y = self.pan.y.clamp(-max_y, max_y);
    }

    fn change(&mut self, zoom: Zoom, cx: &mut Context<Preview>) {
        self.zoom = zoom;
        self.drag = None;
        self.pan = Point::default();
        self.scroll = cx.new(|_| ScrollHandle::new());
        cx.notify();
    }

    pub fn shift(&mut self, delta: Pixels, area: Size<Pixels>, cx: &App) {
        if matches!(self.zoom, Zoom::Long) {
            shift_y(self.scroll.read(cx), delta);
        } else {
            self.pan.y += delta;
            self.clamp(area);
        }
    }
    pub fn magnify(
        &mut self,
        factor: f32,
        area: Bounds<Pixels>,
        anchor: Point<Pixels>,
        cx: &mut Context<Preview>,
    ) {
        let prev = self.scale(area.size);
        let next = (prev * factor).clamp(0.002, 16. / self.dpi);
        let focus = anchor - area.center();
        if matches!(self.zoom, Zoom::Long) {
            // Long images are top-aligned and centered inside the scroll viewport.
            // Convert that center to the full canvas before applying pointer zoom.
            let offset = self.scroll.read(cx).offset();
            self.pan.x = offset.x - design::SCROLL_GUTTER.pixels() * 0.5;
            self.pan.y = offset.y + (px(self.raster.height as f32 * prev) - area.size.height) * 0.5;
        }
        self.pan = focus + (self.pan - focus) * (next / prev);
        self.zoom = Zoom::Manual(next);
        self.clamp(area.size);
        cx.notify();
    }
}

impl Preview {
    fn image_action(&mut self, action: &str, w: &mut Window, cx: &mut Context<Self>) {
        let Body::Image(view) = &mut self.body else {
            return;
        };
        match action {
            "适应窗口" => view.change(Zoom::Fit, cx),
            "原始大小" => view.change(Zoom::Original, cx),
            "长图阅读" => view.change(Zoom::Long, cx),
            "放大" => view.magnify(1.25, self.area, self.area.center(), cx),
            "缩小" => view.magnify(0.8, self.area, self.area.center(), cx),
            "向右旋转" | "向左旋转" => {
                let turns = (view.turns + if action == "向右旋转" { 1 } else { 3 }) % 4;
                self.decode(0, turns, w, cx);
            }
            _ => {}
        }
    }

    pub(super) fn image_key(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &event.keystroke;
        if key.modifiers.alt || key.modifiers.platform {
            return false;
        }
        let action = match key.key.as_str() {
            "=" | "+" => "放大",
            "-" => "缩小",
            "0" | "1" if event.is_held => return true,
            "0" => "适应窗口",
            "1" => "原始大小",
            "r" if !key.modifiers.control => {
                if event.is_held {
                    return true;
                }
                if key.modifiers.shift {
                    "向左旋转"
                } else {
                    "向右旋转"
                }
            }
            _ => return false,
        };
        self.image_action(action, w, cx);
        true
    }

    pub(super) fn image_tools(&self, cx: &mut Context<Self>) -> Div {
        let Body::Image(view) = &self.body else {
            unreachable!()
        };
        let mut modes = design::filters();
        for (action, icon, tip, active) in [
            (
                "适应窗口",
                Some(IconName::Scan),
                "适应窗口  0",
                matches!(view.zoom, Zoom::Fit),
            ),
            (
                "原始大小",
                None,
                "原始大小  1",
                matches!(view.zoom, Zoom::Original),
            ),
            (
                "长图阅读",
                Some(IconName::UnfoldHorizontal),
                "按窗口宽度阅读长图",
                matches!(view.zoom, Zoom::Long),
            ),
        ] {
            if action == "长图阅读" && view.raster.height <= view.raster.width {
                continue;
            }
            let button = if let Some(icon) = icon {
                toolbar::icon(action, icon, action, tip)
            } else {
                design::tool_button(action)
                    .ghost()
                    .label("1:1")
                    .accessibility_label(action)
                    .tooltip(tip)
                    .tab_stop(true)
            };
            modes = modes.child(
                design::filter_control(button, active, cx)
                    .on_click(cx.listener(move |this, _, w, cx| this.image_action(action, w, cx))),
            );
        }
        let mut controls = design::inline_row().gap(design::COMPACT_INSET).flex_none();
        for (action, icon, tip) in [
            ("缩小", IconName::ZoomOut, "缩小  −"),
            ("放大", IconName::ZoomIn, "放大  +"),
            (
                "向右旋转",
                IconName::RotateCw,
                "向右旋转  R　向左旋转  Shift+R",
            ),
        ] {
            controls = controls.child(
                toolbar::icon(action, icon, action, tip)
                    .on_click(cx.listener(move |this, _, w, cx| this.image_action(action, w, cx))),
            );
        }
        design::filters()
            .gap(design::GROUP_GAP)
            .child(modes)
            .child(controls)
    }

    pub(super) fn image_view(&mut self, w: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Body::Image(view) = &mut self.body else {
            unreachable!()
        };
        view.dpi = w.scale_factor();
        let size = self.area.size;
        let scale = view.scale(size);
        let image = view.raster.element(scale);
        if matches!(view.zoom, Zoom::Long) {
            let canvas = div().w_full().flex().justify_center().child(image);
            return ScrollContainer::two_axis("preview-long", &view.scroll, canvas, cx)
                .into_any_element();
        }
        view.clamp(size);
        let x = (size.width - px(view.raster.width as f32 * scale)) * 0.5 + view.pan.x;
        let y = (size.height - px(view.raster.height as f32 * scale)) * 0.5 + view.pan.y;
        let canvas = div()
            .id("preview-picture")
            .size_full()
            .relative()
            .overflow_hidden()
            .child(image.absolute().left(x).top(y))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, w, cx| {
                let Body::Image(view) = &mut this.body else {
                    return;
                };
                let delta = event.delta.pixel_delta(w.line_height()).y.as_f32();
                if delta.is_finite() && delta != 0. {
                    view.magnify(
                        1.2_f32.powf((delta / 50.).clamp(-2., 2.)),
                        this.area,
                        event.position,
                        cx,
                    );
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    let Body::Image(view) = &mut this.body else {
                        return;
                    };
                    if e.click_count == 2 {
                        view.change(
                            if matches!(view.zoom, Zoom::Fit) {
                                Zoom::Original
                            } else {
                                Zoom::Fit
                            },
                            cx,
                        );
                    } else {
                        view.drag = Some(e.position - view.pan);
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                let Body::Image(view) = &mut this.body else {
                    return;
                };
                if e.pressed_button == Some(MouseButton::Left)
                    && let Some(start) = view.drag
                {
                    view.pan = e.position - start;
                    view.clamp(this.area.size);
                    cx.notify();
                } else {
                    view.drag = None;
                }
            }));
        canvas.into_any_element()
    }
}
