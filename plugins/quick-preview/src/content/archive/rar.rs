//! RAR 4.x and 5.x directory walk. Read only declared headers, without
//! buffering across a header boundary. Skip file and service data by seeking.
use super::{Listing, MAX_ENTRIES, Result};
use std::{
    borrow::Cow,
    fs::File,
    io::{Read, Seek, SeekFrom},
    time::{Duration, Instant},
};

const INVALID: &str = "archive";
const LARGE: &str = "archive-limit";
const VOLUME: &str = "archive-volume";
const LOCKED: &str = "archive-encrypted";
const HEADER_BUDGET: usize = 8 * 1024 * 1024;

pub(super) fn read(file: &mut File, len: u64, list: &mut Listing) -> Result<()> {
    file.rewind().map_err(|_| INVALID)?;
    let mut input = Input {
        file,
        left: len,
        budget: HEADER_BUDGET,
        start: Instant::now(),
    };
    let mut signature = [0; 7];
    input.read(&mut signature)?;
    let modern = match &signature {
        b"Rar!\x1a\x07\x00" => false,
        b"Rar!\x1a\x07\x01" => {
            let mut last = [0];
            input.read(&mut last)?;
            if last != [0] {
                return Err(INVALID);
            }
            true
        }
        _ => return Err(INVALID),
    };
    let mut header = Vec::new();
    // Listing::push caps file entries. Bound non-file blocks too, including
    // ACLs, recovery data and comments.
    for index in 0..(MAX_ENTRIES * 4 + 16) {
        let packed = if modern {
            input.rar5(index == 0, &mut header, list)?
        } else {
            input.rar4(index == 0, &mut header, list)?
        };
        input.check_time()?;
        let Some(packed) = packed else { return Ok(()) };
        if packed > 0 {
            input.left = input.left.checked_sub(packed).ok_or(INVALID)?;
            input
                .file
                .seek(SeekFrom::Start(len - input.left))
                .map_err(|_| INVALID)?;
        }
        // Early versions of the 4.x layout did not require an end marker.
        if !modern && input.left == 0 {
            return input.check_time();
        }
    }
    Err(LARGE)
}

struct Input<'a> {
    file: &'a mut File,
    left: u64,
    budget: usize,
    start: Instant,
}

