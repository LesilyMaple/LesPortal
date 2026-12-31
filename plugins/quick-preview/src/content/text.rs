use super::{Picture, Result, markup, tokens};
use encoding_rs::{Encoding, GBK, UTF_8, UTF_16BE, UTF_16LE};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    ops::Range,
    path::Path,
};

const CHUNK: usize = 128 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TextKind {
    Plain,
    Code,
    Markdown,
    Archive,
    Office(super::OfficeKind),
}

pub struct Text {
    pub source: String,
    pub label: String,
    pub kind: TextKind,
    pub page: usize,
    pub pages: usize,
    pub lines: Vec<Line>,
    pub tokens: Vec<(Range<usize>, &'static str)>,
}

pub struct Line {
    pub text: String,
    pub style: LineStyle,
}

pub enum LineStyle {
    Normal,
    Heading(u8),
    Quote,
    Code(String),
    Rule,
    Image(Option<Picture>),
    Grid(Vec<Vec<String>>),
}

fn detect(bytes: &[u8]) -> &'static Encoding {
    if let Some((encoding, _)) = Encoding::for_bom(bytes) {
        return encoding;
    }
    // Without a BOM, only guess UTF-16 when there is a strong alternating NUL
    // pattern. Avoid interpreting ordinary binary data as a text document.
    let sample = &bytes[..bytes.len().min(4096)];
    if sample.len() >= 4 {
        let even = sample.iter().step_by(2).filter(|&&b| b == 0).count();
        let odd = sample
            .iter()
            .skip(1)
            .step_by(2)
            .filter(|&&b| b == 0)
            .count();
        if odd > sample.len() / 8 && odd > even * 4 {
            return UTF_16LE;
        }
        if even > sample.len() / 8 && even > odd * 4 {
            return UTF_16BE;
        }
    }
    match std::str::from_utf8(bytes) {
        Err(error) if error.error_len().is_some() => GBK,
        _ => UTF_8,
    }
}

// Fetch the same small overlap before either edge. Adjacent pages choose the
// same break, so seeking straight to a page does not require decoding its prefix.
const OVERLAP: usize = 4096;
fn boundary(data: &[u8], offset: usize, encoding: &Encoding) -> usize {
    let start = offset - OVERLAP;
    let tail = &data[start..offset];
    if encoding == UTF_16LE || encoding == UTF_16BE {
        let unit = |bytes: &[u8]| {
            let pair = [bytes[0], bytes[1]];
            if encoding == UTF_16LE {
                u16::from_le_bytes(pair)
            } else {
                u16::from_be_bytes(pair)
            }
        };
        if let Some(i) = tail.chunks_exact(2).rposition(|pair| unit(pair) == 10) {
            return start + (i + 1) * 2;
        }
        let previous = unit(&tail[OVERLAP - 2..]);
        if (0xd800..=0xdbff).contains(&previous) || previous == 13 {
            return offset - 2;
        }
    } else if let Some(i) = tail.iter().rposition(|&b| b == b'\n') {
        return start + i + 1;
    } else if tail.last() == Some(&b'\r') {
        return offset - 1;
    } else if encoding == UTF_8 {
        let mut end = offset;
        while end > offset - 3 && data[end] & 0xc0 == 0x80 {
            end -= 1;
        }
        return end;
    } else {
        // A run of GBK lead bytes before the edge must contain complete pairs.
        let count = tail
            .iter()
            .rev()
            .take_while(|&&b| (0x81..=0xfe).contains(&b))
            .count();
        return offset - count % 2;
    }
    offset
}

pub(super) fn read(
    path: &Path,
    mut file: File,
    len: u64,
    page: usize,
    kind: TextKind,
) -> Result<Text> {
    let len = usize::try_from(len).map_err(|_| "oversize")?;
    let pages = len.div_ceil(CHUNK).max(1);
    if page >= pages {
        return Err("unavailable");
    }
    let mut sample = [0; OVERLAP];
    let head = &mut sample[..len.min(OVERLAP)];
    file.read_exact(head).map_err(|_| "unavailable")?;
    let mut encoding = detect(head);
    let bom = Encoding::for_bom(head).map(|(_, n)| n).unwrap_or_default();
    let position = page * CHUNK;
    let start = position.saturating_sub(OVERLAP);
    let end = (position + CHUNK).min(len);
    file.seek(SeekFrom::Start(start as u64))
        .map_err(|_| "unavailable")?;
    let mut data = vec![0; end - start + usize::from(end < len)];
    file.read_exact(&mut data).map_err(|_| "unavailable")?;
    drop(file);
    let decode = |encoding: &'static Encoding| {
        let from = if page == 0 {
            bom
        } else {
            boundary(&data, OVERLAP, encoding)
        };
        let to = if end == len {
            data.len()
        } else {
            boundary(&data, end - start, encoding)
        };
        encoding.decode_without_bom_handling_and_without_replacement(&data[from..to])
    };
    let mut source = if let Some(value) = decode(encoding) {
        value
    } else if bom == 0 && encoding == UTF_8 {
        encoding = GBK;
        decode(encoding).ok_or("text")?
    } else {
        return Err("text");
    }
    .into_owned();
    if source.contains('\0')
        || source
            .bytes()
            .filter(|&b| matches!(b, 0..=8 | 14..=26 | 28..=31))
            .count()
            > source.len() / 64
    {
        return Err("text");
    }
    if source.contains('\r') {
        source = source.replace("\r\n", "\n").replace('\r', "\n");
    }
    let lines = if kind == TextKind::Markdown {
        markup::blocks(path, &source)
    } else {
        Vec::new()
    };
    let tokens = if kind == TextKind::Code {
        tokens(
            &source,
            path.extension()
                .and_then(|s| s.to_str())
                .unwrap_or_default(),
        )
    } else {
        Vec::new()
    };
    Ok(Text {
        source,
        label: encoding.name().into(),
        kind,
        page,
        pages,
        lines,
        tokens,
    })
}
