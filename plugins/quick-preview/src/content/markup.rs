//! Markdown is converted to inert reading blocks, never to a browser document.
use super::{Format, Line, LineStyle, Picture, format, open, picture};
use markdown::{ParseOptions, mdast::Node, to_mdast};
use std::{
    collections::HashMap,
    path::{Component, Path},
};

struct Reader<'a> {
    base: &'a Path,
    links: HashMap<String, String>,
    output: Vec<Line>,
    skipped_anchor: bool,
    remaining_cells: usize,
    remaining_images: usize,
    remaining_pixels: u64,
}

pub(super) fn blocks(path: &Path, source: &str) -> Vec<Line> {
    let raw = || {
        vec![Line {
            text: source.to_owned(),
            style: LineStyle::Code("md".into()),
        }]
    };
    // Avoid pathological nested blockquotes or list indentation on the worker stack.
    if source.lines().any(|s| {
        s.len() > 32768
            || s.chars()
                .take_while(|c| matches!(c, '>' | ' ' | '\t'))
                .count()
                > 96
    }) {
        return raw();
    }
    let Ok(root) = to_mdast(source, &ParseOptions::gfm()) else {
        return raw();
    };
    let mut reader = Reader {
        base: path.parent().unwrap_or(Path::new("")),
        links: HashMap::new(),
        output: Vec::new(),
        skipped_anchor: false,
        remaining_cells: 4096,
        remaining_images: 12,
        remaining_pixels: 3 * picture::INLINE_PIXELS,
    };
    if let Some(children) = root.children() {
        for node in children {
            if let Node::Definition(def) = node {
                reader.links.insert(def.identifier.clone(), def.url.clone());
            }
        }
        for child in children {
            reader.block(child, "", false);
            if reader.output.len() > 2048 {
                return raw();
            }
        }
    }
    if reader.output.is_empty() && !reader.skipped_anchor && !source.trim().is_empty() {
        raw()
    } else {
        reader.output
    }
}

// A standalone anchor can be an HTML block or two inline HTML tokens.
// Never match on flattened Markdown: code and escaped tags must stay visible.
fn empty_anchor(node: &Node) -> bool {
    let tags = match node {
        Node::Html(h) => h.value.trim().split_once('>'),
        Node::Paragraph(p) => match p.children.as_slice() {
            [Node::Html(open), middle @ .., Node::Html(close)]
                if middle
                    .iter()
                    .all(|n| matches!(n, Node::Text(t) if t.value.trim().is_empty())) =>
            {
                open.value
                    .strip_suffix('>')
                    .map(|s| (s, close.value.as_str()))
            }
            _ => None,
        },
        _ => None,
    };
    let Some((open, close)) = tags else {
        return false;
    };
    if !close.trim().eq_ignore_ascii_case("</a>") {
        return false;
    }
    let Some((key, value)) = open.split_once('=') else {
        return false;
    };
    let mut words = key.split_ascii_whitespace();
    let (Some(tag), Some(attr), None) = (words.next(), words.next(), words.next()) else {
        return false;
    };
    if !tag.eq_ignore_ascii_case("<a")
        || !(attr.eq_ignore_ascii_case("id") || attr.eq_ignore_ascii_case("name"))
    {
        return false;
    }
    let value = value.trim();
    match value.chars().next() {
        Some(quote @ ('"' | '\'')) => value
            .strip_prefix(quote)
            .and_then(|s| s.strip_suffix(quote))
            .is_some_and(|s| !s.trim().is_empty() && !s.contains(quote)),
        Some(_) => {
            !value.contains(['"', '\'', '<', '=', '`']) && !value.contains(char::is_whitespace)
        }
        None => false,
    }
}

