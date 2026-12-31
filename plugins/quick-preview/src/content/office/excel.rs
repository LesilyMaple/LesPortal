//! Read the saved cell values of one visible worksheet. Formula expressions,
//! external references and workbook-defined code never run in the preview.
use super::{Line, LineStyle, Package, Page, Result, attr, is, parse, relation_id};
use resvg::usvg::roxmltree::Node;
use std::collections::{BTreeMap, BTreeSet};
use windows_sys::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::Time::FileTimeToSystemTime,
};

pub(super) const ROWS: usize = 500;
pub(super) const COLS: usize = 32;
const LAST_COLUMN: usize = 16_384;
pub(super) const CELL_BYTES: usize = 4096;
pub(super) const TEXT_BYTES: usize = 512 * 1024;

pub(super) fn read(package: &mut Package<'_>, main: &str, page: usize) -> Result<Page> {
    let links = package.relations(main)?;
    let book = package.xml(main)?;
    let book = parse(&book)?;
    let root = book.root_element();
    if !is(root, "workbook") {
        return Err("office");
    }
    let date1904 = root
        .children()
        .any(|n| is(n, "workbookPr") && yes(n, "date1904"));
    let mut sheets = Vec::new();
    for sheet in root
        .children()
        .filter(|n| is(*n, "sheets"))
        .flat_map(|n| n.children())
    {
        if !is(sheet, "sheet") || attr(sheet, "state").is_some_and(|s| s != "visible") {
            continue;
        }
        let path = links
            .get(relation_id(sheet).ok_or("office")?)
            .ok_or("office")?;
        if path
            .split('/')
            .any(|p| matches!(p, "chartsheets" | "dialogsheets" | "macrosheets"))
        {
            continue;
        }
        if sheets.len() >= 4096 {
            return Err("oversize");
        }
        sheets.push((attr(sheet, "name").unwrap_or("工作表"), path));
    }
    let pages = sheets.len();
    let page = page.min(pages.saturating_sub(1));
    let &(name, path) = sheets.get(page).ok_or("office")?;
    let label = name.chars().take(64).collect::<String>();
    let part = |name: &str| {
        links.values().find(|path| {
            path.rsplit('/')
                .next()
                .is_some_and(|p| p.eq_ignore_ascii_case(name))
        })
    };
    let shared = if let Some(name) = part("sharedStrings.xml") {
        let xml = package.xml(name)?;
        let doc = parse(&xml)?;
        doc.root_element()
            .children()
            .filter(|n| is(*n, "si"))
            .map(rich_text)
            .collect()
    } else {
        Vec::new()
    };
    let formats = if let Some(name) = part("styles.xml") {
        styles(&package.xml(name)?)?
    } else {
        Vec::new()
    };
    let values = Values {
        shared,
        formats,
        date1904,
    };
    let xml = package.xml(path)?;
    let doc = parse(&xml)?;
    let (rows, truncated) = grid(doc.root_element(), &values)?;
    Ok(sheet(label, page, pages, rows, truncated))
}

pub(super) fn sheet(
    label: String,
    page: usize,
    pages: usize,
    rows: Vec<Vec<String>>,
    truncated: bool,
) -> Page {
    let (text, style) = if rows.is_empty() {
        ("此工作表没有可显示的单元格。".into(), LineStyle::Normal)
    } else {
        (String::new(), LineStyle::Grid(rows))
    };
    Page {
        label: format!("Excel · {label}"),
        lines: vec![Line { text, style }],
        page,
        pages,
        truncated,
    }
}

fn yes(node: Node<'_, '_>, key: &str) -> bool {
    matches!(attr(node, key), Some("1" | "true"))
}

fn hidden(node: Node<'_, '_>, size: &str) -> bool {
    yes(node, "hidden") || attr(node, size).and_then(|s| s.parse::<f64>().ok()) == Some(0.)
}

