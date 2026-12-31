//! Read the main Word story. Page boundaries below are preview limits, not
//! printed page breaks. Only the requested segment resolves and decodes pictures.
use super::{Line, LineStyle, Package, Page, Result, attr, is, parse, relation_id};
use resvg::usvg::roxmltree::Node;
use std::collections::BTreeMap;

const COLUMNS: usize = 24;
const ROWS: usize = 32;

fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|n| is(*n, name))
}

fn val<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    attr(child(node, name)?, "val")
}

fn number(node: Node<'_, '_>, name: &str) -> Option<u32> {
    val(node, name)?.parse().ok()
}

// Descend through containers that expose their children as normal Word content.
// Do not visit deleted runs, field instructions, embedded objects or altChunk.
fn walk<'a, 'i>(
    node: Node<'a, 'i>,
    depth: usize,
    visit: &mut impl FnMut(Node<'a, 'i>) -> Result<()>,
) -> Result<()> {
    if depth > 32 {
        return Err("oversize");
    }
    for n in node.children().filter(Node::is_element) {
        match n.tag_name().name() {
            "sdt" | "sdtContent" | "customXml" | "smartTag" | "ins" | "moveTo" | "hyperlink"
            | "fldSimple" => walk(n, depth + 1, visit)?,
            "AlternateContent" => {
                if let Some(part) = child(n, "Choice").or_else(|| child(n, "Fallback")) {
                    walk(part, depth + 1, visit)?;
                }
            }
            "r" => {
                let hidden = child(n, "rPr")
                    .and_then(|p| child(p, "vanish"))
                    .is_some_and(|v| !matches!(attr(v, "val"), Some("0" | "false" | "off")));
                if !hidden {
                    walk(n, depth + 1, visit)?;
                }
            }
            _ => visit(n)?,
        }
    }
    Ok(())
}

fn heading(name: &str) -> Option<u8> {
    let name = name.trim().to_ascii_lowercase();
    match name.as_str() {
        "title" | "标题" => Some(1),
        "subtitle" | "副标题" => Some(2),
        _ => name
            .strip_prefix("heading")
            .or_else(|| name.strip_prefix("标题"))?
            .trim()
            .parse::<u8>()
            .ok()
            .filter(|v| (1..=9).contains(v)),
    }
}

#[derive(Default)]
struct Paragraph {
    level: Option<u8>,
    list: Option<u32>,
    indent: Option<u8>,
}

impl Paragraph {
    fn inherit(&mut self, p: Node<'_, '_>) {
        if self.level.is_none() {
            // outlineLvl 9 explicitly reverts a heading style to body text.
            self.level = number(p, "outlineLvl").map(|level| (level.min(9) + 1) as u8);
        }
        if let Some(num) = child(p, "numPr") {
            self.list = self.list.or_else(|| number(num, "numId"));
            self.indent = self
                .indent
                .or_else(|| number(num, "ilvl").map(|n| n.min(8) as u8));
        }
    }
}

#[derive(Default)]
struct Formatting {
    styles: BTreeMap<String, (Paragraph, Option<String>)>,
    levels: BTreeMap<(u32, u8), Level>,
    lists: BTreeMap<u32, u32>,
    counters: BTreeMap<u32, [Option<u32>; 9]>,
    starts: BTreeMap<(u32, u8), u32>,
}

struct Level {
    start: u32,
    format: String,
    label: String,
}

fn short(value: Option<&str>) -> Option<&str> {
    value.filter(|s| s.len() <= 256)
}

impl Formatting {
    fn parse_paragraph_styles(&mut self, xml: &str) -> Result<()> {
        let doc = parse(xml)?;
        for style in doc.root_element().children().filter(|n| is(*n, "style")) {
            let Some(id) = short(attr(style, "styleId")) else {
                continue;
            };
            let mut props = Paragraph::default();
            if let Some(p) = child(style, "pPr") {
                props.inherit(p);
            }
            props.level = props
                .level
                .or_else(|| short(val(style, "name")).and_then(heading))
                .or_else(|| heading(id));
            self.styles.insert(
                id.to_owned(),
                (props, short(val(style, "basedOn")).map(str::to_owned)),
            );
        }
        Ok(())
    }

