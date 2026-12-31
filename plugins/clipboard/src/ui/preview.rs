//! Cache text measurements for the paged window. Image sizes never depend on
//! asynchronous thumbnail reads.
use super::*;
use crate::data::{Terms, append_ellipsis, snippet};
use gpui_kit::component::{ActiveTheme, label::Label};
use lesportal_ui::design;
use std::path::Path;

/// One width per result set. In a paged search the oldest dates may not be
/// mounted or even loaded yet. Reserve their full format from the start.
#[derive(Default)]
pub(super) struct TimeColumn {
    font: SharedString,
    scale: f32,
    dpi: f32,
    paged: bool,
    minute: i64,
    width: Pixels,
}

impl TimeColumn {
    pub(super) fn width(
        &mut self,
        rows: &[Item],
        paged: bool,
        scale: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> Pixels {
        let font = &cx.theme().font_family;
        let minute = crate::data::now_ms() / 60_000;
        // invalidate() resets the column on replacement. Reindexing pages,
        // switching selection or scrolling must not change the text measure.
        let paged = self.paged || paged;
        if &self.font == font
            && self.scale == scale
            && self.dpi == window.scale_factor()
            && self.paged == paged
            && (paged || self.minute == minute)
        {
            return self.width;
        }
        self.font = font.clone();
        self.scale = scale;
        self.dpi = window.scale_factor();
        self.paged = paged;
        self.minute = minute;
        let mut labels: Vec<_> = if paged {
            ["88 分钟前", "88 小时前", "昨天 88:88", "8888-88-88"]
                .into_iter()
                .map(String::from)
                .collect()
        } else {
            rows.iter()
                .map(|item| placement::relative_time(item.copied_ms))
                .collect()
        };
        labels.sort_unstable();
        labels.dedup();
        let mut widest = px(0.);
        for text in labels {
            // Measure both weights in the same font as the actual timestamp.
            for selected in [false, true] {
                let label = design::caption(Label::new(text.clone()), scale);
                let width = design::window_font(div(), cx)
                    .when(selected, |slot| design::emphasized_auxiliary(slot, scale))
                    .child(label)
                    .into_any_element()
                    .layout_as_root(
                        size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                        window,
                        cx,
                    )
                    .width;
                widest = widest.max(width);
            }
        }
        self.width = (widest.ceil() + design::HAIRLINE.pixels()).max(design::CAPTION * scale * 4.);
        self.width
    }
}

/// Reserve the available text and image widths before measuring records.
/// The time column is mirrored for photos even when multi-select is enabled.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Metrics {
    scale: f32,
    text_room: Pixels,
    photo_room: Pixels,
    minimum: Pixels,
    padding: Pixels,
    compact: bool,
    time: Pixels,
    photo_limit: Pixels,
    preview_width: Pixels,
    dpi: f32,
}

#[derive(Clone, Copy)]
pub(super) struct Photo {
    pub size: Size<Pixels>,
    pub reduced: bool,
}

