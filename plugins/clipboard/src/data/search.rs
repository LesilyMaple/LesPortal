//! Time/id keyset paging. A search owns no SQLite resources between slices.
use super::*;
use std::{collections::HashSet, time::Instant};

pub(crate) const PAGE: usize = 48;
const SCAN: usize = 192;
const SLICE: Duration = Duration::from_millis(5);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Key {
    copied: i64,
    id: i64,
}

impl Item {
    pub fn key(&self) -> Key {
        Key {
            copied: self.copied_ms,
            id: self.id,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Load {
    Head,
    Tail,
    After(Key),
    Before(Key),
    Around(Key),
}

#[derive(Default)]
pub(crate) struct Results {
    pub rows: Vec<Item>,
    pub revision: u64,
    pub newer: bool,
    pub older: bool,
    pub outside: HashSet<i64>,
    pub missing: HashSet<i64>,
}

pub(crate) enum Step {
    Continue,
    Changed,
    Ready(Results),
}

struct Scan {
    reverse: bool,
    // None starts at the end of the list in the requested direction. The middle refresh includes
    // its anchor only in the forward half.
    cursor: Option<Key>,
    inclusive: bool,
}

impl Scan {
    fn from(load: Load) -> Self {
        let reverse = matches!(load, Load::Tail | Load::Before(_) | Load::Around(_));
        let cursor = match load {
            Load::Head | Load::Tail => None,
            Load::After(k) | Load::Before(k) | Load::Around(k) => Some(k),
        };
        Self {
            reverse,
            cursor,
            inclusive: false,
        }
    }
}

pub(crate) struct Search {
    terms: Arc<Terms>,
    kind: Option<Kind>,
    pinned: bool,
    load: Load,
    scan: Scan,
    revision: Option<u64>,
    marks: Vec<i64>,
    result: Results,
}

enum Slice {
    Yield,
    End,
    More,
}

fn link_host(
    db: &Connection,
    id: i64,
    text: &str,
    truncated: bool,
) -> rusqlite::Result<Option<String>> {
    if let Some(authority) = link_authority(text, truncated) {
        return Ok(display_host(authority));
    }
    if !truncated {
        return Ok(None);
    }
    // Only revisit a clipped authority, in this same read. Never open the URL.
    db.prepare_cached("SELECT text_value FROM entries WHERE id=?1")?
        .query_row([id], |r| {
            Ok(link_authority(r.get_ref(0)?.as_str()?, false).and_then(display_host))
        })
}

impl Search {
    pub fn new(
        terms: Arc<Terms>,
        kind: Option<Kind>,
        pinned: bool,
        load: Load,
        revision: Option<u64>,
        marks: Vec<i64>,
    ) -> Self {
        let scan = Scan::from(load);
        Self {
            terms,
            kind,
            pinned,
            load,
            scan,
            revision,
            marks,
            result: Results {
                rows: Vec::with_capacity(PAGE),
                revision: 0,
                newer: false,
                older: false,
                outside: HashSet::new(),
                missing: HashSet::new(),
            },
        }
    }

    // Each turn performs one bounded scan. Dropping the statements and the
    // guard here lets recording, settings, paste and cleanup run between turns.
    pub fn query(&mut self, history: &History, valid: &AtomicBool) -> Res<Step> {
        let db = history.db()?;
        let revision = history.revision();
        if *self.revision.get_or_insert(revision) != revision {
            return Ok(Step::Changed);
        }
        let slice = self
            .read_slice(&db, valid)
            .map_err(|e| Fault::db("读取历史列表失败", e))?;
        if matches!(slice, Slice::Yield) {
            return Ok(Step::Continue);
        }
        let more = matches!(slice, Slice::More);
        if self.scan.reverse {
            self.result.newer = more;
            self.result.rows.reverse();
            if let Load::Around(key) = self.load {
                self.scan = Scan {
                    reverse: false,
                    cursor: Some(key),
                    inclusive: true,
                };
                return Ok(Step::Continue);
            }
        } else {
            self.result.older = more;
        }
        self.result.revision = revision;
        Ok(Step::Ready(std::mem::take(&mut self.result)))
    }

    fn read_slice(&mut self, db: &Connection, valid: &AtomicBool) -> rusqlite::Result<Slice> {
        let start = Instant::now();
        if !self.marks.is_empty() {
            // Test only marked ids. The loaded pages are not the whole filter.
            let mut check = db.prepare_cached(if self.terms.is_empty() {
                "SELECT kind,pinned FROM entries WHERE id=?1"
            } else {
                "SELECT kind,pinned,text_value,origin,files FROM entries WHERE id=?1"
            })?;
            for _ in 0..SCAN {
                let Some(id) = self.marks.pop() else { break };
                let matches = check
                    .query_row([id], |r| {
                        let kind = Kind::from_code(r.get(0)?)?;
                        if self.kind.is_some_and(|k| k != kind)
                            || (self.pinned && !r.get::<_, bool>(1)?)
                        {
                            return Ok(false);
                        }
                        if self.terms.is_empty() {
                            return Ok(true);
                        }
                        let text = r.get_ref(2)?.as_str()?;
                        let origin = r.get_ref(3)?.as_str()?;
                        let files = if kind == Kind::Files {
                            file_list(r.get_ref(4)?.as_str()?)?
                        } else {
                            Vec::new()
                        };
                        Ok(self.terms.matches(text, origin, &files, valid))
                    })
                    .optional()?;
                match matches {
                    None => {
                        self.result.missing.insert(id);
                    }
                    Some(false) => {
                        self.result.outside.insert(id);
                    }
                    Some(true) => {}
                }
                if !valid.load(Ordering::Acquire) || start.elapsed() >= SLICE {
                    break;
                }
            }
            return Ok(Slice::Yield);
        }

        let scan = &mut self.scan;
        let (order, next, bound, initial, last) = if scan.reverse {
            ("ASC", ">", "<=", i64::MIN, i64::MAX)
        } else {
            ("DESC", "<", ">=", i64::MAX, i64::MIN)
        };
        let inclusive = if scan.cursor.is_none() || scan.inclusive {
            "="
        } else {
            ""
        };
        let from = scan.cursor.map_or((initial, initial), |k| (k.copied, k.id));
        let seek = format!("(copied,id) {next}{inclusive} (?1,?2)");
        let sort = format!("ORDER BY copied {order},id {order}");
        // A sparse pin/type filter must not hold the mutex for a full-table
        // scan. Bound its range first using only entries_recent and the rowid.
        let end = if self.kind.is_some() || self.pinned {
            // SQLite can skip the other keys without returning them to Rust.
            let sql =
                format!("SELECT copied,id FROM entries WHERE {seek} {sort} LIMIT 1 OFFSET ?3");
            db.prepare_cached(&sql)?
                .query_row(params![from.0, from.1, (SCAN - 1) as i64], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
                })
                .optional()?
        } else {
            None
        };
        let (to_time, to_id) = end.unwrap_or((last, last));
        let compact = self.terms.is_empty();
        let prefix = EXCERPT + 1;
        let sql = format!("SELECT id,copied,kind,origin,
                CASE WHEN ?7 THEN substr(text_value,1,{prefix}) ELSE text_value END,
                CASE WHEN ?7 THEN length(text_value) END,
                used,pinned,html IS NOT NULL OR rtf IS NOT NULL,width,height,
                CASE WHEN kind=3 THEN CASE WHEN ?7 THEN json_extract(files,'$[0]','$[1]','$[2]') ELSE files END END,
                CASE WHEN kind=3 AND ?7 THEN json_array_length(files) END
            FROM entries WHERE {seek} AND (copied,id) {bound} (?3,?4)
                AND (?5 IS NULL OR kind=?5) AND (?6=0 OR pinned=1) {sort} LIMIT {SCAN}");
        let mut stmt = db.prepare_cached(&sql)?;
        let mut rows = stmt.query(params![
            from.0,
            from.1,
            to_time,
            to_id,
            self.kind.map(Kind::code),
            self.pinned,
            compact
        ])?;
        let limit = if scan.reverse && matches!(self.load, Load::Around(_)) {
            PAGE / 2
        } else {
            PAGE
        };
        let mut count = 0;
        while let Some(r) = rows.next()? {
            if !valid.load(Ordering::Acquire) {
                return Ok(Slice::Yield);
            }
            count += 1;
            let key = Key {
                id: r.get(0)?,
                copied: r.get(1)?,
            };
            scan.cursor = Some(key);
            scan.inclusive = false;
            let kind = Kind::from_code(r.get(2)?)?;
            let origin = r.get_ref(3)?.as_str()?;
            let text = r.get_ref(4)?.as_str()?;
            let files = match kind {
                Kind::Files if compact => {
                    let paths: [Option<String>; 3] = serde_json::from_str(r.get_ref(11)?.as_str()?)
                        .map_err(|e| {
                            rusqlite::Error::FromSqlConversionFailure(
                                11,
                                rusqlite::types::Type::Text,
                                Box::new(e),
                            )
                        })?;
                    paths.into_iter().flatten().collect()
                }
                Kind::Files => file_list(r.get_ref(11)?.as_str()?)?,
                _ => Vec::new(),
            };
            let hit = self.terms.range(text, Some(valid));
            if !valid.load(Ordering::Acquire) {
                return Ok(Slice::Yield);
            }
            if hit.is_some() || self.terms.metadata(origin, &files) {
                if self.result.rows.len() == limit {
                    return Ok(Slice::More);
                }
                let char_count = r
                    .get::<_, Option<u32>>(5)?
                    .map(|n| n as usize)
                    .unwrap_or_else(|| text.chars().count());
                self.result.rows.push(Item {
                    id: key.id,
                    copied_ms: key.copied,
                    kind,
                    source: origin.to_owned(),
                    text: if char_count > EXCERPT {
                        snippet(text, hit.map_or(0, |r| r.start))
                    } else {
                        text.to_owned()
                    },
                    text_omitted: char_count > EXCERPT,
                    char_count,
                    link_host: if kind == Kind::Link {
                        link_host(db, key.id, text, compact && char_count > prefix)?
                    } else {
                        None
                    },
                    used_ms: r.get(6)?,
                    pinned: r.get(7)?,
                    rich: r.get(8)?,
                    width: r.get(9)?,
                    height: r.get(10)?,
                    file_count: r
                        .get::<_, Option<u32>>(12)?
                        .map(|n| n as usize)
                        .unwrap_or(files.len()),
                    files: self.terms.preview_paths(files),
                });
            }
            if start.elapsed() >= SLICE {
                return Ok(Slice::Yield);
            }
        }
        if let Some((copied, id)) = end {
            scan.cursor = Some(Key { copied, id });
            scan.inclusive = false;
            return Ok(Slice::Yield);
        }
        Ok(if count == SCAN {
            Slice::Yield
        } else {
            Slice::End
        })
    }
}