    fn numbering(&mut self, xml: &str) -> Result<()> {
        let doc = parse(xml)?;
        for def in doc.root_element().children().filter(Node::is_element) {
            if is(def, "abstractNum") {
                let Some(id) = attr(def, "abstractNumId").and_then(|s| s.parse().ok()) else {
                    continue;
                };
                for lvl in def.children().filter(|n| is(*n, "lvl")) {
                    if let Some(index) = attr(lvl, "ilvl").and_then(|s| s.parse().ok()) {
                        self.levels.insert(
                            (id, index),
                            Level {
                                start: number(lvl, "start").unwrap_or(1),
                                format: short(val(lvl, "numFmt")).unwrap_or("bullet").into(),
                                label: short(val(lvl, "lvlText")).unwrap_or_default().into(),
                            },
                        );
                    }
                }
            } else if is(def, "num") {
                let (Some(id), Some(target)) = (
                    attr(def, "numId").and_then(|s| s.parse().ok()),
                    number(def, "abstractNumId"),
                ) else {
                    continue;
                };
                self.lists.insert(id, target);
                for lvl in def.children().filter(|n| is(*n, "lvlOverride")) {
                    if let (Some(index), Some(start)) = (
                        attr(lvl, "ilvl").and_then(|s| s.parse().ok()),
                        number(lvl, "startOverride"),
                    ) {
                        self.starts.insert((id, index), start);
                    }
                }
            }
        }
        Ok(())
    }

    fn paragraph(&self, node: Node<'_, '_>) -> Paragraph {
        let mut info = Paragraph::default();
        let Some(p) = child(node, "pPr") else {
            return info;
        };
        info.inherit(p);
        let mut style = short(val(p, "pStyle"));
        // Short, bounded inheritance also handles cycles in malformed styles.
        for _ in 0..12 {
            let Some(id) = style else { break };
            let Some((props, parent)) = self.styles.get(id) else {
                info.level = info.level.or_else(|| heading(id));
                break;
            };
            info.level = info.level.or(props.level);
            info.list = info.list.or(props.list);
            info.indent = info.indent.or(props.indent);
            style = parent.as_deref();
        }
        info
    }

    fn marker(&mut self, info: &Paragraph, out: &mut String) {
        let Some(id) = info.list.filter(|n| *n != 0) else {
            return;
        };
        let depth = info.indent.unwrap_or_default();
        let i = usize::from(depth);
        out.push_str(&"  ".repeat(i));
        let def = self.lists.get(&id).copied();
        let Some(level) = def.and_then(|d| self.levels.get(&(d, depth))) else {
            out.push_str("• ");
            return;
        };
        let counters = self.counters.entry(id).or_default();
        counters[i + 1..].fill(None);
        let start = self
            .starts
            .get(&(id, depth))
            .copied()
            .unwrap_or(level.start);
        let current = counters[i].map_or(start, |v| v.saturating_add(1));
        counters[i] = Some(current);
        match level.format.as_str() {
            "none" => (),
            "bullet" => out.push_str("• "),
            _ if level.label.len() <= 64 && level.label.contains('%') => {
                let mut chars = level.label.chars().peekable();
                while let Some(ch) = chars.next() {
                    if ch == '%'
                        && let Some(k @ 1..=9) = chars.peek().and_then(|n| n.to_digit(10))
                    {
                        chars.next();
                        let index = k as u8 - 1;
                        let n = counters[usize::from(index)].unwrap_or(1);
                        let format = def
                            .and_then(|d| self.levels.get(&(d, index)))
                            .map(|l| l.format.as_str());
                        if matches!(format, Some("lowerLetter" | "upperLetter"))
                            && (1..=26).contains(&n)
                        {
                            let base = if format == Some("lowerLetter") {
                                b'a'
                            } else {
                                b'A'
                            };
                            out.push((base + n as u8 - 1) as char);
                        } else {
                            out.push_str(&n.to_string());
                        }
                    } else {
                        out.push(ch);
                    }
                }
                out.push(' ');
            }
            _ => out.push_str(&format!("{current}. ")),
        }
    }
}