// Sum ranges once. Repeated declarations spanning all XFD columns must not
// multiply the work, even if the producer supplies a huge used-range hint.
fn hidden_columns(root: Node<'_, '_>) -> Result<Vec<i32>> {
    let mut mask = vec![0i32; LAST_COLUMN + 2];
    for col in root
        .children()
        .filter(|n| is(*n, "cols"))
        .flat_map(|n| n.children())
    {
        if !is(col, "col") || !hidden(col, "width") {
            continue;
        }
        let bound = |name| {
            attr(col, name)
                .and_then(|s| s.parse::<usize>().ok())
                .ok_or("office")
        };
        let (start, end) = (bound("min")?, bound("max")?);
        if start == 0 || start > end || end > LAST_COLUMN {
            return Err("office");
        }
        mask[start] += 1;
        mask[end + 1] -= 1;
    }
    for i in 1..=LAST_COLUMN {
        mask[i] += mask[i - 1];
    }
    Ok(mask)
}

fn address(reference: &str) -> Result<(usize, usize)> {
    let mut column = 0;
    let mut letters = 0;
    for byte in reference.bytes().take_while(u8::is_ascii_alphabetic) {
        column = column * 26 + usize::from(byte.to_ascii_uppercase() - b'A' + 1);
        if column > LAST_COLUMN {
            return Err("office");
        }
        letters += 1;
    }
    let row = reference[letters..].parse().map_err(|_| "office")?;
    if column == 0 || !(1..=1_048_576).contains(&row) {
        return Err("office");
    }
    Ok((column, row))
}

fn column_name(mut n: usize) -> String {
    let mut name = String::new();
    while n > 0 {
        n -= 1;
        name.insert(0, (b'A' + (n % 26) as u8) as char);
        n /= 26;
    }
    name
}

fn grid(root: Node<'_, '_>, values: &Values) -> Result<(Vec<Vec<String>>, bool)> {
    let data = root
        .children()
        .find(|n| is(*n, "sheetData"))
        .ok_or("office")?;
    let hidden_cols = hidden_columns(root)?;
    let default_hidden = root
        .children()
        .any(|n| is(n, "sheetFormatPr") && yes(n, "zeroHeight"));
    let mut columns = BTreeSet::new();
    let mut rows = Vec::new();
    let mut last_row = 0;
    let mut remaining = TEXT_BYTES;
    let mut truncated = false;
    'rows: for row in data.children().filter(|n| is(*n, "row")) {
        let cells = || row.children().filter(|n| is(*n, "c"));
        let number = match attr(row, "r") {
            Some(s) => s.parse::<usize>().map_err(|_| "office")?,
            None => match cells().next().and_then(|c| attr(c, "r")) {
                Some(s) => address(s)?.1,
                None => last_row + 1,
            },
        };
        if number <= last_row || number > 1_048_576 {
            return Err("office");
        }
        last_row = number;
        if hidden(row, "ht")
            || (default_hidden && attr(row, "hidden").is_none() && attr(row, "ht").is_none())
        {
            continue;
        }
        let mut last_col = 0;
        let mut entries = BTreeMap::new();
        for cell in cells() {
            let (col, r) = match attr(cell, "r") {
                Some(s) => address(s)?,
                None => (last_col + 1, number),
            };
            if r != number || col <= last_col || col > LAST_COLUMN {
                return Err("office");
            }
            last_col = col;
            if hidden_cols[col] != 0 {
                continue;
            }
            if rows.len() == ROWS || (columns.len() == COLS && !columns.contains(&col)) {
                if !cell
                    .children()
                    .any(|n| is(n, "v") || is(n, "is") || is(n, "f"))
                {
                    continue;
                }
                truncated = true;
                if rows.len() == ROWS {
                    break 'rows;
                }
                continue;
            }
            let mut value = values.cell(cell)?;
            if value.is_empty() {
                continue;
            }
            truncated |= clip(&mut value, &mut remaining);
            columns.insert(col);
            entries.insert(col, value);
            if remaining < '…'.len_utf8() {
                truncated = true;
                break;
            }
        }
        if !entries.is_empty() {
            rows.push((number, entries));
        }
        if remaining < '…'.len_utf8() {
            break;
        }
    }
    Ok((table(columns, rows.into_iter(), &hidden_cols), truncated))
}