impl Reader<'_> {
    fn local_image(&mut self, link: &str) -> Option<Picture> {
        if self.remaining_images == 0 || self.remaining_pixels == 0 {
            return None;
        }
        self.remaining_images -= 1;
        let relative = link.replace("%20", " ");
        let path = Path::new(&relative);
        if relative.contains(':')
            || !path
                .components()
                .all(|c| matches!(c, Component::CurDir | Component::Normal(_)))
        {
            return None;
        }
        let path = self.base.join(path);
        let kind @ (Format::Image | Format::Svg) = format(&path)? else {
            return None;
        };
        let (file, len) = open(&path).ok()?;
        let picture = picture::read(file, len, kind, true).ok()?;
        let size = u64::from(picture.width) * u64::from(picture.height);
        self.remaining_pixels = self.remaining_pixels.checked_sub(size)?;
        Some(picture)
    }

    fn push(&mut self, text: String, style: LineStyle) {
        self.output.push(Line { text, style });
    }

    fn block(&mut self, node: &Node, prefix: &str, quote: bool) {
        if self.output.len() > 2048 {
            return;
        }
        if empty_anchor(node) {
            self.skipped_anchor = true;
            return;
        }
        match node {
            Node::Heading(h) => self.push(node.to_string(), LineStyle::Heading(h.depth)),
            Node::ThematicBreak(_) => self.push(String::new(), LineStyle::Rule),
            Node::Code(block) => self.push(
                block.value.clone(),
                LineStyle::Code(block.lang.clone().unwrap_or_default()),
            ),
            Node::Html(html) => self.push(html.value.clone(), LineStyle::Code("html".into())),
            Node::Blockquote(q) => {
                for child in &q.children {
                    self.block(child, prefix, true);
                }
            }
            Node::List(list) => {
                for (index, item) in list.children.iter().enumerate() {
                    let Node::ListItem(item) = item else { continue };
                    let marker = if let Some(checked) = item.checked {
                        if checked {
                            "☑ ".into()
                        } else {
                            "☐ ".into()
                        }
                    } else if list.ordered {
                        format!("{}. ", list.start.unwrap_or(1) as usize + index)
                    } else {
                        "• ".into()
                    };
                    for (i, child) in item.children.iter().enumerate() {
                        self.block(child, if i == 0 { &marker } else { "  " }, quote);
                    }
                }
            }
            Node::Table(table) => {
                let rows = table.children.iter().filter_map(Node::children);
                // Inline grids render the full rectangle, including missing cells.
                let width = rows.clone().map(Vec::len).max().unwrap_or(0);
                let cells = width.saturating_mul(table.children.len());
                let rows = rows.map(|row| row.iter().map(Node::to_string).collect::<Vec<_>>());
                if let Some(left) = self.remaining_cells.checked_sub(cells) {
                    self.remaining_cells = left;
                    self.push(String::new(), LineStyle::Grid(rows.collect()));
                } else {
                    let text = rows
                        .map(|row| row.join("  |  "))
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.push(text, LineStyle::Normal);
                }
            }
            Node::Paragraph(p) => {
                let mut text = prefix.to_owned();
                for child in &p.children {
                    self.inline(child, &mut text, quote);
                }
                self.flush(&mut text, quote);
            }
            Node::Definition(_) => (),
            _ => self.push(node.to_string(), LineStyle::Normal),
        }
    }

    fn flush(&mut self, text: &mut String, quote: bool) {
        if !text.trim().is_empty() {
            self.push(
                std::mem::take(text),
                if quote {
                    LineStyle::Quote
                } else {
                    LineStyle::Normal
                },
            );
        }
    }

    fn inline(&mut self, node: &Node, text: &mut String, quote: bool) {
        if self.output.len() > 2048 {
            return;
        }
        match node {
            Node::Image(i) => {
                self.flush(text, quote);
                let image = self.local_image(&i.url);
                self.push(i.alt.clone(), LineStyle::Image(image));
            }
            Node::ImageReference(i) => {
                self.flush(text, quote);
                let image = self
                    .links
                    .get(&i.identifier)
                    .cloned()
                    .and_then(|url| self.local_image(&url));
                self.push(i.alt.clone(), LineStyle::Image(image));
            }
            Node::Break(_) => text.push('\n'),
            _ => {
                if let Some(children) = node.children() {
                    for child in children {
                        self.inline(child, text, quote);
                    }
                } else {
                    text.push_str(&node.to_string());
                }
            }
        }
    }
}