// Keep image positions in the paragraph until pagination has picked a segment.
// A table cell has no image slot, so its illustrations follow that row.
#[derive(Default)]
struct Content {
    text: String,
    images: Vec<(usize, String)>,
}

impl Content {
    fn collect(
        &mut self,
        node: Node<'_, '_>,
        fmt: &mut Formatting,
        depth: usize,
    ) -> Result<Option<u8>> {
        let info = fmt.paragraph(node);
        fmt.marker(&info, &mut self.text);
        walk(node, depth, &mut |n| {
            match n.tag_name().name() {
                "t" => self.text.push_str(n.text().unwrap_or_default()),
                "tab" | "ptab" => self.text.push('\t'),
                "br" | "cr" => self.text.push('\n'),
                "noBreakHyphen" => self.text.push('‑'),
                "drawing" | "pict" => {
                    for item in n.descendants() {
                        let id = if is(item, "blip") {
                            attr(item, "embed")
                        } else if is(item, "imagedata") {
                            relation_id(item)
                        } else {
                            None
                        };
                        if let Some(id) = id.filter(|id| id.len() <= 256) {
                            self.images.push((self.text.len(), id.to_owned()));
                        }
                    }
                }
                // Flatten nested tables inside cells, retaining the text in document order.
                "p" | "tbl" | "tr" | "tc" => {
                    if !self.text.is_empty() && !self.text.ends_with('\n') {
                        self.text.push('\n');
                    }
                    self.collect(n, fmt, depth + 1)?;
                }
                _ => (),
            }
            Ok(())
        })?;
        Ok(info.level.filter(|&n| n <= 9))
    }
}

#[derive(Default)]
struct Limits {
    blocks: usize,
    bytes: usize,
    cells: usize,
    images: usize,
}

struct Output<'a, 'z> {
    page: Page,
    limits: Limits,
    package: &'a mut Package<'z>,
    links: &'a BTreeMap<String, String>,
}

impl Output<'_, '_> {
    fn include(&mut self, bytes: usize, cells: usize, images: usize) -> bool {
        let used = &mut self.limits;
        if used.blocks == 100
            || used.bytes + bytes > 128 * 1024
            || used.cells + cells > ROWS * COLUMNS
            || used.images + images > 12
        {
            self.page.pages += 1;
            *used = Limits::default();
        }
        used.blocks += 1;
        used.bytes += bytes;
        used.cells += cells;
        used.images += images;
        self.page.page == self.page.pages - 1
    }

    fn image(&mut self, id: &str) {
        if self.include(0, 0, 1) {
            let image = self
                .links
                .get(id)
                .and_then(|path| self.package.picture(path));
            self.page.truncated |= image.is_none();
            self.page.lines.push(Line {
                text: String::new(),
                style: LineStyle::Image(image),
            });
        }
    }

    fn text(&mut self, mut text: &str, level: Option<u8>) {
        while !text.is_empty() {
            let end = text.floor_char_boundary(16 * 1024);
            if self.include(end, 0, 0) {
                self.page.lines.push(Line {
                    text: text[..end].to_owned(),
                    style: level.map_or(LineStyle::Normal, LineStyle::Heading),
                });
            }
            text = &text[end..];
        }
    }

