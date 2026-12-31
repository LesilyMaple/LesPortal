//! Excel 97–2003 Workbook stream. Record layouts follow [MS-XLS] §§2.3–2.5.
//! Read only the selected worksheet and cached values, never formula tokens.
use super::{
    Page, Result,
    excel::{self, Format},
};
use std::collections::{BTreeMap, BTreeSet};

const BOF: u16 = 0x0809;
const EOF: u16 = 0x000a;
const CONTINUE: u16 = 0x003c;
const FILEPASS: u16 = 0x002f;

fn field<const N: usize>(data: &[u8], pos: usize) -> Result<[u8; N]> {
    data.get(pos..)
        .and_then(|s| s.first_chunk())
        .copied()
        .ok_or("office")
}

fn word(data: &[u8], pos: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(field(data, pos)?))
}

fn dword(data: &[u8], pos: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(field(data, pos)?))
}

#[derive(Clone, Copy)]
struct Records<'a> {
    tail: &'a [u8],
    left: usize,
}

impl<'a> Records<'a> {
    fn start(bytes: &'a [u8], kind: u16) -> Result<Self> {
        let mut stream = Self {
            tail: bytes,
            left: 1_000_000,
        };
        let (id, body) = stream.pop()?;
        if id != BOF || body.len() != 16 || word(body, 0)? != 0x0600 || word(body, 2)? != kind {
            return Err("office");
        }
        Ok(stream)
    }

    fn pop(&mut self) -> Result<(u16, &'a [u8])> {
        self.left = self.left.checked_sub(1).ok_or("oversize")?;
        let id = word(self.tail, 0)?;
        let size = word(self.tail, 2)? as usize;
        if id == FILEPASS {
            return Err("office_locked");
        }
        if size > 8224 || (id == EOF && size != 0) {
            return Err("office");
        }
        let body = self.tail.get(4..4 + size).ok_or("office")?;
        self.tail = &self.tail[4 + size..];
        Ok((id, body))
    }

    // Embedded charts have their own BOF/EOF. Their records are not cells.
    fn next(&mut self) -> Result<(u16, &'a [u8])> {
        let mut depth = 0;
        loop {
            let (id, body) = self.pop()?;
            match id {
                BOF if depth == 16 => return Err("oversize"),
                BOF => depth += 1,
                _ if depth == 0 => return Ok((id, body)),
                EOF => depth -= 1,
                _ => {}
            }
        }
    }

    fn continuation(&mut self) -> Result<&'a [u8]> {
        let (id, data) = self.pop()?;
        if id != CONTINUE || data.is_empty() {
            return Err("office");
        }
        Ok(data)
    }

    // XLUnicodeRichExtendedString headers cannot straddle records. Only a
    // split inside the character array adds a new compression flag. Runs and
    // phonetic annotations continue as bytes, without another string header.
    fn string(&mut self, data: &mut &'a [u8], short: bool) -> Result<String> {
        if data.is_empty() {
            *data = self.continuation()?;
        }
        let (len, offset) = if short {
            (data[0] as usize, 1)
        } else {
            (word(data, 0)? as usize, 2)
        };
        let flags = *data.get(offset).ok_or("office")?;
        if len > 32767 || flags & !0x0d != 0 || (short && (len == 0 || len > 31 || flags > 1)) {
            return Err("office");
        }
        *data = &data[offset + 1..];
        let mut skip = 0;
        if flags & 8 != 0 {
            skip = word(data, 0)? as usize * 4;
            *data = &data[2..];
        }
        if flags & 4 != 0 {
            skip += dword(data, 0)? as usize;
            *data = &data[4..];
        }
        let mut units = Vec::with_capacity(len);
        let mut wide = flags & 1 != 0;
        while units.len() < len {
            if data.is_empty() {
                let (flag, rest) = self.continuation()?.split_first().ok_or("office")?;
                if *flag > 1 {
                    return Err("office");
                }
                wide = *flag == 1;
                *data = rest;
            }
            let width = if wide { 2 } else { 1 };
            let count = (len - units.len()).min(data.len() / width);
            if count == 0 {
                return Err("office");
            }
            let (part, rest) = data.split_at(count * width);
            if wide {
                units.extend(
                    part.chunks_exact(2)
                        .map(|p| u16::from_le_bytes([p[0], p[1]])),
                );
            } else {
                units.extend(part.iter().copied().map(u16::from));
            }
            *data = rest;
        }
        while skip > 0 {
            if data.is_empty() {
                *data = self.continuation()?;
            }
            let count = skip.min(data.len());
            *data = &data[count..];
            skip -= count;
        }
        String::from_utf16(&units).map_err(|_| "office")
    }
}