impl Input<'_> {
    fn check_time(&self) -> Result<()> {
        if self.start.elapsed() > Duration::from_secs(2) {
            return Err(LARGE);
        }
        Ok(())
    }

    fn read(&mut self, bytes: &mut [u8]) -> Result<()> {
        self.check_time()?;
        self.left = self.left.checked_sub(bytes.len() as u64).ok_or(INVALID)?;
        self.budget = self.budget.checked_sub(bytes.len()).ok_or(LARGE)?;
        self.file.read_exact(bytes).map_err(|_| INVALID)
    }

    // https://www.rarlab.com/technote.htm
    fn rar5(
        &mut self,
        first: bool,
        header: &mut Vec<u8>,
        list: &mut Listing,
    ) -> Result<Option<u64>> {
        let mut checksum = [0; 4];
        self.read(&mut checksum)?;
        // The CRC includes the encoded length itself. Unlike other vints the
        // header length is limited to three bytes, including any padding.
        let mut size = [0; 3];
        let mut n = 0;
        loop {
            self.read(&mut size[n..=n])?;
            n += 1;
            if size[n - 1] & 0x80 == 0 {
                break;
            }
            if n == size.len() {
                return Err(LARGE);
            }
        }
        let length = vint(&mut &size[..n])? as usize;
        header.resize(length, 0);
        self.read(header)?;
        let mut crc = crc32fast::Hasher::new();
        crc.update(&size[..n]);
        crc.update(header);
        if crc.finalize() != u32::from_le_bytes(checksum) {
            return Err(INVALID);
        }

        let mut fields = header.as_slice();
        let kind = vint(&mut fields)?;
        let flags = vint(&mut fields)?;
        if first && kind == 4 {
            return Err(LOCKED);
        }
        if first != (kind == 1) {
            return Err(INVALID);
        }
        if flags & 0x18 != 0 {
            return Err(VOLUME);
        }
        let extra = if flags & 1 != 0 {
            vint(&mut fields)?
        } else {
            0
        };
        let packed = if flags & 2 != 0 {
            vint(&mut fields)?
        } else {
            0
        };
        let end = fields
            .len()
            .checked_sub(usize::try_from(extra).map_err(|_| INVALID)?)
            .ok_or(INVALID)?;
        let (mut fields, extra) = fields.split_at(end);
        match kind {
            1 => {
                if vint(&mut fields)? & 3 != 0 {
                    return Err(VOLUME);
                }
            }
            2 => file5(fields, extra, list)?,
            3 => {} // Service data must never appear as an ordinary file.
            5 => {
                if vint(&mut fields)? & 1 != 0 {
                    return Err(VOLUME);
                }
                return Ok(None);
            }
            _ if flags & 4 != 0 => {}
            _ => return Err(INVALID),
        }
        Ok(Some(packed))
    }

    fn rar4(
        &mut self,
        first: bool,
        header: &mut Vec<u8>,
        list: &mut Listing,
    ) -> Result<Option<u64>> {
        header.resize(7, 0);
        self.read(header)?;
        let kind = header[2];
        let flags = word(header, 3)?;
        let length = usize::from(word(header, 5)?);
        if length < 7 || first != (kind == 0x73) {
            return Err(INVALID);
        }
        header.resize(length, 0);
        self.read(&mut header[7..])?;
        // Old embedded comments have their own checksums.
        let checked = match kind {
            0x73 if flags & 2 != 0 => 13,
            0x75 => 13,
            0x74 if flags & 8 != 0 => name4(header, flags)?.1,
            _ => length,
        };
        if crc32fast::hash(header.get(2..checked).ok_or(INVALID)?) as u16 != word(header, 0)? {
            return Err(INVALID);
        }
        match kind {
            0x73 if length < 13 => Err(INVALID),
            0x73 if flags & 0x80 != 0 => Err(LOCKED),
            0x73 if flags & 1 != 0 => Err(VOLUME),
            0x73 => Ok(Some(0)),
            0x74 | 0x7a => {
                if flags & 3 != 0 {
                    return Err(VOLUME);
                }
                let mut packed = u64::from(dword(header, 7)?);
                let mut size = u64::from(dword(header, 11)?);
                let large = flags & 0x100 != 0;
                if large {
                    packed |= u64::from(dword(header, 32)?) << 32;
                    size |= u64::from(dword(header, 36)?) << 32;
                }
                let (raw, _) = name4(header, flags)?;
                if kind == 0x74 {
                    let name = decode4(raw, flags & 0x200 != 0)?;
                    let dir = flags & 0xe0 == 0xe0 || (header[24] < 20 && header[28] & 0x10 != 0);
                    let unknown = if large { u64::MAX } else { u64::from(u32::MAX) };
                    list.push(
                        &name,
                        dir,
                        (size != unknown).then_some(size),
                        flags & 4 != 0,
                    )?;
                }
                Ok(Some(packed))
            }
            0x7b if flags & 1 != 0 => Err(VOLUME),
            0x7b => Ok(None),
            0x77 | 0x78 => Ok(Some(u64::from(dword(header, 7)?))),
            _ if flags & 0x8000 != 0 => Ok(Some(u64::from(dword(header, 7)?))),
            0x75 | 0x76 | 0x79 => Ok(Some(0)),
            _ if flags & 0x4000 != 0 => Ok(Some(0)),
            _ => Err(INVALID),
        }
    }
}

fn take<'a>(data: &mut &'a [u8], count: usize) -> Result<&'a [u8]> {
    let (bytes, rest) = data.split_at_checked(count).ok_or(INVALID)?;
    *data = rest;
    Ok(bytes)
}

fn vint(data: &mut &[u8]) -> Result<u64> {
    let mut value = 0;
    for shift in (0..=63).step_by(7) {
        let byte = take(data, 1)?[0];
        if shift == 63 && byte > 1 {
            return Err(INVALID);
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(INVALID)
}

fn record<'a>(data: &mut &'a [u8]) -> Result<&'a [u8]> {
    let size = usize::try_from(vint(data)?).map_err(|_| INVALID)?;
    take(data, size)
}

