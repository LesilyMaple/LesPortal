//! PowerPoint 97–2003. Follow the live persist graph ([MS-PPT] 2.1.2 and
//! 2.3) instead of scanning the stream: old edits can contain deleted text.
use super::{Line, LineStyle, Page, Result};
use std::collections::{BTreeMap, BTreeSet};

const INVALID: &str = "office";
const LARGE: &str = "oversize";
const LOCKED: &str = "office_locked";
const MAX_SLIDES: usize = 16_384;
const MAX_TEXT: usize = 512 * 1024;

// [MS-PPT] 2.13.24 RecordType.
const DOCUMENT: u16 = 0x03e8;
const SLIDE: u16 = 0x03ee;
const SLIDE_PERSIST: u16 = 0x03f3;
const SLIDE_SHOW: u16 = 0x03f9;
const DRAWING: u16 = 0x040c;
const OUTLINE_REF: u16 = 0x0f9e;
const TEXT_HEADER: u16 = 0x0f9f;
const TEXT_CHARS: u16 = 0x0fa0;
const TEXT_BYTES: u16 = 0x0fa8;
const SLIDE_LIST: u16 = 0x0ff0;
const USER_EDIT: u16 = 0x0ff5;
const CURRENT_USER: u16 = 0x0ff6;
const PERSIST_DIRECTORY: u16 = 0x1772;

fn word(data: &[u8], pos: usize) -> Result<u32> {
    let bytes = data
        .get(pos..)
        .and_then(|b| b.first_chunk())
        .ok_or(INVALID)?;
    Ok(u32::from_le_bytes(*bytes))
}

struct Record<'a> {
    flags: u16,
    kind: u16,
    data: &'a [u8],
}

struct Budget {
    records: usize,
    offsets: usize,
}

impl Budget {
    fn next<'a>(&mut self, bytes: &mut &'a [u8]) -> Result<Record<'a>> {
        self.records = self.records.checked_sub(1).ok_or(LARGE)?;
        let (h, body) = bytes.split_at_checked(8).ok_or(INVALID)?;
        let (data, rest) = body.split_at_checked(word(h, 4)? as usize).ok_or(INVALID)?;
        *bytes = rest;
        Ok(Record {
            flags: u16::from_le_bytes([h[0], h[1]]),
            kind: u16::from_le_bytes([h[2], h[3]]),
            data,
        })
    }

    fn expect<'a>(&mut self, mut bytes: &'a [u8], kind: u16, flags: u16) -> Result<&'a [u8]> {
        let rec = self.next(&mut bytes)?;
        if rec.kind != kind || rec.flags != flags {
            return Err(INVALID);
        }
        Ok(rec.data)
    }

    // Read newest to oldest. The first mapping of an ID wins. An offset
    // must point into its own edit and cannot run into a directory or edit.
    fn directory<'a>(
        &mut self,
        bytes: &'a [u8],
        current: &[u8],
    ) -> Result<BTreeMap<u32, &'a [u8]>> {
        let user = self.expect(current, CURRENT_USER, 0)?;
        match word(user, 4)? {
            0xf3d1c4df => return Err(LOCKED),
            0xe391c05f => (),
            _ => return Err(INVALID),
        }
        let mut pos = word(user, 8)? as usize;
        let mut end = bytes.len();
        let mut index = BTreeMap::new();
        for _ in 0..1024 {
            let edit = self.expect(bytes.get(pos..end).ok_or(INVALID)?, USER_EDIT, 0)?;
            if !matches!(edit.len(), 28 | 32) || word(edit, 16)? != 1 {
                return Err(INVALID);
            }
            if edit.len() == 32 && !matches!(word(edit, 28)?, 0 | u32::MAX) {
                return Err(LOCKED);
            }
            let prev = word(edit, 8)? as usize;
            let directory = word(edit, 12)? as usize;
            if prev >= directory || directory >= pos {
                return Err(INVALID);
            }
            let mut entries = self.expect(&bytes[directory..pos], PERSIST_DIRECTORY, 0)?;
            let mut seen = BTreeSet::new();
            let mut objects = Vec::new();
            while !entries.is_empty() {
                let field = word(entries, 0)?;
                let first = field & 0xfffff;
                let count = field >> 20;
                if count == 0 || first + count > 0xfffff {
                    return Err(INVALID);
                }
                self.offsets = self.offsets.checked_sub(count as usize).ok_or(LARGE)?;
                entries = &entries[4..];
                for id in first..first + count {
                    let offset = word(entries, 0)? as usize;
                    entries = &entries[4..];
                    if offset < prev || offset >= directory || !seen.insert(id) {
                        return Err(INVALID);
                    }
                    objects.push((offset, id));
                }
            }
            // A corrupt length on a live object must not include the text
            // of an adjacent object, even if that object was later removed.
            objects.sort_unstable();
            end = directory;
            for (offset, id) in objects.into_iter().rev() {
                if offset == end {
                    return Err(INVALID);
                }
                index.entry(id).or_insert(&bytes[offset..end]);
                end = offset;
            }
            if prev == 0 {
                return Ok(index);
            }
            pos = prev;
        }
        Err(LARGE)
    }
}