#[derive(Default)]
struct Book {
    shared: Vec<String>,
    formats: Vec<Format>,
    date1904: bool,
}

pub(super) fn read(bytes: &[u8], page: usize) -> Result<Page> {
    if bytes.len() > 64 << 20 {
        return Err("oversize");
    }
    let mut records = Records::start(bytes, 0x0005)?;
    let mut book = Book::default();
    let mut sheets = Vec::new();
    let mut offsets = BTreeSet::new();
    let mut custom = BTreeMap::new();
    let mut xfs = Vec::new();
    let mut sst_seen = false;
    loop {
        let (id, body) = records.next()?;
        match id {
            EOF => break,
            0x0085 => {
                let offset = dword(body, 0)? as usize;
                if offsets.len() >= 4096 {
                    return Err("oversize");
                }
                if offset >= bytes.len() || !offsets.insert(offset) {
                    return Err("office");
                }
                let [state, kind] = field(body, 4)?;
                if state & 3 == 0 && kind == 0 {
                    let name = records.string(&mut &body[6..], true)?;
                    sheets.push((offset, name));
                }
            }
            0x0022 => book.date1904 = word(body, 0)? == 1,
            0x00e0 => {
                if xfs.len() >= 65536 {
                    return Err("oversize");
                }
                xfs.push(u32::from(word(body, 2)?));
            }
            0x041e => {
                let key = u32::from(word(body, 0)?);
                let code = records.string(&mut &body[2..], false)?;
                custom.insert(key, Format::from_code(&code));
            }
            0x00fc => {
                let total = dword(body, 0)?;
                let count = dword(body, 4)?;
                if sst_seen || count > total {
                    return Err("office");
                }
                sst_seen = true;
                if count > 250_000 {
                    return Err("oversize");
                }
                let mut text_left = 16usize << 20;
                let mut data = &body[8..];
                for _ in 0..count {
                    let value = records.string(&mut data, false)?;
                    text_left = text_left.checked_sub(value.len()).ok_or("oversize")?;
                    book.shared.push(value);
                }
            }
            _ => {}
        }
    }
    book.formats = xfs
        .into_iter()
        .map(|key| Format::lookup(&custom, key))
        .collect();
    let pages = sheets.len();
    let page = page.min(pages.saturating_sub(1));
    let (offset, label) = sheets.into_iter().nth(page).ok_or("office")?;
    if offset < bytes.len() - records.tail.len() {
        return Err("office");
    }
    let end = offsets
        .range(offset + 1..)
        .next()
        .copied()
        .unwrap_or(bytes.len());
    let sheet = Records::start(&bytes[offset..end], 0x0010)?;
    let mut grid = Grid::layout(sheet)?;
    grid.cells(sheet, &book)?;
    let rows = excel::table(grid.columns, grid.rows.into_iter(), &grid.hidden_cols);
    Ok(excel::sheet(label, page, pages, rows, grid.truncated))
}

struct Grid {
    hidden_rows: Vec<bool>,
    hidden_cols: [i32; 258],
    columns: BTreeSet<usize>,
    rows: BTreeMap<usize, BTreeMap<usize, String>>,
    remaining: usize,
    truncated: bool,
}

impl Grid {
    // Determine visibility before collecting any values, regardless of the
    // physical order of the row blocks in this worksheet.
    fn layout(mut stream: Records<'_>) -> Result<Self> {
        let mut hidden_rows = vec![false; 65536];
        let mut hidden_cols = [0i32; 258];
        loop {
            let (id, d) = stream.next()?;
            match id {
                EOF => break,
                0x0081 if word(d, 0)? & 0x10 != 0 => return Err("office"),
                0x0208 => {
                    let row = word(d, 0)? as usize;
                    hidden_rows[row] |= word(d, 12)? & 0x20 != 0;
                }
                0x007d if word(d, 8)? & 1 != 0 || word(d, 4)? == 0 => {
                    let first = word(d, 0)? as usize;
                    let last = word(d, 2)? as usize;
                    if first > last || first > 255 || last > 256 {
                        return Err("office");
                    }
                    hidden_cols[first + 1] += 1;
                    hidden_cols[last.min(255) + 2] -= 1;
                }
                _ => {}
            }
        }
        for i in 1..=256 {
            hidden_cols[i] += hidden_cols[i - 1];
        }
        Ok(Self {
            hidden_rows,
            hidden_cols,
            columns: BTreeSet::new(),
            rows: BTreeMap::new(),
            remaining: excel::TEXT_BYTES,
            truncated: false,
        })
    }