pub(super) fn clip(value: &mut String, remaining: &mut usize) -> bool {
    let limit = CELL_BYTES.min(*remaining);
    let long = value.len() > limit;
    if long {
        value.truncate(value.floor_char_boundary(limit.saturating_sub('…'.len_utf8())));
        if limit >= '…'.len_utf8() {
            value.push('…');
        }
        value.shrink_to_fit();
    }
    *remaining -= value.len();
    long
}

pub(super) fn table(
    mut columns: BTreeSet<usize>,
    rows: impl ExactSizeIterator<Item = (usize, BTreeMap<usize, String>)>,
    hidden_cols: &[i32],
) -> Vec<Vec<String>> {
    let Some(&last) = columns.last() else {
        return Vec::new();
    };
    // Preserve small gaps. A lone cell at XFD1048576 needs just one row and
    // column with the original labels, not a million-by-sixteen-thousand grid.
    if last <= COLS {
        columns.extend((1..=last).filter(|&n| hidden_cols[n] == 0));
    }
    let mut out = Vec::with_capacity(rows.len() + 1);
    let mut header = vec![String::new()];
    header.extend(columns.iter().copied().map(column_name));
    out.push(header);
    for (number, mut cells) in rows {
        let mut row = vec![number.to_string()];
        row.extend(
            columns
                .iter()
                .map(|col| cells.remove(col).unwrap_or_default()),
        );
        out.push(row);
    }
    out
}

// Rich text contains separate formatting runs. Exclude phonetic annotations.
fn rich_text(node: Node<'_, '_>) -> String {
    let mut result = String::new();
    for child in node.children() {
        if is(child, "t") {
            result.push_str(child.text().unwrap_or_default());
        } else if is(child, "r") {
            for t in child.children().filter(|n| is(*n, "t")) {
                result.push_str(t.text().unwrap_or_default());
            }
        }
    }
    result
}

struct Values {
    shared: Vec<String>,
    formats: Vec<Format>,
    date1904: bool,
}

impl Values {
    fn cell(&self, cell: Node<'_, '_>) -> Result<String> {
        let child = |name| cell.children().find(|n| is(*n, name));
        if let Some(inline) = child("is") {
            return Ok(rich_text(inline));
        }
        let Some(raw) = child("v").and_then(|n| n.text()) else {
            return Ok(if child("f").is_some() {
                "未缓存结果".into()
            } else {
                String::new()
            });
        };
        match attr(cell, "t").unwrap_or("n") {
            "s" => {
                let index = raw.trim().parse::<usize>().map_err(|_| "office")?;
                let text = self.shared.get(index).ok_or("office")?;
                Ok(text[..text.floor_char_boundary(CELL_BYTES + 4)].to_owned())
            }
            "b" => Ok(if matches!(raw.trim(), "1" | "true") {
                "TRUE"
            } else {
                "FALSE"
            }
            .into()),
            "n" => {
                let style = attr(cell, "s")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0usize);
                Ok(self
                    .formats
                    .get(style)
                    .and_then(|f| f.display(raw, self.date1904))
                    .unwrap_or_else(|| raw.to_owned()))
            }
            _ => Ok(raw.to_owned()),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Format {
    General,
    Percent(usize),
    Date,
    Time,
    DateTime,
}

fn styles(xml: &str) -> Result<Vec<Format>> {
    let doc = parse(xml)?;
    let root = doc.root_element();
    let id = |n| {
        attr(n, "numFmtId")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0)
    };
    let mut custom = BTreeMap::new();
    for group in root.children().filter(|n| is(*n, "numFmts")) {
        for n in group.children().filter(|n| is(*n, "numFmt")) {
            if let Some(code) = attr(n, "formatCode") {
                custom.insert(id(n), Format::from_code(code));
            }
        }
    }
    let mut formats = Vec::new();
    for group in root.children().filter(|n| is(*n, "cellXfs")) {
        for xf in group.children().filter(|n| is(*n, "xf")) {
            formats.push(Format::lookup(&custom, id(xf)));
        }
    }
    Ok(formats)
}

impl Format {
    pub(super) fn lookup(custom: &BTreeMap<u32, Self>, key: u32) -> Self {
        custom.get(&key).copied().unwrap_or(match key {
            9 => Self::Percent(0),
            10 => Self::Percent(2),
            14..=17 | 27..=31 | 34..=36 | 50..=58 => Self::Date,
            18..=21 | 32 | 33 | 45..=47 => Self::Time,
            22 => Self::DateTime,
            _ => Self::General,
        })
    }