    fn paragraph(&mut self, node: Node<'_, '_>, fmt: &mut Formatting) -> Result<()> {
        let mut content = Content::default();
        let level = content.collect(node, fmt, 0)?;
        let mut start = 0;
        for (offset, id) in content.images {
            self.text(&content.text[start..offset], level);
            self.image(&id);
            start = offset;
        }
        self.text(&content.text[start..], level);
        Ok(())
    }

    fn row(&mut self, cells: Vec<String>, first: &mut bool) {
        let bytes = cells.iter().map(String::len).sum();
        if cells.is_empty() || !self.include(bytes, cells.len(), 0) {
            return;
        }
        if !*first
            && let Some(Line {
                style: LineStyle::Grid(rows),
                ..
            }) = self.page.lines.last_mut()
            && rows.len() < ROWS
        {
            rows.push(cells);
        } else {
            self.page.lines.push(Line {
                text: String::new(),
                style: LineStyle::Grid(vec![cells]),
            });
        }
        *first = false;
    }

    fn table(&mut self, table: Node<'_, '_>, fmt: &mut Formatting) -> Result<()> {
        let mut first = true;
        walk(table, 0, &mut |row| {
            if !is(row, "tr")
                || child(row, "trPr")
                    .and_then(|props| child(props, "del"))
                    .is_some()
            {
                return Ok(());
            }
            let mut cells = Vec::new();
            let mut pictures = Vec::new();
            walk(row, 0, &mut |cell| {
                if !is(cell, "tc") {
                    return Ok(());
                }
                let mut content = Content::default();
                content.collect(cell, fmt, 0)?;
                pictures.append(&mut content.images);
                if cells.len() == COLUMNS {
                    self.row(std::mem::take(&mut cells), &mut first);
                }
                let col = cells.len();
                let mut text = content.text.as_str();
                while text.len() > 4096 {
                    let end = text.floor_char_boundary(4096);
                    cells.push(text[..end].to_owned());
                    self.row(std::mem::take(&mut cells), &mut first);
                    cells.resize(col, String::new());
                    text = &text[end..];
                }
                cells.push(text.to_owned());
                let span = child(cell, "tcPr")
                    .and_then(|p| number(p, "gridSpan"))
                    .unwrap_or(1);
                cells.resize(
                    (col + (span as usize).clamp(1, COLUMNS)).min(COLUMNS),
                    String::new(),
                );
                Ok(())
            })?;
            self.row(cells, &mut first);
            for (_, id) in pictures {
                self.image(&id);
            }
            Ok(())
        })
    }
}

pub(super) fn read(package: &mut Package<'_>, main: &str, page: usize) -> Result<Page> {
    let xml = package.xml(main)?;
    let document = parse(&xml)?;
    let root = document.root_element();
    if !is(root, "document") {
        return Err("office");
    }
    let body = child(root, "body").ok_or("office")?;
    let links = package.relations(main)?;
    let mut part = |name: &str| {
        links
            .values()
            .find(|path| path.rsplit('/').next() == Some(name))
            .map(|path| package.xml(path))
            .transpose()
    };
    let mut fmt = Formatting::default();
    if body.descendants().any(|n| is(n, "pStyle"))
        && let Some(definitions) = part("styles.xml")?
    {
        fmt.parse_paragraph_styles(&definitions)?;
    }
    if (body.descendants().any(|n| is(n, "numPr"))
        || fmt.styles.values().any(|(p, _)| p.list.is_some()))
        && let Some(numbering) = part("numbering.xml")?
    {
        fmt.numbering(&numbering)?;
    }
    let mut output = Output {
        page: Page {
            label: "Word".into(),
            lines: Vec::new(),
            page,
            pages: 1,
            truncated: false,
        },
        package,
        links: &links,
        limits: Limits::default(),
    };
    walk(body, 0, &mut |n| match n.tag_name().name() {
        "p" => output.paragraph(n, &mut fmt),
        "tbl" => output.table(n, &mut fmt),
        _ => Ok(()),
    })?;
    Ok(output.page)
}
