//! Read only the requested parts of an in-memory Office package. Names are
//! package identifiers, never filesystem paths. All compressed slices are
//! checked against both the central directory and the next local header.
use super::Result;
use flate2::{Decompress, FlushDecompress, Status};
use std::collections::BTreeMap;

const INVALID: &str = "office";
const LARGE: &str = "oversize";
const LOCKED: &str = "office_locked";
const MAX_PARTS: usize = 16_384;
const MAX_NAME: usize = 1024;
const BUDGET: usize = 64 * 1024 * 1024;
const DESCRIPTOR: u16 = 1 << 3;

struct Part<'a> {
    data: &'a [u8],
    method: u16,
    size: usize,
    crc: u32,
}

pub(super) struct Archive<'a> {
    parts: BTreeMap<String, Option<Part<'a>>>,
    remaining: usize,
}

impl<'a> Archive<'a> {
    pub(super) fn new(data: &'a [u8]) -> Result<Self> {
        let (payload, mut directory, count) = directory(data)?;
        let mut headers = Vec::with_capacity(count);
        for _ in 0..count {
            headers.push(Header::parse(&mut directory)?);
        }
        if !directory.is_empty() {
            return Err(INVALID);
        }
        headers.sort_unstable_by_key(|h| h.offset);
        if headers.first().is_none_or(|h| h.offset != 0) {
            return Err(INVALID);
        }
        let mut parts = BTreeMap::new();
        for (index, header) in headers.iter().enumerate() {
            let end = headers.get(index + 1).map_or(payload.len(), |h| h.offset);
            let local = payload.get(header.offset..end).ok_or(INVALID)?;
            let part = header.local(local)?;
            let key = header.name.trim_end_matches('/').to_ascii_lowercase();
            if parts.insert(key, part).is_some() {
                return Err(INVALID);
            }
        }
        Ok(Self {
            parts,
            remaining: BUDGET,
        })
    }

    fn part(&self, name: &str) -> Option<&Part<'a>> {
        if name.len() > MAX_NAME {
            return None;
        }
        self.parts.get(&name.to_ascii_lowercase())?.as_ref()
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.part(name).is_some()
    }

    pub(super) fn read(&mut self, name: &str, limit: usize) -> Result<Vec<u8>> {
        let part = self.part(name).ok_or(INVALID)?;
        // Empty DEFLATE blocks can consume substantial input while producing
        // no bytes. Bound work on repeated reads as well as expanded data.
        let charge = part.size.max(part.data.len());
        if part.size > limit || charge > self.remaining {
            return Err(LARGE);
        }
        // Charge even repeated or failed reads. Never allocate from an
        // unbounded length reported by the file or by the inflater.
        let Part {
            data,
            method,
            size,
            crc,
        } = *part;
        self.remaining -= charge;
        let mut output = Vec::new();
        output.try_reserve_exact(size + 1).map_err(|_| LARGE)?;
        if method == 0 {
            output.extend_from_slice(data);
        } else {
            // A spare byte lets the decoder consume the end marker after the
            // exact expected output, and exposes a falsely small size.
            output.resize(size + 1, 0);
            let mut decoder = Decompress::new(false);
            let status = decoder
                .decompress(data, &mut output, FlushDecompress::Finish)
                .map_err(|_| INVALID)?;
            if status != Status::StreamEnd
                || decoder.total_in() != data.len() as u64
                || decoder.total_out() != size as u64
            {
                return Err(INVALID);
            }
            output.truncate(size);
        }
        if output.len() != size || crc32fast::hash(&output) != crc {
            return Err(INVALID);
        }
        Ok(output)
    }
}

fn take<'a>(input: &mut &'a [u8], count: usize) -> Result<&'a [u8]> {
    let (field, rest) = input.split_at_checked(count).ok_or(INVALID)?;
    *input = rest;
    Ok(field)
}

fn field<const N: usize>(bytes: &[u8], pos: usize) -> Result<[u8; N]> {
    bytes
        .get(pos..)
        .and_then(|b| b.first_chunk())
        .copied()
        .ok_or(INVALID)
}

