use crate::{
    geometry::{Area, Pt},
    native::Dib,
};
use image::RgbaImage;
pub use lesportal_ui::design::media::ANNOTATION_COLORS as COLORS;
use std::{
    ptr::{null, null_mut},
    sync::{Arc, Mutex, Weak},
};
use windows_sys::Win32::Graphics::GdiPlus as gdip;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Select,
    Rect,
    Ellipse,
    Arrow,
    Pen,
    Text,
    Mosaic,
    Badge,
}
impl Tool {
    pub fn label(self) -> &'static str {
        match self {
            Self::Select => "调整",
            Self::Rect => "矩形",
            Self::Ellipse => "椭圆",
            Self::Arrow => "箭头",
            Self::Pen => "画笔",
            Self::Text => "文字",
            Self::Mosaic => "马赛克",
            Self::Badge => "序号",
        }
    }
}
#[derive(Clone)]
pub struct Mark {
    pub tool: Tool,
    pub points: Vec<Pt>,
    pub color: u32,
    pub thickness: f32,
    pub mosaic: Option<Arc<RgbaImage>>,
    pub text: String,
}
/// Selection-local area that can receive paint, including GDI stroke overhang.
pub fn paint_bounds(marks: &[Mark], draft: Option<&Mark>, selection: Area) -> Option<Area> {
    marks
        .iter()
        .chain(draft)
        .filter_map(|mark| {
            let first = *mark.points.first()?;
            let last = *mark.points.last()?;
            let weight = mark.thickness.ceil() as i32;
            let (bounds, pad) = match mark.tool {
                Tool::Select => return None,
                // Font fallback and glyph overhang depend on the system font.
                Tool::Text => return Some(selection),
                Tool::Badge => (Area::between(first, first), 2 * weight + 14),
                Tool::Pen => (
                    mark.points
                        .iter()
                        .fold(Area::between(first, first), |r, &p| {
                            r.union(Area::between(p, p))
                        }),
                    weight + 2,
                ),
                Tool::Arrow => (Area::between(first, last), 4 * weight + 10),
                Tool::Mosaic => (mark.mosaic_area()?, 0),
                Tool::Rect | Tool::Ellipse => (Area::between(first, last), weight + 2),
            };
            Area::new(
                bounds.x - pad,
                bounds.y - pad,
                bounds.w + 2 * pad,
                bounds.h + 2 * pad,
            )
            .intersect(selection)
        })
        .reduce(Area::union)
}
impl Mark {
    pub fn new(tool: Tool, at: Pt, color: u32, thickness: f32) -> Self {
        Self {
            tool,
            color,
            thickness,
            text: String::new(),
            mosaic: None,
            points: if tool == Tool::Pen {
                vec![at]
            } else {
                vec![at, at]
            },
        }
    }

    pub fn keep(&self) -> bool {
        let a = self.points[0];
        let b = *self.points.last().unwrap();
        let (x, y) = ((a.x - b.x).abs(), (a.y - b.y).abs());
        match self.tool {
            Tool::Rect | Tool::Ellipse | Tool::Mosaic => x >= 2 && y >= 2,
            Tool::Arrow => (x as f32).hypot(y as f32) >= 4.,
            Tool::Pen => self.points.len() >= 2,
            Tool::Text => !self.text.trim().is_empty(),
            Tool::Badge => true,
            Tool::Select => false,
        }
    }

    // Mosaic endpoints are clamped pixel positions, not the edges of a crop.
    fn mosaic_area(&self) -> Option<Area> {
        self.keep()
            .then(|| Area::between(self.points[0], *self.points.last().unwrap()))
    }

    pub fn update_mosaic(&mut self, frozen: &RgbaImage, selected: Area, desktop: Area) {
        let Some(area) = self.mosaic_area() else {
            self.mosaic = None;
            return;
        };
        let x = (selected.x - desktop.x + area.x) as u32;
        let y = (selected.y - desktop.y + area.y) as u32;
        let src = image::imageops::crop_imm(frozen, x, y, area.w as u32, area.h as u32);
        let mut small = image::imageops::resize(
            &*src,
            (area.w as u32 / 10).max(1),
            (area.h as u32 / 10).max(1),
            image::imageops::FilterType::Triangle,
        );
        // GDI+ accepts BGRA scanlines. Keep this exact frozen crop on the mark
        // so moving the selection does not change what its mosaic represents.
        for pixel in small.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        self.mosaic = Some(Arc::new(small));
    }
}