impl Metrics {
    pub(super) fn new(
        window: &Window,
        scale: f32,
        tools: Pixels,
        time_width: Pixels,
        cx: &App,
    ) -> Self {
        let view = window.viewport_size();
        // Match the panel margins, the row's leading inset and the viewport's
        // trailing gutter. This is also the width used to measure line breaks.
        let insets = window.pixel_snap(design::LIST_INSET.pixels()) * 2.
            + window.pixel_snap(design::CARD_PADDING.pixels())
            + window.pixel_snap(design::SCROLL_GUTTER.pixels());
        let width = (view.width - insets).max(px(1.));
        let compact = view.width < px(600.) * scale;
        let gap = if compact {
            design::GROUP_GAP
        } else {
            design::space::LG
        };
        // Size the timestamp once against the narrower text row. An image
        // mirrors this column on the left instead of reserving a badge.
        let text_width = (width - tools).max(px(1.));
        let time = window.pixel_snap(time_width.min(text_width * 0.4));
        let side = time + window.pixel_snap(gap.pixels());
        let padding = window.pixel_snap(design::ROW_PADDING_Y.pixels()) * 2.;
        // Keep the time legible even beside a tiny image at large text scales.
        let minimum = window
            .pixel_snap(design::COMPACT_RECORD_MIN_HEIGHT.pixels())
            .max(window.pixel_snap(design::CAPTION_LINE_HEIGHT * scale) + padding);
        // Two large screenshots fit below the search bar and type tabs in
        // the default panel. A taller panel can give each a little more room.
        let row_limit = (view.height * 0.36).clamp(
            design::PANEL_RESULT_HEIGHT * 2.,
            design::PANEL_RESULT_HEIGHT * 4.5,
        );
        Self {
            scale,
            text_room: (text_width - side).max(px(1.)),
            photo_room: (width - side * 2.).max(px(1.)),
            minimum,
            padding,
            compact,
            time,
            photo_limit: (row_limit - design::ROW_PADDING_Y * 2.).floor(),
            preview_width: placement::row_preview_width(window, cx),
            dpi: window.scale_factor(),
        }
    }

    pub(super) fn photo(self, item: &Item) -> Photo {
        let room = self.photo_room;
        let w = px(item.width.max(1) as f32 / self.dpi);
        let h = px(item.height.max(1) as f32 / self.dpi);
        // On small displays a panorama can be wider than the side window.
        // Keep a useful step up to the preview without shrinking small originals.
        let room = if w > self.preview_width {
            room.min(self.preview_width * 0.86)
        } else {
            room
        };
        let fit = (room / w).min(self.photo_limit / h).min(1.);
        Photo {
            size: size(w * fit, h * fit),
            reduced: fit < 1.
                || crate::data::images::row_image_size(item.width, item.height)
                    != (item.width, item.height),
        }
    }

    fn role(self, code: bool) -> design::TypographyToken {
        if code {
            design::TYPE_NAV
        } else if self.compact {
            design::TYPE_AUXILIARY
        } else {
            design::TYPE_BODY
        }
    }

    pub(super) fn same_text(self, other: Self) -> bool {
        self.scale == other.scale
            && self.text_room == other.text_room
            && self.compact == other.compact
            && self.dpi == other.dpi
    }

    pub(super) fn height(self, item: &Item, text: Option<&TextPreview>, window: &Window) -> Pixels {
        let content = if let Some(text) = text {
            let line = window.pixel_snap(self.role(text.code).line_height() * self.scale);
            line * text.lines as f32
        } else {
            window.pixel_snap(self.photo(item).size.height)
        };
        self.minimum.max(content + self.padding)
    }
}

