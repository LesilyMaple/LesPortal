use crate::{
    geometry::{Area, Pt},
    native::Dib,
};
use image::RgbaImage;
use std::{f64::consts::PI, ptr::null_mut};
use windows_sys::Win32::{Foundation::RECT, Graphics::Gdi::*};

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
    pub thickness: i32,
    pub text: String,
}
pub const COLORS: [u32; 6] = [0xe53935, 0xffb300, 0x28a268, 0x368af2, 0xffffff, 0x161616];
/// Selection-local area that can receive paint, including GDI stroke overhang.
pub fn paint_bounds(marks: &[Mark], draft: Option<&Mark>, selection: Area) -> Option<Area> {
    marks
        .iter()
        .chain(draft)
        .filter_map(|mark| {
            let first = *mark.points.first()?;
            let last = *mark.points.last()?;
            let (bounds, pad) = match mark.tool {
                Tool::Select => return None,
                // Font fallback and glyph overhang depend on the system font.
                Tool::Text => return Some(selection),
                Tool::Badge => (Area::between(first, first), 2 * mark.thickness + 14),
                Tool::Pen => (
                    mark.points
                        .iter()
                        .fold(Area::between(first, first), |r, &p| {
                            r.union(Area::between(p, p))
                        }),
                    mark.thickness + 2,
                ),
                Tool::Arrow => (Area::between(first, last), 4 * mark.thickness + 10),
                Tool::Mosaic => (Area::between(first, last), 0),
                Tool::Rect | Tool::Ellipse => (Area::between(first, last), mark.thickness + 2),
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
fn line(dc: HDC, a: Pt, b: Pt) {
    unsafe {
        MoveToEx(dc, a.x, a.y, null_mut());
        LineTo(dc, b.x, b.y);
    }
}
fn text(dc: HDC, s: &str, at: Pt, height: i32, color: u32, center: bool) {
    let value: Vec<_> = s.encode_utf16().collect();
    unsafe {
        let font = CreateFontW(
            -height,
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            1,
            0,
            0,
            4,
            0,
            windows_sys::w!("Microsoft YaHei UI"),
        );
        let old = SelectObject(dc, font);
        SetTextColor(dc, color);
        SetBkMode(dc, TRANSPARENT as i32);
        if center {
            let mut r = RECT {
                left: at.x - height,
                top: at.y - height,
                right: at.x + height,
                bottom: at.y + height,
            };
            DrawTextW(
                dc,
                value.as_ptr(),
                value.len() as i32,
                &mut r,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        } else {
            TextOutW(dc, at.x, at.y, value.as_ptr(), value.len() as i32);
        }
        SelectObject(dc, old);
        DeleteObject(font);
    }
}
pub fn render(base: &RgbaImage, marks: &[Mark], draft: Option<&Mark>) -> Result<RgbaImage, String> {
    render_at(base, marks, draft, Pt::default())
}
/// Draw in selection coordinates onto a cropped part of its frozen image.
pub fn render_at(
    base: &RgbaImage,
    marks: &[Mark],
    draft: Option<&Mark>,
    origin: Pt,
) -> Result<RgbaImage, String> {
    if marks.is_empty() && draft.is_none() {
        return Ok(base.clone());
    }
    let dib = Dib::load(base)?;
    if origin != Pt::default()
        && unsafe { SetViewportOrgEx(dib.dc, -origin.x, -origin.y, null_mut()) } == 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    for mark in marks.iter().chain(draft) {
        let Some(&a) = mark.points.first() else {
            continue;
        };
        let b = *mark.points.last().unwrap();
        let r = Area::between(a, b);
        let col = mark.color.swap_bytes() >> 8;
        let width = mark.thickness;
        unsafe {
            let pen = CreatePen(PS_SOLID, width, col);
            let prev = SelectObject(dib.dc, pen);
            let brush = SelectObject(dib.dc, GetStockObject(NULL_BRUSH));
            match mark.tool {
                Tool::Rect => {
                    Rectangle(dib.dc, r.x, r.y, r.right(), r.bottom());
                }
                Tool::Ellipse => {
                    Ellipse(dib.dc, r.x, r.y, r.right(), r.bottom());
                }
                Tool::Arrow => {
                    line(dib.dc, a, b);
                    let angle = ((b.y - a.y) as f64).atan2((b.x - a.x) as f64);
                    for ang in [angle - PI / 6., angle + PI / 6.] {
                        let len = f64::from(width * 3 + 8);
                        line(
                            dib.dc,
                            b,
                            Pt::new(
                                b.x - (len * ang.cos()) as i32,
                                b.y - (len * ang.sin()) as i32,
                            ),
                        );
                    }
                }
                Tool::Pen => {
                    for p in mark.points.windows(2) {
                        line(dib.dc, p[0], p[1]);
                    }
                    if a == b {
                        SetPixelV(dib.dc, a.x, a.y, col);
                    }
                }
                Tool::Text => text(dib.dc, &mark.text, a, 12 + width * 3, col, false),
                Tool::Badge => {
                    let radius = 10 + width;
                    let fill = CreateSolidBrush(col);
                    let empty = SelectObject(dib.dc, fill);
                    Ellipse(
                        dib.dc,
                        a.x - radius,
                        a.y - radius,
                        a.x + radius + 1,
                        a.y + radius + 1,
                    );
                    SelectObject(dib.dc, empty);
                    DeleteObject(fill);
                    text(
                        dib.dc,
                        &mark.text,
                        a,
                        radius + 2,
                        if mark.color == 0xffffff || mark.color == 0xffb300 {
                            0
                        } else {
                            0xffffff
                        },
                        true,
                    );
                }
                Tool::Mosaic => {
                    let block = 6 + width;
                    for y in (r.y..r.bottom()).step_by(block as usize) {
                        for x in (r.x..r.right()).step_by(block as usize) {
                            let mut sum = [0u32; 3];
                            let mut count = 0;
                            for sy in y.max(origin.y)
                                ..(y + block)
                                    .min(r.bottom())
                                    .min(origin.y + base.height() as i32)
                            {
                                for sx in x.max(origin.x)
                                    ..(x + block)
                                        .min(r.right())
                                        .min(origin.x + base.width() as i32)
                                {
                                    let p = base
                                        .get_pixel((sx - origin.x) as u32, (sy - origin.y) as u32);
                                    for i in 0..3 {
                                        sum[i] += p[i] as u32;
                                    }
                                    count += 1;
                                }
                            }
                            if count > 0 {
                                let c = sum[0] / count
                                    | ((sum[1] / count) << 8)
                                    | ((sum[2] / count) << 16);
                                let f = CreateSolidBrush(c);
                                let rect = RECT {
                                    left: x,
                                    top: y,
                                    right: (x + block).min(r.right()),
                                    bottom: (y + block).min(r.bottom()),
                                };
                                FillRect(dib.dc, &rect, f);
                                DeleteObject(f);
                            }
                        }
                    }
                }
                Tool::Select => {}
            }
            SelectObject(dib.dc, brush);
            SelectObject(dib.dc, prev);
            DeleteObject(pen);
        }
    }
    Ok(dib.image())
}