    fn add(&mut self, row: u16, col: u16, value: impl FnOnce() -> Result<String>) -> Result<()> {
        let row = row as usize + 1;
        let col = col as usize + 1;
        if col > 256 {
            return Err("office");
        }
        if self.hidden_rows[row - 1] || self.hidden_cols[col] != 0 {
            return Ok(());
        }
        if self.remaining < 3
            || (self.columns.len() == excel::COLS && !self.columns.contains(&col))
            || (self.rows.len() == excel::ROWS && !self.rows.contains_key(&row))
        {
            self.truncated = true;
            return Ok(());
        }
        let mut value = value()?;
        if !value.is_empty() {
            self.truncated |= excel::clip(&mut value, &mut self.remaining);
            self.columns.insert(col);
            if self
                .rows
                .entry(row)
                .or_default()
                .insert(col, value)
                .is_some()
            {
                return Err("office");
            }
        }
        Ok(())
    }

    fn cells(&mut self, mut stream: Records<'_>, book: &Book) -> Result<()> {
        let mut pending = None;
        let mut budget = 1_000_000usize;
        loop {
            let (id, d) = stream.next()?;
            if id == 0x0207 {
                let (row, col) = pending.take().ok_or("office")?;
                self.add(row, col, || stream.string(&mut &d[..], false))?;
                continue;
            }
            if pending.is_some() && !matches!(id, 0x04bc | 0x0221 | 0x0236 | CONTINUE) {
                return Err("office");
            }
            match id {
                EOF => return Ok(()),
                0x00fd | 0x0204 | 0x00d6 | 0x0205 | 0x0203 | 0x027e | 0x00bd | 0x0006 => {}
                _ => continue,
            }
            let row = word(d, 0)?;
            let col = word(d, 2)?;
            let xf = word(d, 4)?;
            if id == 0x00bd {
                let last = word(d, d.len() - 2)?;
                if last < col || last > 255 || d.len() != 6 + 6 * usize::from(last - col + 1) {
                    return Err("office");
                }
                budget = budget
                    .checked_sub(usize::from(last - col + 1))
                    .ok_or("oversize")?;
                for (column, rk) in (col..=last).zip(d[4..].chunks_exact(6)) {
                    self.add(row, column, || book.number(word(rk, 0)?, rk_number(rk, 2)?))?;
                }
                continue;
            }
            budget = budget.checked_sub(1).ok_or("oversize")?;
            if id == 0x0006 && word(d, 12)? == 0xffff && d[6] == 0 {
                pending = Some((row, col));
                continue;
            }
            self.add(row, col, || match id {
                0x00fd => {
                    let index = dword(d, 6)? as usize;
                    let value = book.shared.get(index).ok_or("office")?;
                    Ok(value[..value.floor_char_boundary(excel::CELL_BYTES + 4)].to_owned())
                }
                0x0204 | 0x00d6 => stream.string(&mut &d[6..], false),
                0x0205 => bool_error(*d.get(6).ok_or("office")?, *d.get(7).ok_or("office")?),
                0x027e => book.number(xf, rk_number(d, 6)?),
                0x0006 if word(d, 12)? == 0xffff => match d[6] {
                    1 | 2 => bool_error(d[8], d[6] - 1),
                    3 => Ok(String::new()),
                    _ => Err("office"),
                },
                _ => book.number(xf, f64::from_le_bytes(field(d, 6)?)),
            })?;
        }
    }
}

fn bool_error(value: u8, error: u8) -> Result<String> {
    Ok(match (error, value) {
        (0, 0) => "FALSE",
        (0, 1) => "TRUE",
        (1, 0) => "#NULL!",
        (1, 7) => "#DIV/0!",
        (1, 15) => "#VALUE!",
        (1, 23) => "#REF!",
        (1, 29) => "#NAME?",
        (1, 36) => "#NUM!",
        (1, 42) => "#N/A",
        (1, 43) => "#GETTING_DATA",
        _ => return Err("office"),
    }
    .to_owned())
}

// [MS-XLS] RkNumber stores a signed 30-bit integer or the high 30 bits
// of an IEEE-754 double. Bit zero scales either representation by 1/100.
fn rk_number(data: &[u8], pos: usize) -> Result<f64> {
    let bits = dword(data, pos)?;
    let n = if bits & 2 != 0 {
        f64::from((bits as i32) >> 2)
    } else {
        f64::from_bits(u64::from(bits & !3) << 32)
    };
    Ok(if bits & 1 != 0 { n / 100. } else { n })
}

impl Book {
    fn number(&self, xf: u16, n: f64) -> Result<String> {
        if !n.is_finite() {
            return Err("office");
        }
        let raw = n.to_string();
        Ok(self
            .formats
            .get(xf as usize)
            .and_then(|format| format.display(&raw, self.date1904))
            .unwrap_or(raw))
    }
}
