//! Narrow adapters for the GPUI paint phase. The callers provide data or
//! geometry, never a paint callback, a drawing context or a custom path.
use super::{
    ACTION_ICON_SIZE, FOCUS_WIDTH, HAIRLINE, RowColors, WheelColors, icon_tokens, media_tokens,
    space,
};
use crate::{IconAppearance, IconSurface, IconView, ScrollContainer};
use gpui_kit::{
    AnyElement, App, AvailableSpace, Canvas, DispatchPhase, HitboxBehavior, Image, ImageFormat,
    MouseMoveEvent, ObjectFit, PathBuilder, Pixels, Point, RenderImage, ScrollEvent, Size, Window,
    canvas,
    component::{ActiveTheme, IconName},
    div, img, point,
    prelude::*,
    size,
};
use std::{cell::Cell, f32::consts::FRAC_PI_4, rc::Rc, sync::Arc};

/// Delay decoding icons for virtualized or fully clipped rows. In particular,
/// a fractional scroll offset can round a zero-height clip to a physical pixel.
fn visible_icon(build: impl FnOnce(&App) -> AnyElement + 'static) -> Canvas<Option<AnyElement>> {
    canvas(
        move |bounds, window, cx| {
            if bounds.intersect(&window.content_mask().bounds).is_empty() {
                return None;
            }
            let mut icon = build(cx);
            icon.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
            Some(icon)
        },
        |_, icon, window, cx| {
            if let Some(mut icon) = icon {
                icon.paint(window, cx);
            }
        },
    )
}

pub fn visible_action_icon(icon: impl FnOnce() -> IconAppearance + 'static) -> impl IntoElement {
    visible_icon(move |cx| IconView::styled(&icon(), IconSurface::List, cx))
        .flex_none()
        .size(icon_tokens::LIST_SIDE)
}

pub fn app_icon(image: Option<crate::application_icon::ApplicationIcon>) -> impl IntoElement {
    visible_icon(move |_| match image {
        Some(image) => img(image.into_image()).size_full().into_any_element(),
        None => div()
            .size_full()
            .child(IconName::LayoutDashboard)
            .into_any_element(),
    })
    .size(ACTION_ICON_SIZE)
    .flex_shrink_0()
}

pub fn clipboard_png(bytes: Vec<u8>) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Png, bytes))
}

// Keep the concrete Img private. Its builders can replace the image cache,
// apply a visual filter, or supply unrelated loading and fallback elements.
pub fn clipboard_thumbnail(image: Arc<Image>) -> impl IntoElement {
    img(image).size_full().object_fit(ObjectFit::Contain)
}

pub fn clipboard_image(image: Arc<Image>) -> impl IntoElement {
    img(image)
        .w_full()
        .h(media_tokens::CLIPBOARD_PREVIEW_HEIGHT)
        .object_fit(ObjectFit::Contain)
}

/// Tile bounds belong to the viewer's zoomed pixel grid. The image always
/// fills its tile, independently of the monitor scale.
pub enum CapturePlacement {
    Desktop,
    Selection,
    Loupe,
    Player,
    Tile,
}

pub fn capture_image(image: Arc<RenderImage>, placement: CapturePlacement) -> impl IntoElement {
    let frame = img(image);
    match placement {
        CapturePlacement::Desktop => frame.absolute().size_full().object_fit(ObjectFit::Fill),
        CapturePlacement::Selection | CapturePlacement::Tile => {
            frame.size_full().object_fit(ObjectFit::Fill)
        }
        CapturePlacement::Loupe => frame.size(media_tokens::LOUPE_SIDE),
        CapturePlacement::Player => frame.size_full().object_fit(ObjectFit::Contain),
    }
}

fn rgba_to_bgra(image: &mut image::RgbaImage) {
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
}

pub fn capture_texture(mut image: image::RgbaImage) -> Arc<RenderImage> {
    rgba_to_bgra(&mut image);
    Arc::new(RenderImage::new(vec![image::Frame::new(image)]))
}

