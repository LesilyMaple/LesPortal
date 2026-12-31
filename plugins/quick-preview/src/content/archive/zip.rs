//! Single-volume ZIP/ZIP64 directory preview. No local headers, member data,
//! extraction paths, passwords or codecs are needed for a listing.
use super::{Listing, MAX_ENTRIES, Result};
use std::{
    borrow::Cow,
    fs::File,
    io::{Read, Seek, SeekFrom},
    sync::LazyLock,
    time::{Duration, Instant},
};

const INVALID: &str = "archive";
const LARGE: &str = "archive-limit";
const VOLUME: &str = "archive-volume";
const LOCKED: &str = "archive-encrypted";
const MAX_DIRECTORY: u64 = 8 * 1024 * 1024;

pub(super) fn read(file: &mut File, len: u64, list: &mut Listing) -> Result<()> {
    let mut input = Input {
        file,
        len,
        start: Instant::now(),
    };
    let (offset, size, count) = input.directory()?;
    let mut buffer = Vec::new();
    buffer.try_reserve_exact(size).map_err(|_| LARGE)?;
    buffer.resize(size, 0);
    for (i, chunk) in buffer.chunks_mut(65536).enumerate() {
        input.read_at(offset + i as u64 * 65536, chunk)?;
    }
    let mut data = buffer.as_slice();
    for _ in 0..count {
        input.check_time()?;
        entry(&mut data, offset, list)?;
    }
    // Optional central directory digital signature (APPNOTE 4.3.13).
    if !data.is_empty()
        && (!data.starts_with(b"PK\x05\x05") || data.len() != 6 + usize::from(short(data, 4)?))
    {
        return Err(INVALID);
    }
    input.check_time()
}

struct Input<'a> {
    file: &'a mut File,
    len: u64,
    start: Instant,
}

impl Input<'_> {
    fn check_time(&self) -> Result<()> {
        if self.start.elapsed() > Duration::from_secs(2) {
            return Err(LARGE);
        }
        Ok(())
    }

    fn read_at(&mut self, at: u64, dst: &mut [u8]) -> Result<()> {
        self.check_time()?;
        if dst.len() as u64 > self.len.saturating_sub(at) {
            return Err(INVALID);
        }
        self.file.seek(SeekFrom::Start(at)).map_err(|_| INVALID)?;
        self.file.read_exact(dst).map_err(|_| INVALID)
    }

    // Adapt office/archive.rs's EOCD validation to a seekable file. Start
    // with the fixed footer; when a comment exists, scan back by at most
    // one central header at a time to avoid probing preceding member data.
    fn footer(&mut self) -> Result<(u64, [u8; 22])> {
        let limit = self.len.min(22 + u64::from(u16::MAX)) as usize;
        let mut tail = vec![0; limit];
        let mut end = limit;
        while end > 0 {
            let start = end.saturating_sub(if end == limit { 22 } else { 46 });
            let at = self.len - (limit - start) as u64;
            self.read_at(at, &mut tail[start..end])?;
            for i in (start..end.min(limit.saturating_sub(21))).rev() {
                if tail[i..].starts_with(b"PK\x05\x06")
                    && usize::from(short(&tail[i..], 20)?) == limit - i - 22
                {
                    return Ok((self.len - (limit - i) as u64, field(&tail, i)?));
                }
            }
            end = start;
        }
        Err(INVALID)
    }

    fn directory(&mut self) -> Result<(u64, usize, usize)> {
        let (end, footer) = self.footer()?;
        let mut count = u64::from(short(&footer, 10)?);
        let mut size = u64::from(word(&footer, 12)?);
        let mut offset = u64::from(word(&footer, 16)?);
        let mut boundary = end;
        let disks = [short(&footer, 4)?, short(&footer, 6)?];
        let here = short(&footer, 8)?;
        if disks.iter().any(|&d| d != 0 && d != u16::MAX)
            || (here != u16::MAX && count != u64::from(u16::MAX) && u64::from(here) != count)
        {
            return Err(VOLUME);
        }

        if offset + size != end || disks != [0, 0] {
            let at = end.checked_sub(20).ok_or(INVALID)?;
            let mut locator = [0; 20];
            self.read_at(at, &mut locator)?;
            if !locator.starts_with(b"PK\x06\x07") {
                return Err(INVALID);
            }
            if word(&locator, 4)? != 0 || word(&locator, 16)? != 1 {
                return Err(VOLUME);
            }
            boundary = long(&locator, 8)?;
            let span = at
                .checked_sub(boundary)
                .filter(|n| *n >= 56)
                .ok_or(INVALID)?;
            let mut wide = [0; 56];
            self.read_at(boundary, &mut wide)?;
            if !wide.starts_with(b"PK\x06\x06") || long(&wide, 4)? != span - 12 {
                return Err(INVALID);
            }
            if long(&wide, 16)? != 0 || long(&wide, 24)? != long(&wide, 32)? {
                return Err(VOLUME);
            }
            // ZIP64 v2 adds central-directory encryption fields (APPNOTE 7.3.4).
            if span >= 84 && short(&wide, 14)? >= 62 {
                let mut algorithm = [0; 2];
                self.read_at(boundary + 74, &mut algorithm)?;
                if algorithm != [0, 0] {
                    return Err(LOCKED);
                }
            }
            let fields = (long(&wide, 32)?, long(&wide, 40)?, long(&wide, 48)?);
            if count != u64::from(u16::MAX) && count != fields.0
                || size != u64::from(u32::MAX) && size != fields.1
                || offset != u64::from(u32::MAX) && offset != fields.2
            {
                return Err(INVALID);
            }
            (count, size, offset) = fields;
        } else if u64::from(here) != count {
            return Err(VOLUME);
        }
        if count > MAX_ENTRIES as u64 || size > MAX_DIRECTORY {
            return Err(LARGE);
        }
        if offset.checked_add(size) != Some(boundary) || count > size / 46 {
            return Err(INVALID);
        }
        Ok((offset, size as usize, count as usize))
    }
}

