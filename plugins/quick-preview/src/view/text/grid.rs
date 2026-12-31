//! Workbook and archive rows use the same virtual scrolling surface as PDF pages.
//! Short tables inside a document participate in its vertical reading flow.
use super::*;
use gpui_kit::{assets::IconName, component::ActiveTheme};
use lesportal_ui::kit_icon;

pub(super) struct Grid {
    rows: Vec<Vec<SharedString>>,
    units: Vec<f32>,
    kind: TextKind,
    numeric: Vec<bool>,
    headings: bool,
}

// Only collapse an exact, valid UTC midnight. The worksheet keeps the original
// value for the tooltip and the plain text view has its own unmodified source.
fn midnight(value: &str) -> Option<&str> {
    let (date, time) = value.split_at_checked(10)?;
    let fraction = time.strip_prefix("T00:00:00")?.strip_suffix('Z')?;
    if !fraction.is_empty() {
        let digits = fraction.strip_prefix('.')?;
        if !(1..=9).contains(&digits.len()) || !digits.bytes().all(|c| c == b'0') {
            return None;
        }
    }
    let (year, rest) = date.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    if year.len() != 4
        || month.len() != 2
        || day.len() != 2
        || !date.bytes().all(|c| c == b'-' || c.is_ascii_digit())
    {
        return None;
    }
    let year = year.parse::<u32>().ok()?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let last = match month {
        "04" | "06" | "09" | "11" => 30,
        "02" if leap => 29,
        "02" => 28,
        "01" | "03" | "05" | "07" | "08" | "10" | "12" => 31,
        _ => return None,
    };
    (year != 0 && (1..=last).contains(&day.parse::<u32>().ok()?)).then_some(date)
}

fn number(value: &str) -> bool {
    let value = value.trim();
    let n = value.strip_suffix('%').unwrap_or(value);
    n.len() <= 64 && n.parse::<f64>().is_ok_and(f64::is_finite)
}

fn archive_icon(kind: &str, name: &str) -> IconName {
    match kind {
        "文件夹" => return IconName::Folder,
        "加密文件" => return IconName::FileLock,
        _ => {}
    }
    let Some((_, ext)) = name.rsplit_once('.') else {
        return IconName::File;
    };
    match ext.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" | "png" | "bmp" | "webp" | "gif" | "svg" | "ico" => IconName::FileImage,
        "mp4" | "mov" | "mkv" | "avi" | "webm" => IconName::FilePlay,
        "mp3" | "wav" | "flac" | "aac" | "m4a" => IconName::FileMusic,
        "xlsx" | "xls" | "csv" | "tsv" => IconName::FileSpreadsheet,
        "zip" | "7z" | "rar" | "tar" | "gz" => IconName::FileArchive,
        "md" | "pdf" | "txt" | "doc" | "docx" | "rtf" | "ppt" | "pptx" => IconName::FileText,
        "js" | "ts" | "json" | "py" | "rs" | "html" | "xml" | "css" => IconName::FileCode,
        _ => IconName::File,
    }
}

