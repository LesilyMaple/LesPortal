//! Read only document content from an in-memory snapshot. No extraction,
//! external relationships, application automation or embedded object activation.
mod archive;
mod compound;
mod excel;
mod ppt;
mod slides;
mod word;
mod xls;

use super::{Line, LineStyle, Picture, Result, Text, TextKind, picture};
use archive::Archive;
use resvg::usvg::roxmltree::{Document, Node, ParsingOptions};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OfficeKind {
    Word,
    Excel,
    Slides,
}

impl OfficeKind {
    pub fn from_extension(ext: &str) -> Option<Self> {
        Some(match ext {
            "docx" | "docm" | "dotx" | "dotm" => Self::Word,
            "xls" | "xlsx" | "xlsm" | "xltx" | "xltm" => Self::Excel,
            "ppt" | "pptx" | "pptm" | "potx" | "potm" | "ppsx" | "ppsm" => Self::Slides,
            _ => return None,
        })
    }
}

struct Page {
    label: String,
    lines: Vec<Line>,
    page: usize,
    pages: usize,
    truncated: bool,
}

struct Package<'a> {
    archive: Archive<'a>,
    images_left: usize,
    pixels_left: u64,
}

fn attr<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == name)
        .map(|a| a.value())
}

fn is(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().name() == name
}

// The unqualified numeric slide id and r:id occur on the same sldId.
fn relation_id<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    node.attributes()
        .find(|a| {
            a.name() == "id"
                && a.namespace()
                    .is_some_and(|ns| ns.ends_with("/relationships"))
        })
        .map(|a| a.value())
}

fn parse(xml: &str) -> Result<Document<'_>> {
    // The XML reader reserves space from delimiter counts before applying
    // its node limit. Also bound work on duplicate attributes/namespaces.
    if xml.len() > 16 << 20 || xml.matches("xmlns").take(2049).count() > 2048 {
        return Err("oversize");
    }
    let mut tags = 0;
    let mut equals = 0;
    let mut in_tag = false;
    let mut quote = None;
    let mut attributes = 0;
    for byte in xml.bytes() {
        if byte == b'=' {
            equals += 1;
            if equals > 600_000 {
                return Err("oversize");
            }
        }
        if byte == b'<' {
            tags += 1;
            if tags > 750_000 {
                return Err("oversize");
            }
            in_tag = true;
            quote = None;
            attributes = 0;
        } else if in_tag {
            match (quote, byte) {
                (Some(c), b) if b == c => quote = None,
                (None, b'"' | b'\'') => quote = Some(byte),
                (None, b'>') => in_tag = false,
                (None, b'=') => {
                    attributes += 1;
                    if attributes > 192 {
                        return Err("oversize");
                    }
                }
                _ => {}
            }
        }
    }
    let doc = Document::parse_with_options(
        xml,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 450_000,
            ..Default::default()
        },
    )
    .map_err(|error| match error {
        resvg::usvg::roxmltree::Error::NodesLimitReached => "oversize",
        _ => "office",
    })?;
    if doc
        .descendants()
        .any(|node| node.ancestors().nth(96).is_some())
    {
        return Err("oversize");
    }
    Ok(doc)
}

// Resolve OPC references relative to the containing part. Disallow traversal
// above the archive root and external authorities even without TargetMode.
fn target(part: &str, reference: &str) -> Option<String> {
    if reference.is_empty()
        || reference.len() > 1024
        || reference.starts_with("//")
        || reference.contains([':', '\\', '?', '#', '\0'])
    {
        return None;
    }
    let mut path = Vec::new();
    if !reference.starts_with('/') {
        path.extend(part.split('/'));
        path.pop();
    }
    for component in reference.split('/') {
        match component {
            "." | "" => {}
            ".." => {
                path.pop()?;
            }
            name => path.push(name),
        }
    }
    let path = path.join("/");
    (!path.is_empty() && path.len() <= 1024).then_some(path)
}