    pub(super) fn from_code(code: &str) -> Self {
        let mut chars = code.chars().take(256);
        let mut pattern = String::new();
        while let Some(ch) = chars.next() {
            match ch {
                ';' => break,
                '"' | '[' => {
                    let end = if ch == '[' { ']' } else { '"' };
                    chars.by_ref().find(|c| *c == end);
                }
                '\\' | '_' | '*' => {
                    chars.next();
                }
                _ => pattern.push(ch.to_ascii_lowercase()),
            }
        }
        let date = pattern.contains(['y', 'd']);
        let time = pattern.contains(['h', 's']);
        if date && time {
            Self::DateTime
        } else if date {
            Self::Date
        } else if time {
            Self::Time
        } else if pattern.contains('%') {
            let digits = pattern.split_once('.').map_or(0, |(_, rest)| {
                rest.chars()
                    .take_while(|c| matches!(*c, '0' | '#'))
                    .count()
                    .min(8)
            });
            Self::Percent(digits)
        } else {
            Self::General
        }
    }

    pub(super) fn display(&self, raw: &str, date1904: bool) -> Option<String> {
        if matches!(self, Self::General) {
            return None;
        }
        let n = raw.trim().parse::<f64>().ok()?;
        if let Self::Percent(digits) = *self {
            let pct = n * 100.;
            return pct.is_finite().then(|| format!("{pct:.digits$}%"));
        }
        if !(0.0..2_958_466.).contains(&n) {
            return None;
        }
        let seconds = (n.fract() * 86_400.).round() as u64;
        let time = || {
            format!(
                "{:02}:{:02}:{:02}",
                seconds / 3600 % 24,
                seconds / 60 % 60,
                seconds % 60
            )
        };
        if matches!(self, Self::Time) {
            return Some(time());
        }
        let serial = n as u64 + u64::from(matches!(self, Self::DateTime) && seconds == 86_400);
        // Excel preserves the fictitious leap day of the original 1900 calendar.
        let date = if !date1904 && serial == 60 {
            "1900-02-29".to_owned()
        } else {
            // FILETIME starts 109205 days before 1899-12-30. Convert the day
            // alone, with no local-time conversion of these timezone-free cells.
            let days = serial
                + if date1904 {
                    1462
                } else {
                    u64::from(serial < 60)
                };
            let ticks = (days + 109_205) * 864_000_000_000;
            let ft = FILETIME {
                dwLowDateTime: ticks as u32,
                dwHighDateTime: (ticks >> 32) as u32,
            };
            let mut st = SYSTEMTIME::default();
            if unsafe { FileTimeToSystemTime(&ft, &mut st) } == 0 || st.wYear > 9999 {
                return None;
            }
            format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay)
        };
        Some(if matches!(self, Self::DateTime) {
            format!("{date} {}", time())
        } else {
            date
        })
    }
}
