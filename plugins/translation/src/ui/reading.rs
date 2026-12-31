//! Provider output is untrusted. Only lay out prose, list markers and headings. All
//! content stays in labels, including URLs, image references and HTML.
use gpui_kit::{Div, component::label::Label, prelude::*};
use lesportal_ui::design;

fn body(text: &str, ink: design::ColorToken) -> Label {
    design::text(Label::new(text.to_owned()), design::TYPE_READING, 1.)
        .text_color(ink.color())
        .whitespace_normal()
}

// Prefer a missed break to splitting an initial, abbreviation, decimal, or
// closing quote away from its sentence.
fn sentence_break(before: &str, mark: char, after: &str) -> bool {
    match mark {
        '。' | '！' | '？' => after.trim_start().starts_with(char::is_alphanumeric),
        '.' | '!' | '?' => {
            if !after.starts_with(' ') || !after.trim_start().starts_with(char::is_uppercase) {
                return false;
            }
            mark != '.'
                || before.split_whitespace().next_back().is_some_and(|word| {
                    word.len() >= 3
                        && word.bytes().all(|b| b.is_ascii_lowercase())
                        && !matches!(word, "etc" | "fig" | "vol" | "dept" | "approx")
                })
        }
        _ => false,
    }
}

fn plain_text(text: &str, ink: design::ColorToken) -> Div {
    const GROUP_UNITS: usize = 220;
    const MIN_TAIL_UNITS: usize = 160;

    // Preserve explicit line breaks and structured text. Bound the extra
    // layout work even if a service returns an exceptionally large reply.
    if !(GROUP_UNITS + MIN_TAIL_UNITS..=32_768).contains(&text.len())
        || text.starts_with(char::is_whitespace)
        || text.contains(['\n', '\r', '\t', '`', '~', '<', '>', '{', '}', '\\'])
        || text.contains("://")
        || text.contains("www.")
    {
        return design::field().child(body(text, ink));
    }
    // Roughly two Latin letters fit in the width of a Chinese character.
    // Group a few lines at a time and avoid leaving a very short final block.
    let units = |ch: char| if ch.is_ascii() { 1usize } else { 2 };
    let mut remaining: usize = text.chars().map(units).sum();
    let mut blocks = design::group().gap(design::space::LG);
    let mut start = 0;
    let mut width = 0;
    for (i, ch) in text.char_indices() {
        let advance = units(ch);
        remaining -= advance;
        if remaining < MIN_TAIL_UNITS {
            break;
        }
        width += advance;
        let end = i + ch.len_utf8();
        if width >= GROUP_UNITS && sentence_break(&text[..i], ch, &text[end..]) {
            blocks = blocks.child(body(text[start..end].trim_start(), ink));
            start = end;
            width = 0;
        }
    }
    blocks.child(body(text[start..].trim_start(), ink))
}

fn list_item(line: &str) -> Option<(&str, &str)> {
    let (marker, content) = line.split_once([' ', '\t'])?;
    let content = content.trim_start();
    if content.is_empty() {
        return None;
    }
    if matches!(marker, "-" | "*" | "+" | "•") {
        // Preserve signs in mathematical expressions and patch-like text.
        return Some((if marker == "*" { "•" } else { marker }, content));
    }
    let digits = marker.strip_suffix(['.', ')'])?;
    ((1..=3).contains(&digits.len()) && digits.bytes().all(|c| c.is_ascii_digit()))
        .then_some((marker, content))
}

// A bold label followed by a colon is common in translated feature lists.
// Don't split a sentence around emphasis, escaped syntax or unmatched stars.
fn heading(line: &str) -> Option<(&str, &str)> {
    let (title, rest) = line.strip_prefix("**")?.split_once("**")?;
    if title.is_empty() || title.trim() != title || title.contains(['*', '\\']) {
        return None;
    }
    let rest = rest.trim_start();
    if rest.is_empty() || title.ends_with([':', '：']) {
        Some((title, rest))
    } else {
        Some((title, rest.strip_prefix([':', '：'])?.trim_start()))
    }
}

pub(super) fn translated_text(text: &str, ink: design::ColorToken) -> Div {
    // Bound the number of elements created on each render. Keep fenced
    // examples literal, even when their contents resemble formatted text.
    if text.contains("```")
        || text.contains("~~~")
        || text.lines().nth(256).is_some()
        || !text.lines().any(|line| {
            line.trim().is_empty() || list_item(line).is_some() || heading(line).is_some()
        })
    {
        return plain_text(text, ink);
    }
    let mut blocks = design::group().gap(design::space::LG);
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let item = list_item(line);
        let content = item.map_or(line, |(_, value)| value);
        let mut block = design::compact_field().flex_1();
        let rest = if let Some((title, rest)) = heading(content) {
            block = block.child(
                design::card_title(Label::new(title.to_owned()), 1.)
                    .text_color(ink.color())
                    .whitespace_normal(),
            );
            rest
        } else {
            content
        };
        if !rest.is_empty() {
            block = block.child(body(rest, ink));
        }
        let mut row = design::inline_row().items_start().flex_none();
        if let Some((marker, _)) = item {
            row = row.child(body(marker, ink).id("marker").flex_none());
        }
        blocks = blocks.child(row.id(("translation-line", index)).child(block));
    }
    blocks
}