struct Outline<'a> {
    id: u32,
    records: &'a [u8],
}

// [MS-PPT] 2.4.14.3. Only instance zero is the slide list. The other
// instances contain masters and notes which use the same record numbers.
fn outlines<'a>(mut document: &'a [u8], budget: &mut Budget) -> Result<Vec<Outline<'a>>> {
    let mut list = None;
    while !document.is_empty() {
        let item = budget.next(&mut document)?;
        if item.kind == SLIDE_LIST && item.flags == 0xf && list.replace(item.data).is_some() {
            return Err(INVALID);
        }
    }
    let mut list = list.ok_or(INVALID)?;
    let mut slides: Vec<Outline<'a>> = Vec::new();
    while !list.is_empty() {
        let before = list.len();
        let rec = budget.next(&mut list)?;
        if rec.kind != SLIDE_PERSIST {
            continue;
        }
        if rec.data.len() != 20 {
            return Err(INVALID);
        }
        if slides.len() >= MAX_SLIDES {
            return Err(LARGE);
        }
        if let Some(prev) = slides.last_mut() {
            prev.records = &prev.records[..prev.records.len() - before];
        }
        slides.push(Outline {
            id: word(rec.data, 0)?,
            records: list,
        });
    }
    Ok(slides)
}

struct Text<'a> {
    title: bool,
    wide: bool,
    data: &'a [u8],
}

fn text<'a>(kind: u32, record: Record<'a>) -> Result<Option<Text<'a>>> {
    if !matches!(kind, 0 | 1 | 4..=8) || !matches!(record.kind, TEXT_CHARS | TEXT_BYTES) {
        return Ok(None); // In particular, never render Tx_TYPE_NOTES (2).
    }
    let wide = record.kind == TEXT_CHARS;
    if wide && record.data.len() % 2 != 0 {
        return Err(INVALID);
    }
    Ok(Some(Text {
        title: matches!(kind, 0 | 6),
        wide,
        data: record.data,
    }))
}

struct Slide<'a> {
    page: Page,
    placeholders: Vec<Option<Text<'a>>>,
    remaining: usize,
}

impl<'a> Slide<'a> {
    fn placeholders(&mut self, mut records: &'a [u8], budget: &mut Budget) -> Result<()> {
        let mut pending = None;
        while !records.is_empty() {
            let rec = budget.next(&mut records)?;
            if rec.kind == TEXT_HEADER {
                if self.placeholders.len() >= 8 {
                    return Err(INVALID);
                }
                self.placeholders.push(None);
                pending = Some(word(rec.data, 0)?);
            } else if let Some(kind) = pending.take() {
                *self.placeholders.last_mut().ok_or(INVALID)? = text(kind, rec)?;
            }
        }
        Ok(())
    }

    fn textbox(&mut self, mut bytes: &'a [u8], budget: &mut Budget) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let head = budget.next(&mut bytes)?;
        let body = match head.kind {
            OUTLINE_REF => {
                let index = word(head.data, 0)? as usize;
                self.placeholders.get_mut(index).and_then(Option::take)
            }
            TEXT_HEADER if !bytes.is_empty() => {
                text(word(head.data, 0)?, budget.next(&mut bytes)?)?
            }
            _ => None,
        };
        let Some(body) = body else { return Ok(()) };
        if self.page.lines.len() >= 256 || self.remaining == 0 {
            self.page.truncated = true;
            return Ok(());
        }
        // TextBytesAtom is UTF-16 with all high bytes omitted, not ANSI.
        let width = if body.wide { 2 } else { 1 };
        let units = body.data.chunks_exact(width).map(|b| {
            if body.wide {
                u16::from_le_bytes([b[0], b[1]])
            } else {
                u16::from(b[0])
            }
        });
        let limit = self.remaining.min(32 * 1024);
        let mut value = String::new();
        // Invalid control-only data must not evade the per-box work bound.
        let units_limit = 64 * 1024;
        self.page.truncated |= units.len() > units_limit;
        for ch in char::decode_utf16(units.take(units_limit)) {
            let ch = match ch.unwrap_or(char::REPLACEMENT_CHARACTER) {
                '\r' | '\u{b}' => '\n',
                c @ ('\t' | '\n') => c,
                c if c.is_control() => continue,
                c => c,
            };
            if value.len() + ch.len_utf8() > limit {
                self.page.truncated = true;
                break;
            }
            value.push(ch);
        }
        self.remaining -= value.len();
        if !value.trim().is_empty() {
            self.page.lines.push(Line {
                text: value,
                style: if body.title {
                    LineStyle::Heading(1)
                } else {
                    LineStyle::Normal
                },
            });
        }
        Ok(())
    }