fn short(bytes: &[u8], pos: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(field(bytes, pos)?))
}
fn word(bytes: &[u8], pos: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(field(bytes, pos)?))
}
fn long(bytes: &[u8], pos: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(field(bytes, pos)?))
}
fn length(value: u64) -> Result<usize> {
    usize::try_from(value).map_err(|_| LARGE)
}

// A comment may contain the end signature. Only accept a record whose
// declared comment ends exactly at EOF. Support single-disk ZIP32 and ZIP64.
fn directory(data: &[u8]) -> Result<(&[u8], &[u8], usize)> {
    let tail = &data[data.len().saturating_sub(22 + usize::from(u16::MAX))..];
    let end = tail
        .windows(22)
        .enumerate()
        .rev()
        .find_map(|(i, b)| {
            (b.starts_with(b"PK\x05\x06") && usize::from(short(b, 20).ok()?) == tail.len() - i - 22)
                .then_some(data.len() - tail.len() + i)
        })
        .ok_or(INVALID)?;
    let eocd = &data[end..];
    if word(eocd, 4)? != 0 || short(eocd, 8)? != short(eocd, 10)? {
        return Err(INVALID);
    }
    let mut count = u64::from(short(eocd, 10)?);
    let mut size = u64::from(word(eocd, 12)?);
    let mut offset = u64::from(word(eocd, 16)?);
    let mut boundary = end;
    if end >= 20 && data[end - 20..].starts_with(b"PK\x06\x07") {
        let locator = &data[end - 20..end];
        if word(locator, 4)? != 0 || word(locator, 16)? != 1 {
            return Err(INVALID);
        }
        boundary = length(long(locator, 8)?)?;
        let wide = data.get(boundary..end - 20).ok_or(INVALID)?;
        if !wide.starts_with(b"PK\x06\x06")
            || wide.len() < 56
            || long(wide, 4)? != (wide.len() - 12) as u64
            || long(wide, 16)? != 0
            || long(wide, 24)? != long(wide, 32)?
        {
            return Err(INVALID);
        }
        let fields = (long(wide, 32)?, long(wide, 40)?, long(wide, 48)?);
        if count != u64::from(u16::MAX) && count != fields.0
            || size != u64::from(u32::MAX) && size != fields.1
            || offset != u64::from(u32::MAX) && offset != fields.2
        {
            return Err(INVALID);
        }
        (count, size, offset) = fields;
    }
    let offset = length(offset)?;
    if count > MAX_PARTS as u64 {
        return Err(LARGE);
    }
    let central = data.get(offset..boundary).ok_or(INVALID)?;
    if count == 0 || size != central.len() as u64 || count as usize > central.len() / 46 {
        return Err(INVALID);
    }
    Ok((&data[..offset], central, count as usize))
}

// ZIP64 fields appear in this order, but only for header fields containing
// a sentinel. A small package can still have ZIP64 *local* sizes, especially
// when a writer did not yet know the size of a streamed worksheet.
fn sizes(extra: &[u8], size: u32, packed: u32, offset: u32) -> Result<(usize, usize, usize)> {
    let mut extra = extra;
    let mut wide = None;
    while !extra.is_empty() {
        let field = take(&mut extra, 4)?;
        let value = take(&mut extra, usize::from(short(field, 2)?))?;
        match short(field, 0)? {
            1 => {
                if wide.replace(value).is_some() {
                    return Err(INVALID);
                }
            }
            0x9901 | 0x0017 => return Err(LOCKED),
            _ => {}
        }
    }
    let mut wide = wide.unwrap_or_default();
    let mut resolve = |n: u32| {
        if n == u32::MAX {
            length(long(take(&mut wide, 8)?, 0)?)
        } else {
            Ok(n as usize)
        }
    };
    Ok((resolve(size)?, resolve(packed)?, resolve(offset)?))
}