/// Decoders supply complete RGBA frames, retaining their original playback delays.
/// Convert them on the loading thread before the window receives the texture.
pub fn preview_texture(mut frames: Vec<image::Frame>) -> Arc<RenderImage> {
    for frame in &mut frames {
        rgba_to_bgra(frame.buffer_mut());
    }
    Arc::new(RenderImage::new(frames))
}

/// A stable identity lets Kit animate a multi-frame image and respect reduced motion.
/// Keep the actual image element private, including all paint and cache overrides.
pub fn quick_preview_frame(
    id: impl Into<gpui_kit::ElementId>,
    image: Arc<RenderImage>,
) -> impl IntoElement {
    img(image).object_fit(ObjectFit::Contain).size_full().id(id)
}

/// Place a measured, already composed element. Its hitboxes and visible
/// content must move together even when a label wraps in this very frame.
pub fn placed_overlay(
    mut content: AnyElement,
    origin: impl FnOnce(Size<Pixels>, Size<Pixels>) -> Point<Pixels> + 'static,
) -> impl IntoElement {
    canvas(
        move |_, window, cx| {
            let natural = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
            let measured = content.layout_as_root(natural, window, cx);
            let _ = content.prepaint_at(origin(measured, window.viewport_size()), window, cx);
            content
        },
        |_, mut content, window, cx| content.paint(window, cx),
    )
    .absolute()
    .inset_0()
}