pub struct Engine(usize);
static ENGINE: Mutex<Weak<Engine>> = Mutex::new(Weak::new());
pub fn engine() -> Result<Arc<Engine>, String> {
    let mut weak = ENGINE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(engine) = weak.upgrade() {
        return Ok(engine);
    }
    let input = gdip::GdiplusStartupInput {
        GdiplusVersion: 1,
        SuppressExternalCodecs: 1,
        ..Default::default()
    };
    let mut token = 0;
    check(unsafe { gdip::GdiplusStartup(&mut token, &input, null_mut()) })?;
    let engine = Arc::new(Engine(token));
    *weak = Arc::downgrade(&engine);
    Ok(engine)
}
impl Drop for Engine {
    fn drop(&mut self) {
        unsafe { gdip::GdiplusShutdown(self.0) };
    }
}

fn check(status: gdip::Status) -> Result<(), String> {
    if status == gdip::Ok {
        Ok(())
    } else {
        Err(format!("绘制标注失败（GDI+ {status}）"))
    }
}

struct Handle<T> {
    ptr: *mut T,
    release: fn(*mut T),
}
impl<T> Handle<T> {
    fn new(
        create: impl FnOnce(*mut *mut T) -> gdip::Status,
        release: fn(*mut T),
    ) -> Result<Self, String> {
        let mut ptr = null_mut();
        check(create(&mut ptr))?;
        Ok(Self { ptr, release })
    }
}
impl<T> Drop for Handle<T> {
    fn drop(&mut self) {
        (self.release)(self.ptr);
    }
}