struct Header<'a> {
    name: &'a str,
    offset: usize,
    flags: u16,
    method: u16,
    crc: u32,
    packed: usize,
    size: usize,
}

impl<'a> Header<'a> {
    fn parse(input: &mut &'a [u8]) -> Result<Self> {
        let h = take(input, 46)?;
        if !h.starts_with(b"PK\x01\x02") || short(h, 34)? != 0 {
            return Err(INVALID);
        }
        let flags = short(h, 8)?;
        let method = short(h, 10)?;
        if flags & 0x2041 != 0 || method == 99 {
            return Err(LOCKED);
        }
        if !matches!(method, 0 | 8) || flags & !0x080e != 0 {
            return Err(INVALID);
        }
        let len = usize::from(short(h, 28)?);
        if len > MAX_NAME {
            return Err(LARGE);
        }
        let name = std::str::from_utf8(take(input, len)?).map_err(|_| INVALID)?;
        let path = name.strip_suffix('/').unwrap_or(name);
        if name.contains(['\\', ':'])
            || name.chars().any(char::is_control)
            || path.split('/').any(|s| matches!(s, "" | "." | ".."))
        {
            return Err(INVALID);
        }
        let extra = take(input, usize::from(short(h, 30)?))?;
        take(input, usize::from(short(h, 32)?))?;
        let (size, packed, offset) = sizes(extra, word(h, 24)?, word(h, 20)?, word(h, 42)?)?;
        let attributes = word(h, 38)?;
        let mode = (attributes >> 16) & 0xf000;
        let dir = name.ends_with('/');
        let crc = word(h, 16)?;
        if (method == 0 && packed != size)
            || (dir && (size != 0 || crc != 0))
            || (attributes & 0x10 != 0 && !dir)
            || attributes & 0x400 != 0
            || (mode != 0 && mode != if dir { 0x4000 } else { 0x8000 })
        {
            return Err(INVALID);
        }
        Ok(Self {
            name,
            offset,
            flags,
            method,
            crc,
            packed,
            size,
        })
    }

    fn local(&self, mut input: &'a [u8]) -> Result<Option<Part<'a>>> {
        let h = take(&mut input, 30)?;
        if !h.starts_with(b"PK\x03\x04")
            || short(h, 6)? != self.flags
            || short(h, 8)? != self.method
            || take(&mut input, usize::from(short(h, 26)?))? != self.name.as_bytes()
        {
            return Err(INVALID);
        }
        let extra = take(&mut input, usize::from(short(h, 28)?))?;
        let (size, packed, _) = sizes(extra, word(h, 22)?, word(h, 18)?, 0)?;
        let crc = word(h, 14)?;
        let deferred = self.flags & DESCRIPTOR != 0;
        if (size != self.size && !(deferred && size == 0))
            || (packed != self.packed && !(deferred && packed == 0))
            || (crc != self.crc && !(deferred && crc == 0))
        {
            return Err(INVALID);
        }
        let data = take(&mut input, self.packed)?;
        if deferred {
            self.descriptor(input)?;
        } else if !input.is_empty() {
            return Err(INVALID);
        }
        Ok((!self.name.ends_with('/')).then_some(Part {
            data,
            method: self.method,
            size: self.size,
            crc: self.crc,
        }))
    }

    fn descriptor(&self, mut rest: &[u8]) -> Result<()> {
        // The CRC itself can be 0x08074b50. The next validated local offset
        // disambiguates the optional signature and 32/64-bit length fields.
        if matches!(rest.len(), 16 | 24) && take(&mut rest, 4)? != b"PK\x07\x08" {
            return Err(INVALID);
        }
        let (packed, size) = match rest.len() {
            12 => (u64::from(word(rest, 4)?), u64::from(word(rest, 8)?)),
            20 => (long(rest, 4)?, long(rest, 12)?),
            _ => return Err(INVALID),
        };
        if word(rest, 0)? != self.crc || packed != self.packed as u64 || size != self.size as u64 {
            return Err(INVALID);
        }
        Ok(())
    }
}