// Use file names by default. A parent-directory match needs the path in
// the line as well, even when the matching file was beyond the first three.
fn file_names(item: &Item, query: &Terms) -> String {
    let mut line = String::new();
    for path in &item.files {
        let name = Path::new(path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(path);
        let show_path = !query.is_empty()
            && query.range(name, None).is_none()
            && query.range(path, None).is_some();
        if !line.is_empty() {
            line.push('、');
        }
        line.push_str(if show_path { path } else { name });
    }
    if item.file_count > item.files.len() {
        append_ellipsis(&mut line);
    }
    line
}

// Give common source snippets the same monospaced face as the detail editor.
// Only inspect a bounded prefix, even when the popup has the entire payload.
fn looks_like_code(text: &str) -> bool {
    let first = text[..text.floor_char_boundary(1024)].trim_start();
    first.starts_with('{') && first.contains("\":")
        || first.contains(" => ")
        || ["{\n", "{\r\n", ";\n", ";\r\n"]
            .iter()
            .any(|s| first.contains(s))
        || [
            "```",
            "#!",
            "<?",
            "fn ",
            "pub fn ",
            "let ",
            "const ",
            "function ",
            "def ",
            "class ",
            "import ",
            "use ",
            "async fn ",
            "async def ",
            "SELECT ",
            "cargo ",
            "git ",
            "npm ",
            "pip ",
            "python ",
            "export ",
        ]
        .iter()
        .any(|prefix| first.starts_with(prefix))
}

fn line_style<T: Styled>(node: T, code: bool, role: design::TypographyToken, scale: f32) -> T {
    let styled = design::text(node, role, scale);
    if code {
        design::monospaced(styled)
    } else {
        styled
    }
}

// Preserve real line breaks and indentation. Kit highlights inside a single
// wrapped label so highlighting cannot change word wrapping or the scroll area.
pub(super) fn detail_label(
    text: &SharedString,
    query: &Terms,
    can_be_code: bool,
    scale: f32,
    zoom: design::DialogZoom,
) -> Label {
    // Kit's highlighter allocates a byte-offset map for the entire label.
    // Keep full text readable on large copies without building that map each frame.
    const HIGHLIGHT_BYTES: usize = 64 * 1024;
    let mut label = Label::new(text.clone());
    if text.len() <= HIGHLIGHT_BYTES
        && let Some(hit) = query.range(text, None)
    {
        label = label.highlights(text[hit].to_owned());
    }
    let label = zoom.text(label, design::TYPE_PARAGRAPH, scale);
    if can_be_code && looks_like_code(text) {
        design::monospaced(label)
    } else {
        label
    }
    .whitespace_normal()
}

const MAX_LINES: usize = 3;

fn paragraph(text: &str) -> SharedString {
    // A final newline copied with a command should not create an empty row.
    text.trim_start_matches(['\r', '\n'])
        .trim_end()
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\t', "    ")
        .into()
}

/// The same excerpt, type and width drive both the virtual row and its label.
/// No hover or selection state participates in measurement.
pub(super) struct TextPreview {
    text: SharedString,
    hit: Option<SharedString>,
    code: bool,
    lines: usize,
    clamped: bool,
    omitted: bool,
}

impl TextPreview {
    pub(super) fn new(
        item: &Item,
        query: &Terms,
        metrics: Metrics,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let names;
        let raw = if item.kind == Kind::Files {
            names = file_names(item, query);
            names.as_str()
        } else {
            item.text.as_str()
        };
        let code = item.kind == Kind::Text && looks_like_code(raw);
        let hit = query.range(raw, None);
        let mut preview = Self {
            text: paragraph(raw),
            hit: hit
                .as_ref()
                .map(|range| paragraph(&raw[range.clone()]))
                .filter(|s| !s.is_empty()),
            code,
            lines: 1,
            clamped: false,
            omitted: item.text_omitted || item.file_count > item.files.len(),
        };
        preview.lines = preview.measure(metrics, window, cx);
        if preview.lines > MAX_LINES {
            preview.omitted = true;
            if let Some(range) = hit {
                // A hit can be on the fourth line even with a very short
                // prefix. Recenter only when the prefix through the hit does
                // not fit, and keep the omission flag for the full record.
                let mut prefix = raw[..range.end].to_owned();
                append_ellipsis(&mut prefix);
                let through_hit = paragraph(&prefix);
                let original = std::mem::replace(&mut preview.text, through_hit);
                if preview.measure(metrics, window, cx) > MAX_LINES {
                    preview.text = paragraph(&snippet(raw, range.start));
                    preview.lines = preview.measure(metrics, window, cx);
                } else {
                    preview.text = original;
                }
            }
        }
        // An ellipsis can absorb blank lines or punctuation at the cut.
        // Cache the actual visible height, independently of the clamp flag.
        if preview.lines > MAX_LINES {
            preview.clamped = true;
            preview.lines = preview.measure(metrics, window, cx).min(MAX_LINES);
        }
        preview
    }

    fn label(&self, metrics: Metrics, cx: &App) -> Label {
        let label = design::window_font(Label::new(self.text.clone()).id("excerpt"), cx);
        let label = if let Some(hit) = &self.hit {
            label.highlights(hit.clone())
        } else {
            label
        };
        line_style(label, self.code, metrics.role(self.code), metrics.scale)
            .whitespace_normal()
            .when(self.clamped, |label| {
                label.text_ellipsis().line_clamp(MAX_LINES)
            })
    }

    fn measure(&self, metrics: Metrics, window: &mut Window, cx: &mut App) -> usize {
        let width = metrics.text_room;
        let scale = metrics.scale;
        let role = metrics.role(self.code);
        // Unclipped plain text can use the shared fast path. All other
        // cases must use the same label as the row, including its highlights.
        if !self.clamped && !self.code && self.hit.is_none() && scale == 1. {
            let height =
                design::wrapped_text_height(&self.text, width, role, window.text_system(), cx);
            return (height / role.line_height()).round().max(1.) as usize;
        }
        let height = self
            .label(metrics, cx)
            .w(width)
            .into_any_element()
            .layout_as_root(
                size(AvailableSpace::Definite(width), AvailableSpace::MaxContent),
                window,
                cx,
            )
            .height;
        let line = window.pixel_snap(role.line_height() * scale);
        (height / line).round().max(1.) as usize
    }

    fn render(&self, metrics: Metrics, cx: &App) -> Label {
        self.label(metrics, cx).flex_1().min_w_0()
    }
}

fn metadata(item: &Item, query: &Terms) -> String {
    let source = item.source_label(query.phrase());
    let rich = if item.rich { " · 富文本" } else { "" };
    match item.kind {
        Kind::Text => format!("{source}{rich} · {} 字", item.char_count),
        Kind::Link => {
            let host = item.link_host.as_deref().unwrap_or("链接");
            format!("{source} · {host}{rich}")
        }
        Kind::Image => format!("{source} · {} × {}", item.width, item.height),
        Kind::Files if item.file_count > item.files.len() => {
            format!(
                "另有 {} 个文件 · {source}",
                item.file_count - item.files.len()
            )
        }
        Kind::Files => format!("{source} · {} 个文件", item.file_count),
    }
}

pub(super) fn accessible_name(item: &Item, query: &Terms) -> String {
    let text = match item.kind {
        Kind::Files => item.files.join("、"),
        Kind::Image => "图片".into(),
        _ => item.text.clone(),
    };
    let meta = metadata(item, query);
    let time = placement::local_time(item.copied_ms);
    let pinned = if item.pinned { "，已固定" } else { "" };
    format!("{text}，{meta}，复制于 {time}{pinned}")
}

pub(super) fn timestamp(
    item: &Item,
    metrics: Metrics,
    current: bool,
    highlighted: bool,
    cx: &App,
) -> Div {
    let label = Label::new(placement::relative_time(item.copied_ms)).id("time");
    div()
        .flex()
        .justify_end()
        .flex_shrink_0()
        .w(metrics.time)
        .when(current, |slot| {
            design::emphasized_auxiliary(slot, metrics.scale)
        })
        .child(
            design::metadata_caption(label, metrics.scale, highlighted, cx)
                .min_w_0()
                .truncate(),
        )
}

pub(super) fn content(
    item: &Item,
    text: Option<&TextPreview>,
    thumbnail: Option<Arc<Image>>,
    metrics: Metrics,
    height: Pixels,
    time: Div,
    cx: &App,
) -> (Div, bool) {
    let gap = if metrics.compact {
        design::GROUP_GAP
    } else {
        design::space::LG
    };
    let time_width = metrics.time;
    let row = design::inline_row()
        .gap(gap)
        .w_full()
        .h(height)
        .overflow_hidden();
    if let Some(text) = text {
        (
            row.child(text.render(metrics, cx)).child(time),
            text.omitted,
        )
    } else {
        let photo = metrics.photo(item);
        let slot =
            history_row::preview_slot(item, thumbnail, photo.size.width, photo.size.height, cx);
        let image = div()
            .flex_1()
            .min_w_0()
            .flex()
            .justify_center()
            .items_center()
            .child(slot);
        (
            row.child(div().w(time_width).flex_shrink_0())
                .child(image)
                .child(time),
            photo.reduced,
        )
    }
}