impl Package<'_> {
    fn xml(&mut self, name: &str) -> Result<String> {
        let data = self.archive.read(name, 16 << 20)?;
        if let Some((encoding, bom)) = encoding_rs::Encoding::for_bom(&data) {
            return encoding
                .decode_without_bom_handling_and_without_replacement(&data[bom..])
                .map(|s| s.into_owned())
                .ok_or("office");
        }
        String::from_utf8(data).map_err(|_| "office")
    }

    fn main_part(&mut self) -> Result<String> {
        if !self.archive.contains("[Content_Types].xml") {
            return Err("office");
        }
        let xml = self.xml("_rels/.rels")?;
        let doc = parse(&xml)?;
        let entry = doc
            .root_element()
            .children()
            .find(|&n| {
                is(n, "Relationship")
                    && attr(n, "Type").is_some_and(|s| s.ends_with("/officeDocument"))
                    && attr(n, "TargetMode").is_none_or(|m| m == "Internal")
            })
            .ok_or("office")?;
        target("", attr(entry, "Target").ok_or("office")?).ok_or("office")
    }

    fn relations(&mut self, part: &str) -> Result<BTreeMap<String, String>> {
        let name = match part.rsplit_once('/') {
            Some((dir, file)) => format!("{dir}/_rels/{file}.rels"),
            None => format!("_rels/{part}.rels"),
        };
        let mut links = BTreeMap::new();
        if !self.archive.contains(&name) {
            return Ok(links);
        }
        let xml = self.xml(&name)?;
        let doc = parse(&xml)?;
        for node in doc
            .root_element()
            .children()
            .filter(|&n| is(n, "Relationship"))
        {
            if attr(node, "TargetMode").is_some_and(|m| m != "Internal") {
                continue;
            }
            let Some(path) = attr(node, "Target").and_then(|s| target(part, s)) else {
                continue;
            };
            let id = attr(node, "Id").ok_or("office")?;
            if links.len() >= 8192 || id.len() > 256 {
                return Err("oversize");
            }
            if links.insert(id.to_owned(), path).is_some() {
                return Err("office");
            }
        }
        Ok(links)
    }

    fn picture(&mut self, path: &str) -> Option<Picture> {
        if self.images_left == 0 || self.pixels_left == 0 {
            return None;
        }
        self.images_left -= 1;
        let bytes = self.archive.read(path, 8 << 20).ok()?;
        let image = picture::raster(&bytes, true).ok()?;
        let pixels = u64::from(image.width) * u64::from(image.height);
        self.pixels_left = self.pixels_left.checked_sub(pixels)?;
        Some(image)
    }
}

fn read_xml(bytes: &[u8], kind: OfficeKind, page: usize) -> Result<Page> {
    let mut package = Package {
        archive: Archive::new(bytes)?,
        images_left: 12,
        pixels_left: 12 * 1024 * 1024,
    };
    let main = package.main_part()?;
    match kind {
        OfficeKind::Word => word::read(&mut package, &main, page),
        OfficeKind::Excel => excel::read(&mut package, &main, page),
        OfficeKind::Slides => slides::read(&mut package, &main, page),
    }
}

pub(super) fn read(bytes: Vec<u8>, kind: OfficeKind, page: usize) -> Result<Text> {
    let mut data = if bytes.starts_with(compound::SIGNATURE) {
        compound::read(bytes, kind, page)?
    } else {
        read_xml(&bytes, kind, page)?
    };
    if data.pages == 0 || data.page >= data.pages {
        return Err("office");
    }
    if data.lines.is_empty() {
        data.lines.push(Line {
            text: "此处没有可预览的正文。".into(),
            style: LineStyle::Normal,
        });
    }
    // The plain text view also supplies local find and selection/copy.
    let mut source = String::new();
    for line in &data.lines {
        if let LineStyle::Grid(rows) = &line.style {
            for row in rows {
                source.push_str(&row.join("\t"));
                source.push('\n');
            }
        } else {
            source.push_str(&line.text);
            source.push('\n');
        }
        if source.len() > 4 << 20 {
            return Err("oversize");
        }
    }
    if data.truncated {
        data.label.push_str(" · 仅显示部分内容");
    }
    Ok(Text {
        source,
        label: data.label,
        kind: TextKind::Office(kind),
        page: data.page,
        pages: data.pages,
        lines: data.lines,
        tokens: Vec::new(),
    })
}