fn file5(mut fields: &[u8], mut extra: &[u8], list: &mut Listing) -> Result<()> {
    let flags = vint(&mut fields)?;
    let size = vint(&mut fields)?;
    vint(&mut fields)?; // Attributes.
    take(&mut fields, (flags & 6).count_ones() as usize * 4)?; // Optional mtime and CRC.
    vint(&mut fields)?; // Compression information.
    vint(&mut fields)?; // Host OS.
    let name = std::str::from_utf8(record(&mut fields)?).map_err(|_| INVALID)?;
    let mut encrypted = false;
    let mut records = 0;
    while !extra.is_empty() {
        records += 1;
        if records > 1024 {
            return Err(LARGE);
        }
        let mut item = record(&mut extra)?;
        encrypted |= vint(&mut item)? == 1;
    }
    list.push(
        name,
        flags & 1 != 0,
        (flags & 8 == 0).then_some(size),
        encrypted,
    )
}

fn word(data: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(
        *data
            .get(at..)
            .and_then(|s| s.first_chunk())
            .ok_or(INVALID)?,
    ))
}

fn dword(data: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        *data
            .get(at..)
            .and_then(|s| s.first_chunk())
            .ok_or(INVALID)?,
    ))
}

fn name4(header: &[u8], flags: u16) -> Result<(&[u8], usize)> {
    let start = if flags & 0x100 != 0 { 40 } else { 32 };
    let end = start + usize::from(word(header, 26)?);
    Ok((header.get(start..end).ok_or(INVALID)?, end))
}

fn decode4(raw: &[u8], unicode: bool) -> Result<Cow<'_, str>> {
    let raw = if unicode && let Some(end) = raw.iter().position(|&b| b == 0) {
        let encoded = &raw[end + 1..];
        let plain = &raw[..end];
        if !encoded.is_empty() {
            return unicode4(plain, encoded).map(Cow::Owned);
        }
        plain
    } else {
        raw
    };
    if let Ok(name) = std::str::from_utf8(raw) {
        return Ok(Cow::Borrowed(name));
    }
    // Legacy headers do not identify the OEM code page. Prefer Chinese
    // Windows names, keeping a single-byte fallback for other old archives.
    Ok(encoding_rs::GB18030
        .decode_without_bom_handling_and_without_replacement(raw)
        .unwrap_or_else(|| encoding_rs::WINDOWS_1252.decode_without_bom_handling(raw).0))
}

// RAR 3/4 stores a second name as UTF-16 code units using a common high byte,
// literals and runs based on corresponding bytes of the legacy name.
fn unicode4(plain: &[u8], mut encoded: &[u8]) -> Result<String> {
    let high = take(&mut encoded, 1)?[0];
    let mut units = Vec::with_capacity(plain.len());
    while !encoded.is_empty() {
        let modes = take(&mut encoded, 1)?[0];
        for shift in [6, 4, 2, 0] {
            if encoded.is_empty() {
                break;
            }
            let byte = take(&mut encoded, 1)?[0];
            match (modes >> shift) & 3 {
                0 => units.push(u16::from(byte)),
                1 => units.push(u16::from_le_bytes([byte, high])),
                2 => units.push(u16::from_le_bytes([byte, take(&mut encoded, 1)?[0]])),
                _ => {
                    let start = units.len();
                    let count = usize::from(byte & 0x7f) + 2;
                    let run = plain.get(start..start + count).ok_or(INVALID)?;
                    if byte & 0x80 != 0 {
                        let delta = take(&mut encoded, 1)?[0];
                        units.extend(
                            run.iter()
                                .map(|b| u16::from_le_bytes([b.wrapping_add(delta), high])),
                        );
                    } else {
                        units.extend(run.iter().copied().map(u16::from));
                    }
                }
            }
        }
    }
    String::from_utf16(&units).map_err(|_| INVALID)
}