fn brush(color: u32) -> Result<Handle<gdip::GpSolidFill>, String> {
    Handle::new(
        |p| unsafe { gdip::GdipCreateSolidFill(0xff000000 | color, p) },
        |p| unsafe {
            gdip::GdipDeleteBrush(p.cast());
        },
    )
}
fn text(
    g: *mut gdip::GpGraphics,
    ink: u32,
    value: &str,
    size: f32,
    bounds: gdip::RectF,
    center: bool,
) -> Result<(), String> {
    let family = [
        windows_sys::w!("Microsoft YaHei UI"),
        windows_sys::w!("Segoe UI"),
    ]
    .into_iter()
    .find_map(|name| {
        Handle::new(
            |p| unsafe { gdip::GdipCreateFontFamilyFromName(name, null_mut(), p) },
            |p| unsafe {
                gdip::GdipDeleteFontFamily(p);
            },
        )
        .ok()
    })
    .ok_or("无法加载标注字体")?;
    let font = Handle::new(
        |p| unsafe { gdip::GdipCreateFont(family.ptr, size, 0, gdip::UnitPixel, p) },
        |p| unsafe {
            gdip::GdipDeleteFont(p);
        },
    )?;
    let format = Handle::new(
        |p| unsafe { gdip::GdipCreateStringFormat(gdip::StringFormatFlagsNoWrap, 0, p) },
        |p| unsafe {
            gdip::GdipDeleteStringFormat(p);
        },
    )?;
    unsafe {
        if center {
            check(gdip::GdipSetStringFormatAlign(
                format.ptr,
                gdip::StringAlignmentCenter,
            ))?;
            check(gdip::GdipSetStringFormatLineAlign(
                format.ptr,
                gdip::StringAlignmentCenter,
            ))?;
        }
        let s: Vec<_> = value.encode_utf16().collect();
        let ink = brush(ink)?;
        check(gdip::GdipDrawString(
            g,
            s.as_ptr(),
            s.len() as i32,
            font.ptr,
            &bounds,
            format.ptr,
            ink.ptr.cast(),
        ))
    }
}
fn point(p: Pt) -> gdip::PointF {
    gdip::PointF {
        X: p.x as f32,
        Y: p.y as f32,
    }
}
fn draw(g: *mut gdip::GpGraphics, m: &Mark) -> Result<(), String> {
    let a = m.points[0];
    let b = *m.points.last().unwrap();
    let r = Area::from_edges(a, b);
    let width = m.thickness;
    unsafe {
        match m.tool {
            Tool::Text => text(
                g,
                m.color,
                &m.text,
                12. + width * 3.,
                gdip::RectF {
                    X: a.x as f32,
                    Y: a.y as f32,
                    ..Default::default()
                },
                false,
            ),
            Tool::Badge => {
                let d = 14. + 3. * width;
                let bounds = gdip::RectF {
                    X: a.x as f32 - d / 2.,
                    Y: a.y as f32 - d / 2.,
                    Width: d,
                    Height: d,
                };
                let fill = brush(m.color)?;
                check(gdip::GdipFillEllipse(
                    g,
                    fill.ptr.cast(),
                    bounds.X,
                    bounds.Y,
                    d,
                    d,
                ))?;
                let luminance = 299 * ((m.color >> 16) & 255)
                    + 587 * ((m.color >> 8) & 255)
                    + 114 * (m.color & 255);
                text(
                    g,
                    if luminance > 140000 { 0 } else { 0xffffff },
                    &m.text,
                    d * 0.6,
                    bounds,
                    true,
                )
            }
            Tool::Mosaic => {
                let (Some(r), Some(small)) = (m.mosaic_area(), &m.mosaic) else {
                    return Ok(());
                };
                let (w, h) = (small.width() as i32, small.height() as i32);
                // PixelFormat32bppARGB as defined in GdiplusPixelformats.h.
                let format = (10
                    | 32 << 8
                    | gdip::PixelFormatAlpha
                    | gdip::PixelFormatGDI
                    | gdip::PixelFormatCanonical) as i32;
                let bitmap = Handle::new(
                    |p| gdip::GdipCreateBitmapFromScan0(w, h, w * 4, format, small.as_ptr(), p),
                    |p| {
                        gdip::GdipDisposeImage(p.cast());
                    },
                )?;
                check(gdip::GdipSetPixelOffsetMode(g, gdip::PixelOffsetModeHalf))?;
                let status = gdip::GdipDrawImageRectRectI(
                    g,
                    bitmap.ptr.cast(),
                    r.x,
                    r.y,
                    r.w,
                    r.h,
                    0,
                    0,
                    w,
                    h,
                    gdip::UnitPixel,
                    null(),
                    0,
                    null_mut(),
                );
                check(gdip::GdipSetPixelOffsetMode(
                    g,
                    gdip::PixelOffsetModeDefault,
                ))?;
                check(status)
            }
            Tool::Select => Ok(()),
            _ => {
                let pen = Handle::new(
                    |p| gdip::GdipCreatePen1(0xff000000 | m.color, width, gdip::UnitPixel, p),
                    |p| {
                        gdip::GdipDeletePen(p);
                    },
                )?;
                match m.tool {
                    Tool::Rect if r.w > 0 && r.h > 0 => {
                        check(gdip::GdipDrawRectangleI(g, pen.ptr, r.x, r.y, r.w, r.h))
                    }
                    Tool::Ellipse if r.w > 0 && r.h > 0 => {
                        check(gdip::GdipDrawEllipseI(g, pen.ptr, r.x, r.y, r.w, r.h))
                    }
                    Tool::Pen if m.points.len() > 1 => {
                        let pts: Vec<_> = m.points.iter().copied().map(point).collect();
                        check(gdip::GdipSetPenLineCap197819(
                            pen.ptr,
                            gdip::LineCapRound,
                            gdip::LineCapRound,
                            gdip::DashCapFlat,
                        ))?;
                        check(gdip::GdipSetPenLineJoin(pen.ptr, gdip::LineJoinRound))?;
                        check(gdip::GdipDrawLines(
                            g,
                            pen.ptr,
                            pts.as_ptr(),
                            pts.len() as i32,
                        ))
                    }
                    Tool::Arrow => {
                        let (dx, dy) = ((b.x - a.x) as f32, (b.y - a.y) as f32);
                        let len = dx.hypot(dy);
                        if len < 1. {
                            return Ok(());
                        }
                        let head = len.min((width * 3.5).max(12.));
                        let (ux, uy) = (dx / len, dy / len);
                        let tip = point(b);
                        let base = gdip::PointF {
                            X: tip.X - ux * head,
                            Y: tip.Y - uy * head,
                        };
                        let half = head * 0.32;
                        let triangle = [
                            tip,
                            gdip::PointF {
                                X: base.X - uy * half,
                                Y: base.Y + ux * half,
                            },
                            gdip::PointF {
                                X: base.X + uy * half,
                                Y: base.Y - ux * half,
                            },
                        ];
                        let fill = brush(m.color)?;
                        check(gdip::GdipDrawLine(
                            g, pen.ptr, a.x as f32, a.y as f32, base.X, base.Y,
                        ))?;
                        check(gdip::GdipFillPolygon(
                            g,
                            fill.ptr.cast(),
                            triangle.as_ptr(),
                            3,
                            gdip::FillModeWinding,
                        ))
                    }
                    _ => Ok(()),
                }
            }
        }
    }
}
pub fn render_at(
    base: &RgbaImage,
    marks: &[Mark],
    draft: Option<&Mark>,
    origin: Pt,
) -> Result<RgbaImage, String> {
    if marks.is_empty() && draft.is_none() {
        return Ok(base.clone());
    }
    let _engine = engine()?;
    let dib = Dib::load(base)?;
    {
        let g = Handle::new(
            |p| unsafe { gdip::GdipCreateFromHDC(dib.dc, p) },
            |p| unsafe {
                gdip::GdipDeleteGraphics(p);
            },
        )?;
        unsafe {
            check(gdip::GdipSetPageUnit(g.ptr, gdip::UnitPixel))?;
            check(gdip::GdipSetSmoothingMode(
                g.ptr,
                gdip::SmoothingModeAntiAlias,
            ))?;
            check(gdip::GdipSetInterpolationMode(
                g.ptr,
                gdip::InterpolationModeNearestNeighbor,
            ))?;
            check(gdip::GdipSetTextRenderingHint(
                g.ptr,
                gdip::TextRenderingHintAntiAliasGridFit,
            ))?;
            check(gdip::GdipTranslateWorldTransform(
                g.ptr,
                -(origin.x as f32),
                -(origin.y as f32),
                gdip::MatrixOrderPrepend,
            ))?;
        }
        for mark in marks.iter().chain(draft) {
            draw(g.ptr, mark)?;
        }
    }
    Ok(dib.image())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiny_drags_do_not_commit_annotations() {
        let at = Pt::new(10, 10);
        for tool in [Tool::Rect, Tool::Ellipse, Tool::Mosaic] {
            let mut mark = Mark::new(tool, at, COLORS[0], 4.);
            mark.points[1] = Pt::new(50, 11);
            assert!(!mark.keep());
            mark.points[1] = Pt::new(8, 8);
            assert!(mark.keep());
        }
        let mut arrow = Mark::new(Tool::Arrow, at, COLORS[0], 4.);
        arrow.points[1] = Pt::new(13, 10);
        assert!(!arrow.keep());
        arrow.points[1] = Pt::new(13, 13);
        assert!(arrow.keep());
        assert!(!Mark::new(Tool::Pen, at, COLORS[0], 4.).keep());
    }

    #[test]
    fn mosaic_caches_the_frozen_selection_with_roughly_ten_pixel_blocks() {
        let image = RgbaImage::from_pixel(80, 60, image::Rgba([10, 40, 90, 255]));
        let mut mosaic = Mark::new(Tool::Mosaic, Pt::new(1, 2), COLORS[0], 2.);
        mosaic.points[1] = Pt::new(26, 20);
        mosaic.update_mosaic(
            &image,
            Area::new(-20, 18, 48, 28),
            Area::new(-40, 10, 80, 60),
        );
        let pixels = mosaic.mosaic.unwrap();
        assert_eq!(pixels.dimensions(), (2, 1));
        assert_eq!(pixels.get_pixel(0, 0).0, [90, 40, 10, 255]);
    }
}