pub fn capture_drag(
    mut update: impl FnMut(&MouseMoveEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    update(event, window, cx);
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

/// Built-in full-color glyphs. Only fixed, reviewed vectors can reach
/// the image decoder; resource names never become image sources.
#[derive(Clone, Copy)]
pub enum ResourceIcon {
    Folder,
    Video,
    Explorer,
    Terminal,
}

impl ResourceIcon {
    pub fn render(self) -> AnyElement {
        static GLYPHS: std::sync::OnceLock<[Arc<Image>; 4]> = std::sync::OnceLock::new();
        let images = GLYPHS.get_or_init(|| {
            [
                icon_tokens::FOLDER_SVG,
                icon_tokens::VIDEO_SVG,
                icon_tokens::EXPLORER_SVG,
                icon_tokens::PS_SVG,
            ]
            .map(|svg| Arc::new(Image::from_bytes(ImageFormat::Svg, svg.to_vec())))
        });
        img(images[self as usize].clone())
            .size_full()
            .object_fit(ObjectFit::Contain)
            .flex_none()
            .into_any_element()
    }
}

/// Consume the physical notches before the enclosing scroll container.
pub fn slider_wheel(
    enabled: bool,
    mut update: impl FnMut(f32, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    wheel_input(
        move |_| enabled,
        move |ticks, _, w, cx| update(ticks, w, cx),
    )
}

/// Read Ctrl at dispatch, not when the previous frame was drawn.
pub fn zoom_wheel(
    update: impl FnMut(f32, Point<Pixels>, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    wheel_input(|ev| ev.modifiers.control, update)
}

fn wheel_input(
    enabled: impl Fn(&ScrollEvent) -> bool + 'static,
    mut update: impl FnMut(f32, Point<Pixels>, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    canvas(
        |bounds, w, _| w.insert_hitbox(bounds, HitboxBehavior::Normal).id,
        move |_, hitbox, w, _| {
            w.on_mouse_event(move |event: &ScrollEvent, phase, w, cx| {
                if enabled(event)
                    && phase == DispatchPhase::Capture
                    && hitbox.should_handle_scroll(w)
                    && let Some(ticks) = ScrollContainer::vertical_wheel_ticks(event, w)
                {
                    ScrollContainer::cancel(w, cx);
                    update(ticks, event.position, w, cx);
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .size_full()
}

/// A hierarchy is undirected. The other relations point from source to target.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RelationStyle {
    Hierarchy,
    Direct,
    Indirect,
    /// Across the top row, then down to the folder itself.
    Overhead,
}

/// Endpoints in the layout's own coordinate space. The shared layer owns
/// curvature, arrows, strokes and colors. It never accepts caller-supplied paths.
#[derive(Clone, Copy)]
pub struct RelationLine {
    pub source: Point<Pixels>,
    pub target: Point<Pixels>,
    pub style: RelationStyle,
    pub highlighted: bool,
}

impl RelationLine {
    fn controls(self) -> [Point<Pixels>; 2] {
        let reach = (self.target.x - self.source.x) * 0.46;
        [
            point(self.source.x + reach, self.source.y),
            point(self.target.x - reach, self.target.y),
        ]
    }

    // A rounded elbow as two straight segments and a quadratic between
    // them. Use the same corner coordinates for hit-testing and rendering.
    fn elbow(self) -> [Point<Pixels>; 3] {
        let r = space::XL
            .pixels()
            .min((self.source.x - self.target.x).abs())
            .min((self.target.y - self.source.y).abs());
        let corner = point(self.target.x, self.source.y);
        [
            point(corner.x + r, corner.y),
            corner,
            point(corner.x, corner.y + r),
        ]
    }

    /// Distance to short chords of the same cubic used for painting. At a
    /// crossing the caller can choose the nearest edge, including dashed ones.
    pub fn distance_to(self, cursor: Point<Pixels>) -> f32 {
        let (from, a, b, to) = if self.style == RelationStyle::Overhead {
            let [p, c, q] = self.elbow();
            // Exact degree elevation of the quadratic corner.
            (p, p + (c - p) * (2. / 3.), q + (c - q) * (2. / 3.), q)
        } else {
            let [a, b] = self.controls();
            (self.source, a, b, self.target)
        };
        let mut start = self.source;
        let mut distance = f32::INFINITY;
        for step in 0..=25 {
            let t = step as f32 / 24.;
            let s = 1. - t;
            let interpolate = |start: Pixels, a: Pixels, b: Pixels, end: Pixels| {
                start * (s * s * s)
                    + a * (3. * s * s * t)
                    + b * (3. * s * t * t)
                    + end * (t * t * t)
            };
            let end = if step == 25 {
                self.target
            } else {
                point(
                    interpolate(from.x, a.x, b.x, to.x),
                    interpolate(from.y, a.y, b.y, to.y),
                )
            };
            let dx = (end.x - start.x).as_f32();
            let dy = (end.y - start.y).as_f32();
            let x = (cursor.x - start.x).as_f32();
            let y = (cursor.y - start.y).as_f32();
            let k = ((x * dx + y * dy) / (dx * dx + dy * dy).max(f32::EPSILON)).clamp(0., 1.);
            distance = distance.min((x - k * dx).hypot(y - k * dy));
            start = end;
        }
        distance
    }
}

/// A legend uses exactly the strokes and arrows of the corresponding graph.
pub fn relation_sample(style: RelationStyle, highlighted: bool) -> impl IntoElement {
    let width = super::RELATION_SAMPLE;
    let y = space::SM.pixels();
    div()
        .relative()
        .flex_none()
        .w(width)
        .h(y * 2.)
        .child(relation_layer(vec![RelationLine {
            source: point(width - space::XS.pixels(), y),
            target: point(HAIRLINE.pixels(), y),
            style,
            highlighted,
        }]))
}

/// A clipped layer behind the graph's ordinary interactive nodes.
pub fn relation_layer(mut lines: Vec<RelationLine>) -> impl IntoElement {
    lines.sort_by_key(|line| line.highlighted);
    canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            let clip = bounds.intersect(&window.content_mask().bounds);
            if clip.is_empty() {
                return;
            }
            let colors = super::RelationColors::new(cx);
            // Submit one mesh for the visible dots, regardless of the full
            // document's depth. Anchor the grid to content while panning.
            if bounds.size.width > super::RELATION_SAMPLE
                && bounds.size.height > super::RELATION_SAMPLE
            {
                let step = super::RELATION_PITCH;
                let r = super::RELATION_DOT;
                let offset = |left: Pixels, base: Pixels| {
                    base + step * ((left - base).as_f32() / step.as_f32()).floor() + step * 0.5
                };
                let mut dots = PathBuilder::fill();
                let mut y = offset(clip.top(), bounds.top());
                while y < clip.bottom() {
                    let mut x = offset(clip.left(), bounds.left());
                    while x < clip.right() {
                        dots.move_to(point(x - r, y - r));
                        dots.line_to(point(x + r, y - r));
                        dots.line_to(point(x + r, y + r));
                        dots.line_to(point(x - r, y + r));
                        dots.close();
                        x += step;
                    }
                    y += step;
                }
                if let Ok(path) = dots.build() {
                    window.paint_path(path, colors.dot.color());
                }
            }
            for line in lines {
                let [a, b] = line.controls();
                let start = bounds.origin + line.source;
                let end = bounds.origin + line.target;
                if !bounds.contains(&start)
                    || !bounds.contains(&end)
                    || start.x.min(end.x) > clip.right()
                    || start.x.max(end.x) < clip.left()
                    || start.y.min(end.y) > clip.bottom()
                    || start.y.max(end.y) < clip.top()
                {
                    continue;
                }
                let branch = line.style == RelationStyle::Hierarchy;
                let color = if line.highlighted {
                    colors.active
                } else if branch {
                    colors.branch
                } else if line.style == RelationStyle::Indirect {
                    colors.wire
                } else {
                    colors.idle
                }
                .color();
                let width = match (line.highlighted, branch) {
                    (true, false) => super::RELATION_FOCUS,
                    (true, true) => FOCUS_WIDTH.pixels(),
                    (false, _) => super::RELATION_STROKE,
                };
                let stroke = PathBuilder::stroke(width);
                let mut stroke = match line.style {
                    RelationStyle::Hierarchy => {
                        stroke.dash_array(&[space::XXS.pixels(), space::XS.pixels()])
                    }
                    RelationStyle::Direct | RelationStyle::Overhead => stroke,
                    RelationStyle::Indirect => {
                        stroke.dash_array(&[space::SM.pixels(), space::XS.pixels()])
                    }
                };
                stroke.move_to(start);
                if line.style == RelationStyle::Overhead {
                    let [before, corner, after] = line.elbow();
                    stroke.line_to(bounds.origin + before);
                    stroke.curve_to(bounds.origin + after, bounds.origin + corner);
                    stroke.line_to(end);
                } else {
                    stroke.cubic_bezier_to(end, bounds.origin + a, bounds.origin + b);
                }
                if !branch && bounds.size.width > super::RELATION_SAMPLE {
                    let r = super::RELATION_PORT;
                    let l = point(start.x - r, start.y);
                    stroke.move_to(l);
                    stroke.arc_to(
                        point(r, r),
                        Pixels::ZERO,
                        false,
                        true,
                        point(start.x + r, start.y),
                    );
                    stroke.arc_to(point(r, r), Pixels::ZERO, false, true, l);
                    stroke.close();
                }
                if let Ok(path) = stroke.build() {
                    window.paint_path(path, color);
                }
                if !branch {
                    let base = end.x + space::SM.pixels() * (start.x - end.x).as_f32().signum();
                    let mut arrow = PathBuilder::fill();
                    arrow.move_to(end);
                    if line.style == RelationStyle::Overhead {
                        let y = end.y - space::SM.pixels();
                        arrow.line_to(point(end.x - space::XS.pixels(), y));
                        arrow.line_to(point(end.x + space::XS.pixels(), y));
                    } else {
                        arrow.line_to(point(base, end.y - space::XS.pixels()));
                        arrow.line_to(point(base, end.y + space::XS.pixels()));
                    }
                    arrow.close();
                    if let Ok(path) = arrow.build() {
                        window.paint_path(path, color);
                    }
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

fn radial(center: Point<Pixels>, radius: Pixels, angle: f32) -> Point<Pixels> {
    center + point(radius * angle.sin(), radius * -angle.cos())
}

fn sector_outline(
    mut path: PathBuilder,
    center: Point<Pixels>,
    inside: Pixels,
    outside: Pixels,
    slot: u8,
) -> PathBuilder {
    let angle = f32::from(slot % 8) * FRAC_PI_4;
    let start = angle - FRAC_PI_4 * 0.5;
    let end = angle + FRAC_PI_4 * 0.5;
    path.move_to(radial(center, inside, start));
    path.line_to(radial(center, outside, start));
    path.arc_to(
        point(outside, outside),
        Pixels::ZERO,
        false,
        true,
        radial(center, outside, end),
    );
    path.line_to(radial(center, inside, end));
    path.arc_to(
        point(inside, inside),
        Pixels::ZERO,
        false,
        false,
        radial(center, inside, start),
    );
    path.close();
    path
}

/// Three rings of eight sectors. Geometry comes from the same disk as hit
/// testing, while all fills and strokes come from the shared theme.
pub struct WheelSectors {
    pub radii: [Pixels; 4],
    pub selected: u8,
    pub hovered: Option<u8>,
    pub pressed: Option<u8>,
    pub focused: Option<u8>,
}

impl WheelSectors {
    pub fn overlay(self, origin: Rc<Cell<Point<Pixels>>>, cx: &App) -> impl IntoElement {
        let states = RowColors::new(cx);
        let colors = WheelColors::from_theme(cx.theme());
        let ring = if self.focused.is_some() {
            states.focus
        } else {
            colors.selection_outline
        };
        let pointer = if self.pressed.is_some() && self.pressed == self.hovered {
            (self.pressed, states.pressed)
        } else {
            (
                self.hovered.filter(|slot| *slot != self.selected),
                states.hover,
            )
        };
        let active = (pointer.0 != Some(self.selected)).then_some(self.selected);
        let outlined = self.focused.unwrap_or(self.selected);
        let radii = self.radii;
        canvas(
            move |bounds, _, _| origin.set(bounds.origin),
            move |bounds, (), window, _| {
                let center = bounds.center();
                let sector = |builder, slot: u8, inset| {
                    let index = usize::from(slot / 8);
                    let [inside, outside] = radii.get(index..=index + 1)? else {
                        return None;
                    };
                    let inside = *inside + inset;
                    let outside = *outside - inset;
                    if inside < Pixels::ZERO || inside >= outside {
                        return None;
                    }
                    sector_outline(builder, center, inside, outside, slot)
                        .build()
                        .ok()
                };
                for (slot, color) in [pointer, (active, states.selected)] {
                    if let Some(slot) = slot
                        && let Some(path) = sector(PathBuilder::fill(), slot, Pixels::ZERO)
                    {
                        window.paint_path(path, color.color());
                    }
                }
                let mut spokes = PathBuilder::stroke(HAIRLINE.pixels());
                for d in 0..8 {
                    let angle = (d as f32 + 0.5) * FRAC_PI_4;
                    spokes.move_to(radial(center, radii[0], angle));
                    spokes.line_to(radial(center, radii[3], angle));
                }
                if let Ok(path) = spokes.build() {
                    window.paint_path(path, colors.divider.color());
                }
                if let Some(path) = sector(
                    PathBuilder::stroke(FOCUS_WIDTH.pixels()),
                    outlined,
                    FOCUS_WIDTH.pixels() * 0.5,
                ) {
                    window.paint_path(path, ring.color());
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }
}