impl Grid {
    pub(super) fn new(rows: Vec<Vec<String>>, kind: TextKind) -> Self {
        let excel = kind == TextKind::Office(OfficeKind::Excel);
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
        let mut units = vec![0f32; columns];
        let mut numeric = vec![false; columns];
        let mut has_text = vec![false; columns];
        let rows = rows
            .into_iter()
            .enumerate()
            .map(|(r, row)| {
                row.into_iter()
                    .enumerate()
                    .map(|(i, text)| {
                        let value = if excel {
                            midnight(&text).unwrap_or(&text)
                        } else {
                            &text
                        };
                        if ((excel && r > 1 && i > 0) || (kind == TextKind::Markdown && r > 0))
                            && !value.is_empty()
                        {
                            if number(value) {
                                numeric[i] = true;
                            } else {
                                has_text[i] = true;
                            }
                        }
                        // Bound column width; full cell values remain in the text view.
                        let chars = value
                            .chars()
                            .take(54)
                            .map(|c| if c.is_ascii() { 1 } else { 2 })
                            .sum::<usize>();
                        let width = match kind {
                            TextKind::Archive => (chars as f32).clamp(10., 50.),
                            TextKind::Office(OfficeKind::Excel) if i == 0 => (chars as f32).max(3.),
                            TextKind::Office(OfficeKind::Excel) | TextKind::Markdown => {
                                (chars as f32).clamp(8., 36.)
                            }
                            _ => (chars as f32 + 2.).clamp(11., 34.),
                        };
                        units[i] = units[i].max(width);
                        SharedString::from(text)
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        for (numeric, text) in numeric.iter_mut().zip(has_text) {
            *numeric &= !text;
        }
        // Excel supplies actual coordinates but no semantic header marker.
        // Only emphasize a textual first record above a column of numbers.
        let headings = excel
            && rows.get(1).is_some_and(|row| {
                row.iter().skip(1).filter(|v| !v.is_empty()).count() >= 2
                    && row
                        .iter()
                        .skip(1)
                        .all(|v| !number(v) && midnight(v).is_none())
                    && numeric.iter().any(|&n| n)
            });
        Self {
            rows,
            units,
            kind,
            numeric,
            headings,
        }
    }

    fn widths(&self, viewport: Pixels, scale: f32) -> (Vec<Pixels>, Pixels) {
        if self.kind == TextKind::Archive && self.units.len() == 4 {
            // Keep a stable name column even when one directory is unusually
            // long. Below the readable minimum the entire strip scrolls.
            let icon = design::DISCLOSURE_ICON_SIZE.pixels();
            let size = design::CAPTION * (7. * scale);
            let fixed = icon + size + design::FIELD_GAP.pixels() * 3.;
            let flexible = (viewport - fixed).max(design::AUXILIARY * (17. * scale));
            let folder =
                flexible * (self.units[2] / (self.units[1] + self.units[2])).clamp(0.34, 0.46);
            return (
                vec![icon, flexible - folder, folder, size],
                flexible + fixed,
            );
        }
        let excel = self.kind == TextKind::Office(OfficeKind::Excel);
        if excel || self.kind == TextKind::Markdown {
            let mut total = Pixels::ZERO;
            let mut widths: Vec<_> = self
                .units
                .iter()
                .map(|n| {
                    let width = design::AUXILIARY * (n * 0.58 * scale)
                        + design::FIELD_GAP.pixels() * 2.
                        + design::HAIRLINE.pixels();
                    total += width;
                    width
                })
                .collect();
            let start = usize::from(excel);
            if total < viewport && widths.len() > start {
                let count = (widths.len() - start) as f32;
                let mut extra = (viewport - total) / count;
                if excel {
                    extra = extra.min(design::AUXILIARY * (scale * 2.));
                }
                for width in &mut widths[start..] {
                    *width += extra;
                }
                total += extra * count;
            }
            return (widths, total);
        }
        let mut total = design::FIELD_GAP.pixels() * self.units.len().saturating_sub(1) as f32;
        let mut widths = self
            .units
            .iter()
            .map(|&n| {
                let width = design::BODY_LINE_HEIGHT * (n * 0.37 * scale);
                total += width;
                width
            })
            .collect::<Vec<_>>();
        if widths.len() > 1 && total < viewport {
            let flexible = widths.len() - 1;
            let extra = (viewport - total) / flexible as f32;
            for width in widths.iter_mut().skip(1).take(flexible) {
                *width += extra;
            }
            total = viewport;
        }
        (widths, total)
    }

    fn excel(&self, index: usize, widths: &[Pixels], scale: f32, cx: &App) -> Div {
        let heading = self.headings && index == 1;
        let mut line = design::inline_row()
            .flex_none()
            .gap_0()
            .h(design::AUXILIARY_LINE_HEIGHT * scale + design::COMPACT_INSET.pixels())
            .when(index == 0, |row| row.bg(cx.theme().muted));
        for (i, &width) in widths.iter().enumerate() {
            let value = self.rows[index].get(i).cloned().unwrap_or_default();
            let coordinate = index == 0 || i == 0;
            let content = div().w_full().min_w_0().truncate();
            let cell = div()
                .flex_none()
                .flex()
                .items_center()
                .h_full()
                .w(width)
                .px(design::FIELD_GAP);
            let cell = if coordinate {
                cell.bg(cx.theme().muted)
                    .border_r(design::HAIRLINE.pixels())
                    .border_color(cx.theme().border)
                    .child(
                        design::caption(content.text_center(), scale)
                            .text_color(cx.theme().muted_foreground)
                            .child(value),
                    )
            } else {
                let content = content.when(self.numeric[i] || number(&value), |v| v.text_right());
                let content = if heading {
                    design::emphasized_auxiliary(content, scale)
                } else {
                    design::auxiliary(content, scale)
                };
                let date = midnight(&value);
                let shown = date
                    .map(|s| SharedString::from(s.to_owned()))
                    .unwrap_or_else(|| value.clone());
                let content = content.child(shown);
                if date.is_some() || (value.len() >= 8 && value.len() as f32 >= self.units[i]) {
                    cell.child(
                        content
                            .id(("sheet-value", index * widths.len() + i))
                            .tooltip(move |w, cx| design::tooltip(value.clone(), w, cx)),
                    )
                } else {
                    cell.child(content)
                }
            };
            line = line.child(cell);
        }
        let width = widths.iter().fold(Pixels::ZERO, |n, &v| n + v);
        let row = design::field().gap_0().flex_none().w(width).child(line);
        if index == 0 || heading {
            row.border_b(design::HAIRLINE.pixels())
                .border_color(cx.theme().border)
        } else {
            row.child(design::panel_divider(cx))
        }
    }

    fn row(&self, index: usize, widths: &[Pixels], scale: f32, first: bool, cx: &App) -> Div {
        if self.kind == TextKind::Archive
            && let [kind, name, folder, size] = self.rows[index].as_slice()
            && let &[icon_width, name_width, folder_width, size_width] = widths
        {
            let cell = |width| div().w(width).flex_none().min_w_0().truncate();
            let row = design::inline_row().flex_none();
            if index == 0 {
                return row
                    .h(design::CAPTION_LINE_HEIGHT * scale + design::COMPACT_INSET.pixels())
                    .child(div().flex_none().w(icon_width))
                    .child(
                        design::emphasized_auxiliary(cell(name_width), scale).child(name.clone()),
                    )
                    .child(
                        design::emphasized_auxiliary(cell(folder_width), scale)
                            .child(folder.clone()),
                    )
                    .child(
                        design::emphasized_auxiliary(cell(size_width).text_right(), scale)
                            .child(size.clone()),
                    );
            }
            let icon = archive_icon(kind, name);
            let title = design::inline_row()
                .w(name_width)
                .flex_none()
                .child(design::auxiliary(
                    div().min_w_0().truncate().child(name.clone()),
                    scale,
                ))
                .when(kind == "加密文件", |title| {
                    title.child(design::count_badge("加密", scale, cx))
                });
            let label: SharedString = if kind == "文件夹" {
                format!("{name}，{kind}，所在目录 {folder}")
            } else {
                format!("{name}，{kind}，所在目录 {folder}，原始大小 {size}")
            }
            .into();
            // Show the parent on the first visible row and when the
            // folder changes. The tooltip and accessible label always keep it.
            let previous = self.rows[index - 1].get(2).filter(|_| !first);
            let parent = if previous == Some(folder) {
                SharedString::default()
            } else if let Some((prefix, leaf)) = folder.rsplit_once('/')
                && previous
                    .and_then(|p| p.rsplit_once('/'))
                    .is_some_and(|(p, _)| p == prefix)
            {
                format!("…/{leaf}").into()
            } else {
                folder.clone()
            };
            let item = row
                .id(("archive-entry", index))
                .h_full()
                .role(Role::ListItem)
                .aria_label(label.clone())
                .aria_position_in_set(index)
                .aria_size_of_set(self.rows.len() - 1)
                .tooltip(move |w, cx| design::tooltip(label.clone(), w, cx))
                .child(
                    design::sized_icon(kit_icon(icon), design::DISCLOSURE_ICON_SIZE)
                        .text_color(cx.theme().muted_foreground),
                )
                .child(title)
                .child(
                    design::caption(cell(folder_width), scale)
                        .text_color(cx.theme().muted_foreground)
                        .child(parent),
                )
                .child(design::caption(cell(size_width).text_right(), scale).child(size.clone()));
            return div()
                .flex_none()
                .h(design::AUXILIARY_LINE_HEIGHT * scale + design::FIELD_GAP.pixels())
                .child(item);
        }
        if self.kind == TextKind::Office(OfficeKind::Excel) {
            return self.excel(index, widths, scale, cx);
        }
        let markdown = self.kind == TextKind::Markdown;
        let mut row = design::inline_row().flex_none().items_start();
        if markdown {
            row = row
                .gap_0()
                .py(design::COMPACT_INSET)
                .when(index == 0, |row| {
                    row.bg(cx.theme().muted)
                        .border_b(design::HAIRLINE.pixels())
                        .border_color(cx.theme().border)
                });
        }
        for (i, &width) in widths.iter().enumerate() {
            let value = self.rows[index].get(i).cloned().unwrap_or_default();
            let cell = div().flex_none().w(width).min_w_0();
            let cell = if markdown {
                let cell = cell
                    .px(design::FIELD_GAP)
                    .overflow_hidden()
                    .whitespace_normal()
                    .when(self.numeric[i], |cell| cell.text_right())
                    .child(value);
                if index == 0 {
                    design::emphasized_auxiliary(cell, scale)
                } else {
                    design::auxiliary(cell, scale)
                }
            } else {
                design::body(cell.child(value), scale)
            };
            row = row.child(cell);
        }
        row
    }

    pub(super) fn inline(
        &self,
        index: usize,
        generation: u64,
        width: Pixels,
        scale: f32,
        cx: &App,
    ) -> AnyElement {
        let (widths, total) = self.widths(width, scale);
        let mut table = design::field()
            .w(total)
            .flex_none()
            .when(self.kind == TextKind::Markdown, |table| table.gap_0());
        for i in 0..self.rows.len() {
            if self.kind == TextKind::Markdown && i > 1 {
                table = table.child(design::panel_divider(cx));
            }
            table = table.child(self.row(i, &widths, scale, false, cx));
        }
        ScrollContainer::horizontal(
            div()
                .id((
                    "preview-grid",
                    generation.wrapping_mul(4096).wrapping_add(index as u64),
                ))
                .w_full()
                .child(table),
        )
        .with_scrollbar()
        .into_any_element()
    }
}

impl SourceView {
    pub(super) fn sheet(
        &self,
        grid: &Grid,
        viewport: Pixels,
        generation: u64,
        cx: &mut Context<Preview>,
    ) -> AnyElement {
        if grid.rows.is_empty() || viewport <= Pixels::ZERO {
            return div().into_any_element();
        }
        let (widths, total) = grid.widths(
            (viewport - design::SCROLL_GUTTER.pixels()).max(Pixels::ZERO),
            self.scale,
        );
        let header = grid.row(0, &widths, self.scale, true, cx);
        let render = cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
            let Body::Text(view) = &this.body else {
                return Vec::new();
            };
            let [Block::Grid(grid)] = view.blocks.as_slice() else {
                return Vec::new();
            };
            if this.generation != generation {
                return Vec::new();
            }
            let first = range.start;
            range
                .map(|i| grid.row(i + 1, &widths, view.scale, i == first, cx))
                .collect::<Vec<_>>()
        });
        let list =
            uniform_list(("preview-rows", generation), grid.rows.len() - 1, render).size_full();
        let body = ScrollContainer::uniform_list(list, &self.sheet_scroll).with_scrollbar();
        let body = div().flex_1().min_h_0().child(body);
        let archive = grid.kind == TextKind::Archive;
        let body = if archive {
            body.id(("archive-list", generation))
                .role(Role::List)
                .aria_label("压缩包清单")
                .into_any_element()
        } else {
            body.into_any_element()
        };
        let strip = design::compact_field()
            .w((total + design::SCROLL_GUTTER.pixels()).max(viewport))
            .h_full()
            .min_h_0()
            .flex_none()
            .child(header)
            .when(archive, |strip| strip.child(design::panel_divider(cx)))
            .when(!archive, |strip| strip.gap_0())
            .child(body);
        ScrollContainer::horizontal(
            div()
                .id(("preview-sheet", generation))
                .size_full()
                .child(strip),
        )
        .with_scrollbar()
        .into_any_element()
    }
}