fn take<'a>(input: &mut &'a [u8], len: usize) -> Result<&'a [u8]> {
    let (bytes, rest) = input.split_at_checked(len).ok_or(INVALID)?;
    *input = rest;
    Ok(bytes)
}

fn field<const N: usize>(bytes: &[u8], pos: usize) -> Result<[u8; N]> {
    bytes
        .get(pos..)
        .and_then(|b| b.first_chunk())
        .copied()
        .ok_or(INVALID)
}

fn short(b: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(field(b, at)?))
}
fn word(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(field(b, at)?))
}
fn long(b: &[u8], at: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(field(b, at)?))
}

fn entry(data: &mut &[u8], boundary: u64, list: &mut Listing) -> Result<()> {
    let h = take(data, 46)?;
    if !h.starts_with(b"PK\x01\x02") {
        return Err(INVALID);
    }
    let flags = short(h, 8)?;
    if flags & 0x2000 != 0 {
        return Err(LOCKED);
    }
    let raw = take(data, usize::from(short(h, 28)?))?;
    let mut extra = take(data, usize::from(short(h, 30)?))?;
    take(data, usize::from(short(h, 32)?))?;
    let mut encrypted = flags & 0x41 != 0 || short(h, 10)? == 99;
    let mut wide = None;
    let mut unicode = None;
    let mut crc = None;
    while !extra.is_empty() {
        let block = take(&mut extra, 4)?;
        let value = take(&mut extra, usize::from(short(block, 2)?))?;
        match short(block, 0)? {
            1 => {
                if wide.replace(value).is_some() {
                    return Err(INVALID);
                }
            }
            0x9901 | 0x0017 => encrypted = true,
            0x7075 if value.len() > 5 && value[0] == 1 && unicode.is_none() => {
                if word(value, 1)? == *crc.get_or_insert_with(|| crc32fast::hash(raw)) {
                    unicode = std::str::from_utf8(&value[5..]).ok();
                }
            }
            _ => {}
        }
    }

    // ZIP64 extra values appear in order only for saturated 32/16-bit fields.
    let mut wide = wide.unwrap_or_default();
    let mut expand = |n: u32| {
        if n == u32::MAX {
            long(take(&mut wide, 8)?, 0)
        } else {
            Ok(u64::from(n))
        }
    };
    let size = expand(word(h, 24)?)?;
    let packed = expand(word(h, 20)?)?;
    let local = expand(word(h, 42)?)?;
    let disk = match short(h, 34)? {
        u16::MAX => word(wide, 0)?,
        n => u32::from(n),
    };
    if disk != 0 {
        return Err(VOLUME);
    }
    if local
        .checked_add(30)
        .and_then(|v| v.checked_add(packed))
        .is_none_or(|v| v > boundary)
    {
        return Err(INVALID);
    }

    let name = file_name(raw, flags, unicode);
    if name.is_empty() || name.contains('\0') {
        return Err(INVALID);
    }
    let attrs = word(h, 38)?;
    let dir = name.ends_with(['/', '\\']) || attrs & 0x10 != 0 || attrs >> 28 == 4;
    list.push(&name, dir, Some(size), encrypted)?;
    Ok(())
}

fn file_name<'a>(raw: &'a [u8], flags: u16, unicode: Option<&'a str>) -> Cow<'a, str> {
    if flags & 0x0800 != 0 {
        return String::from_utf8_lossy(raw);
    }
    if let Some(name) = unicode.or_else(|| std::str::from_utf8(raw).ok()) {
        return Cow::Borrowed(name);
    }
    // Untagged archives are ambiguous. Prefer legacy Chinese names on this
    // platform, then the ZIP default code page for unrecognized byte strings.
    if let Some(name) =
        encoding_rs::GB18030.decode_without_bom_handling_and_without_replacement(raw)
    {
        return name;
    }
    static CP437: LazyLock<Vec<char>> = LazyLock::new(|| {
        concat!(
            "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒ",
            "áíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐",
            "└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀",
            "αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}"
        )
        .chars()
        .collect()
    });
    Cow::Owned(
        raw.iter()
            .map(|&b| {
                if b < 128 {
                    char::from(b)
                } else {
                    CP437[usize::from(b - 128)]
                }
            })
            .collect(),
    )
}