    // [MS-ODRAW] 2.2.14–17. The first shape owns a group's flags; a
    // hidden/deleted group suppresses every nested shape, including tables.
    fn group(&mut self, mut records: &'a [u8], depth: usize, budget: &mut Budget) -> Result<()> {
        if depth > 32 {
            return Err(LARGE);
        }
        let mut first = true;
        while !records.is_empty() {
            let rec = budget.next(&mut records)?;
            if rec.kind == 0xf003 {
                self.group(rec.data, depth + 1, budget)?;
            } else if rec.kind == 0xf004 {
                let mut shape = rec.data;
                let mut textbox = None;
                let mut flags = None;
                let mut hidden = false;
                while !shape.is_empty() {
                    let item = budget.next(&mut shape)?;
                    match item.kind {
                        0xf00a => flags = Some(word(item.data, 4)?),
                        0xf00b | 0xf121 | 0xf122 => {
                            let size = usize::from(item.flags >> 4) * 6;
                            for opt in item.data.get(..size).ok_or(INVALID)?.chunks_exact(6) {
                                if u16::from_le_bytes([opt[0], opt[1]]) & 0x3fff == 0x03bf {
                                    let bits = word(opt, 2)?;
                                    hidden |= bits & (bits >> 16) & 0x102 != 0;
                                }
                            }
                        }
                        0xf00d => textbox = Some(item.data),
                        _ => (),
                    }
                }
                let flags = flags.ok_or(INVALID)?;
                hidden |= flags & (0x8 | 0x10 | 0x400) != 0;
                if first && hidden {
                    return Ok(());
                }
                if !hidden
                    && flags & 1 == 0
                    && let Some(data) = textbox
                {
                    self.textbox(data, budget)?;
                }
            }
            first = false;
        }
        Ok(())
    }
}

pub(super) fn read(bytes: &[u8], current: &[u8], page: usize) -> Result<Page> {
    let mut budget = Budget {
        records: 250_000,
        offsets: 131_072,
    };
    let directory = budget.directory(bytes, current)?;
    let document = budget.expect(directory.get(&1).ok_or(INVALID)?, DOCUMENT, 0xf)?;
    let slides = outlines(document, &mut budget)?;
    let pages = slides.len();
    let page = page.min(pages.saturating_sub(1));
    let selected = slides.get(page).ok_or(INVALID)?;
    let mut records = budget.expect(directory.get(&selected.id).ok_or(INVALID)?, SLIDE, 0xf)?;
    let mut output = Slide {
        page: Page {
            label: "PowerPoint".into(),
            lines: Vec::new(),
            page,
            pages,
            truncated: false,
        },
        placeholders: Vec::new(),
        remaining: MAX_TEXT,
    };
    let mut drawing = None;
    while !records.is_empty() {
        let rec = budget.next(&mut records)?;
        match rec.kind {
            SLIDE_SHOW => {
                if rec.data.len() != 16 {
                    return Err(INVALID);
                }
                if rec.data[10] & 4 != 0 {
                    output.page.lines.push(Line {
                        text: "此幻灯片已隐藏。".into(),
                        style: LineStyle::Normal,
                    });
                    return Ok(output.page);
                }
            }
            DRAWING => {
                if drawing.replace(rec.data).is_some() {
                    return Err(INVALID);
                }
            }
            _ => (),
        }
    }
    output.placeholders(selected.records, &mut budget)?;
    let mut dg = drawing.ok_or(INVALID)?;
    let mut container = budget.next(&mut dg)?;
    if container.kind != 0xf002 {
        return Err(INVALID);
    }
    // The first group is the live shape tree. The rest may include the
    // background and deletedShapes, which must never contribute text.
    while !container.data.is_empty() {
        let rec = budget.next(&mut container.data)?;
        if rec.kind == 0xf003 {
            output.group(rec.data, 0, &mut budget)?;
            break;
        }
    }
    Ok(output.page)
}
