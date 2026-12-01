use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::{
    fmt, fs,
    io::{self, Cursor, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone)]
pub struct Fault {
    pub stage: &'static str,
    pub code: Option<i64>,
}
impl Fault {
    pub fn new(stage: &'static str) -> Self {
        Self { stage, code: None }
    }
    pub fn io(stage: &'static str, e: &io::Error) -> Self {
        Self {
            stage,
            code: e.raw_os_error().map(i64::from),
        }
    }
    fn db(stage: &'static str, e: rusqlite::Error) -> Self {
        Self {
            stage,
            code: e.sqlite_error().map(|e| i64::from(e.extended_code)),
        }
    }
    pub fn log(&self, execution: Option<&str>) {
        static WRITER: Mutex<()> = Mutex::new(());
        let Some(dir) = std::env::var_os("LESPORTAL_PLUGIN_CACHE_DIR") else {
            return;
        };
        let path = PathBuf::from(dir).join("clipboard-diagnostics.log");
        let Ok(_guard) = WRITER.lock() else { return };
        if fs::metadata(&path).is_ok_and(|m| m.len() >= 1024 * 1024) {
            let previous = path.with_extension("previous.log");
            let _ = fs::remove_file(&previous);
            let _ = fs::rename(&path, previous);
        }
        let id = execution
            .filter(|s| s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
        if let Ok(mut out) = fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(
                out,
                "{}",
                serde_json::json!({"unixMs":now_ms(),"execution":id,"stage":self.stage,"systemCode":self.code})
            );
        }
    }
}
impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.stage)?;
        if let Some(code) = self.code {
            write!(f, "（系统码 {code}）")?;
        }
        Ok(())
    }
}
impl std::error::Error for Fault {}
pub type Res<T> = Result<T, Fault>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Link,
    Image,
    Files,
}
impl Kind {
    fn code(self) -> i64 {
        match self {
            Self::Text => 0,
            Self::Link => 1,
            Self::Image => 2,
            Self::Files => 3,
        }
    }
    fn from_code(n: i64) -> rusqlite::Result<Self> {
        match n {
            0 => Ok(Self::Text),
            1 => Ok(Self::Link),
            2 => Ok(Self::Image),
            3 => Ok(Self::Files),
            _ => Err(rusqlite::Error::InvalidQuery),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Item {
    pub id: i64,
    pub kind: Kind,
    pub text: String,
    pub source: String,
    pub copied_ms: i64,
    pub used_ms: Option<i64>,
    pub pinned: bool,
    pub rich: bool,
    pub files: Vec<String>,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone)]
pub enum Payload {
    Text {
        text: String,
        html: Option<Vec<u8>>,
        rtf: Option<Vec<u8>>,
    },
    Files(Vec<String>),
    Image(Vec<u8>),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clean {
    Normal,
    Days30,
    Days90,
    All,
}
#[derive(Debug, Clone, Copy, Default)]
pub struct Stats {
    pub count: usize,
    pub images: usize,
    pub image_bytes: u64,
    pub bytes: u64,
    pub disk_bytes: u64,
    pub pending: bool,
}

#[derive(Clone)]
pub struct History(Arc<Store>);
struct Store {
    db: Mutex<Connection>,
    generation: AtomicU64,
    revision: AtomicU64,
    cleared_sequence: AtomicU64,
    purge_pending: AtomicBool,
    last_fault: Mutex<Option<(u64, Fault)>>,
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}
const DAY: i64 = 86_400_000;

impl History {
    pub fn open() -> Res<Self> {
        let path = std::env::var_os("LESPORTAL_PLUGIN_HISTORY_DIR")
            .ok_or_else(|| Fault::new("历史目录未授权"))?;
        Self::open_in(Path::new(&path))
    }
    fn open_in(dir: &Path) -> Res<Self> {
        if !dir.is_absolute() {
            return Err(Fault::new("历史目录无效"));
        }
        fs::create_dir_all(dir).map_err(|e| Fault::io("历史目录创建失败", &e))?;
        let mut db = Connection::open(dir.join("history.sqlite3"))
            .map_err(|e| Fault::db("历史库打开失败", e))?;
        db.busy_timeout(Duration::from_millis(1000))
            .map_err(|e| Fault::db("历史库初始化失败", e))?;
        use rusqlite::functions::FunctionFlags;
        db.create_scalar_function(
            "contains_folded",
            2,
            FunctionFlags::SQLITE_UTF8
                | FunctionFlags::SQLITE_DETERMINISTIC
                | FunctionFlags::SQLITE_INNOCUOUS,
            |ctx| {
                let source = ctx.get_raw(0).as_str()?;
                let needle = ctx.get_raw(1).as_str()?;
                Ok(source.to_uppercase().contains(needle))
            },
        )
        .map_err(|e| Fault::db("搜索初始化失败", e))?;
        let version: i64 = db
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|e| Fault::db("历史版本读取失败", e))?;
        if version > 1 {
            return Err(Fault::new("历史库版本较新，已保护原件"));
        }
        db.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA secure_delete=ON; PRAGMA synchronous=FULL; PRAGMA temp_store=MEMORY;")
            .map_err(|e| Fault::db("历史库初始化失败", e))?;
        if version == 0 {
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| Fault::db("历史建库失败", e))?;
            tx.execute_batch("CREATE TABLE IF NOT EXISTS entries (
                id INTEGER PRIMARY KEY AUTOINCREMENT, kind INTEGER NOT NULL, identity BLOB NOT NULL,
                text_value TEXT NOT NULL DEFAULT '', html BLOB, rtf BLOB, files TEXT NOT NULL DEFAULT '[]',
                png BLOB, thumb BLOB, width INTEGER NOT NULL DEFAULT 0, height INTEGER NOT NULL DEFAULT 0,
                origin TEXT NOT NULL, copied INTEGER NOT NULL, used INTEGER, pinned INTEGER NOT NULL DEFAULT 0);
                CREATE INDEX IF NOT EXISTS entries_identity ON entries(identity,pinned);
                CREATE INDEX IF NOT EXISTS entries_recent ON entries(copied);
                PRAGMA user_version=1;").map_err(|e| Fault::db("历史建库失败", e))?;
            tx.commit().map_err(|e| Fault::db("历史建库提交失败", e))?;
        }
        // A committed intent survives an interrupted delete or VACUUM. Replay before exposing the
        // store or admitting new captures, including when the previous process died before deleting.
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS maintenance(purge INTEGER PRIMARY KEY CHECK(purge=1))",
        )
        .map_err(|e| Fault::db("清理状态初始化失败", e))?;
        let pending: bool = db
            .query_row("SELECT EXISTS(SELECT 1 FROM maintenance)", [], |r| r.get(0))
            .map_err(|e| Fault::db("清理状态读取失败", e))?;
        let purge_error = if pending {
            finish_full_purge(&db).err()
        } else {
            None
        };
        let history = Self(Arc::new(Store {
            db: Mutex::new(db),
            generation: AtomicU64::new(0),
            revision: AtomicU64::new(0),
            cleared_sequence: AtomicU64::new(u64::MAX),
            purge_pending: AtomicBool::new(purge_error.is_some()),
            last_fault: Mutex::new(None),
        }));
        if let Some(error) = purge_error {
            history.capture_failed(error);
        }
        Ok(history)
    }
    fn db(&self) -> Res<MutexGuard<'_, Connection>> {
        let db = self.lock()?;
        if self.0.purge_pending.load(Ordering::Acquire) {
            return Err(Fault::new("上次清空未完成，请重试清空全部历史"));
        }
        Ok(db)
    }
    fn lock(&self) -> Res<MutexGuard<'_, Connection>> {
        self.0.db.lock().map_err(|_| Fault::new("历史数据暂不可用"))
    }
    pub fn last_fault(&self) -> Option<(u64, Fault)> {
        self.0.last_fault.lock().ok()?.clone()
    }
    pub(crate) fn capture_failed(&self, e: Fault) {
        e.log(None);
        if let Ok(mut value) = self.0.last_fault.lock() {
            let n = value.as_ref().map_or(1, |(n, _)| n + 1);
            *value = Some((n, e));
        }
        self.changed();
    }
    pub fn revision(&self) -> u64 {
        self.0.revision.load(Ordering::Acquire)
    }
    pub(crate) fn generation(&self) -> u64 {
        self.0.generation.load(Ordering::Acquire)
    }
    pub(crate) fn cancel_pending(&self) {
        self.0.generation.fetch_add(1, Ordering::AcqRel);
    }
    pub(crate) fn was_cleared(&self, sequence: u32) -> bool {
        self.0.purge_pending.load(Ordering::Acquire)
            || self.0.cleared_sequence.load(Ordering::Acquire) == u64::from(sequence)
    }
    pub(crate) fn capture_barrier(&self) -> Res<()> {
        drop(self.lock()?);
        Ok(())
    }
    fn changed(&self) {
        self.0.revision.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn record(
        &self,
        payload: Payload,
        source: &str,
        copied: i64,
        generation: u64,
    ) -> Res<()> {
        if self.generation() != generation {
            return Ok(());
        }
        let mut kind = Kind::Text;
        let (mut text, mut files) = (String::new(), String::from("[]"));
        let (mut html, mut rtf, mut png, mut thumb) = (None, None, None, None);
        let (mut width, mut height) = (0u32, 0u32);
        let mut hash = Sha256::new();
        match payload {
            Payload::Text {
                text: value,
                html: h,
                rtf: r,
            } => {
                if value.trim().is_empty() {
                    return Ok(());
                }
                if ["http://", "https://", "www."].iter().any(|prefix| {
                    value
                        .trim_start()
                        .get(..prefix.len())
                        .is_some_and(|v| v.eq_ignore_ascii_case(prefix))
                }) {
                    kind = Kind::Link;
                }
                hash.update([0]);
                hash.update(value.as_bytes());
                (text, html, rtf) = (value, h, r);
            }
            Payload::Files(paths) => {
                if paths.is_empty() {
                    return Ok(());
                }
                kind = Kind::Files;
                files = serde_json::to_string(&paths)
                    .map_err(|_| Fault::new("历史文件清单编码失败"))?;
                hash.update([1]);
                hash.update(files.as_bytes());
            }
            Payload::Image(bytes) => {
                kind = Kind::Image;
                let decoded = decode_png(&bytes)?;
                width = decoded.width();
                height = decoded.height();
                let miniature = decoded.thumbnail(160, 128);
                thumb = Some(encode_png(&miniature)?);
                // Deduplicate images from different source encoders by their pixels.
                hash.update([2]);
                hash.update(width.to_le_bytes());
                hash.update(height.to_le_bytes());
                hash.update(decoded.to_rgba8().as_raw());
                png = Some(bytes);
            }
        }
        let key: Vec<u8> = hash.finalize().to_vec();
        let mut db = self.db()?;
        if self.generation() != generation {
            return Ok(());
        }
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| Fault::db("历史写入失败", e))?;
        let existing: Option<(i64,bool, bool)> = tx.query_row(
            "SELECT id,pinned,html IS ?2 AND rtf IS ?3 FROM entries WHERE identity=?1
             ORDER BY CASE WHEN pinned=1 AND html IS ?2 AND rtf IS ?3 THEN 0 WHEN pinned=0 THEN 1 ELSE 2 END,id DESC LIMIT 1",
            params![key,html,rtf], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(|e| Fault::db("去重查询失败", e))?;
        match existing {
            Some((id, true, true)) => {
                tx.execute(
                    "UPDATE entries SET copied=?1,origin=?2 WHERE id=?3",
                    params![copied, source, id],
                )
                .map_err(|e| Fault::db("固定条目复制时间更新失败", e))?;
            }
            Some((id, false, _)) => {
                tx.execute(
                    "UPDATE entries SET copied=?1,origin=?2,html=?3,rtf=?4 WHERE id=?5",
                    params![copied, source, html, rtf, id],
                )
                .map_err(|e| Fault::db("历史更新失败", e))?;
            }
            _ => {
                tx.execute("INSERT INTO entries(kind,identity,text_value,html,rtf,files,png,thumb,width,height,origin,copied)
                    VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",params![kind.code(),key,text,html,rtf,files,png,thumb,width,height,source,copied])
                    .map_err(|e| Fault::db("历史写入失败", e))?;
            }
        }
        if self.generation() != generation {
            return Ok(());
        }
        tx.commit().map_err(|e| Fault::db("历史提交失败", e))?;
        self.changed();
        Ok(())
    }
}

fn decode_png(bytes: &[u8]) -> Res<DynamicImage> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().map_err(|_| Fault::new("历史图片解码失败"))
}
pub(crate) fn encode_png(image: &DynamicImage) -> Res<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    image
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|_| Fault::new("图片编码失败"))?;
    Ok(out.into_inner())
}

fn snippet(text: &str, folded_query: &str) -> String {
    // A Unicode case mapping can expand (ß→SS) or change the UTF-8 byte offset. Display the
    // original text while locating the hit with the same mapping as the search predicate.
    let mut offset = 0;
    if !folded_query.is_empty()
        && let Some(hit) = text.to_uppercase().find(folded_query)
    {
        let mut pos = 0;
        for (index, ch) in text.char_indices() {
            pos += ch.to_uppercase().map(char::len_utf8).sum::<usize>();
            if pos > hit {
                offset = index;
                break;
            }
        }
    }
    let prefix = &text[..offset];
    let start = prefix.char_indices().rev().nth(24).map_or(0, |(i, _)| i);
    let content = &text[start..];
    let end = content
        .char_indices()
        .nth(200)
        .map_or(content.len(), |(i, _)| i);
    format!(
        "{}{}{}",
        if start > 0 { "…" } else { "" },
        &content[..end],
        if end < content.len() { "…" } else { "" }
    )
}

fn file_list(encoded: String) -> rusqlite::Result<Vec<String>> {
    serde_json::from_str(&encoded).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })
}
fn read_payload(db: &Connection, id: i64) -> Res<Payload> {
    db.query_row(
        "SELECT kind,text_value,html,rtf,files,png FROM entries WHERE id=?1",
        [id],
        |r| {
            Ok(match Kind::from_code(r.get(0)?)? {
                Kind::Text | Kind::Link => Payload::Text {
                    text: r.get(1)?,
                    html: r.get(2)?,
                    rtf: r.get(3)?,
                },
                Kind::Files => Payload::Files(file_list(r.get(4)?)?),
                Kind::Image => Payload::Image(r.get(5)?),
            })
        },
    )
    .optional()
    .map_err(|e| Fault::db("读取历史条目失败", e))?
    .ok_or_else(|| Fault::new("条目已移除，请重新选择"))
}

impl History {
    pub fn query(&self, kind: Option<Kind>, query: &str) -> Res<Vec<Item>> {
        let db = self.db()?;
        let mut stmt = db.prepare_cached("SELECT id,kind,text_value,origin,copied,used,pinned,html IS NOT NULL OR rtf IS NOT NULL,
            files,width,height FROM entries WHERE (?1 IS NULL OR kind=?1) AND
            (?2='' OR contains_folded(text_value,?2) OR contains_folded(origin,?2) OR
             (kind=3 AND EXISTS (SELECT 1 FROM json_each(entries.files) WHERE contains_folded(value,?2))))
            ORDER BY copied DESC,id DESC").map_err(|e| Fault::db("查询历史失败",e))?;
        let query = query.trim().to_uppercase();
        let rows = stmt
            .query_map(params![kind.map(Kind::code), query], |row| {
                let kind = Kind::from_code(row.get(1)?)?;
                let files = file_list(row.get(8)?)?;
                let width = row.get(9)?;
                let height = row.get(10)?;
                let text = match kind {
                    Kind::Text | Kind::Link => snippet(row.get_ref(2)?.as_str()?, &query),
                    Kind::Files => files
                        .iter()
                        .filter_map(|p| std::path::Path::new(p).file_name())
                        .map(|s| s.to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("、"),
                    Kind::Image => format!("{width} × {height}"),
                };
                Ok(Item {
                    id: row.get(0)?,
                    kind,
                    text,
                    source: row.get(3)?,
                    copied_ms: row.get(4)?,
                    used_ms: row.get(5)?,
                    pinned: row.get(6)?,
                    rich: row.get(7)?,
                    files,
                    width,
                    height,
                })
            })
            .map_err(|e| Fault::db("查询历史失败", e))?;
        rows.collect::<Result<_, _>>()
            .map_err(|e| Fault::db("读取历史列表失败", e))
    }
    pub fn payload(&self, id: i64) -> Res<Payload> {
        read_payload(&*self.db()?, id)
    }
    pub fn thumbnails(&self, ids: &[i64]) -> Res<Vec<(i64, Vec<u8>)>> {
        let db = self.db()?;
        let mut stmt = db
            .prepare_cached("SELECT thumb FROM entries WHERE id=?1 AND kind=2")
            .map_err(|e| Fault::db("读取图片预览失败", e))?;
        let mut result = Vec::new();
        for &id in ids {
            if let Some(png) = stmt
                .query_row([id], |r| r.get(0))
                .optional()
                .map_err(|e| Fault::db("读取图片预览失败", e))?
            {
                result.push((id, png));
            }
        }
        Ok(result)
    }

    pub fn prepare(&self, ids: &[i64], plain: bool) -> Res<Payload> {
        let db = self.db()?;
        if let [id] = ids {
            let mut payload = read_payload(&db, *id)?;
            if plain && let Payload::Text { html, rtf, .. } = &mut payload {
                *html = None;
                *rtf = None;
            }
            return Ok(payload);
        }
        let mut texts = Vec::new();
        let mut files = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for &id in ids {
            match read_payload(&db, id)? {
                Payload::Text { text, .. } if files.is_empty() => texts.push(text),
                Payload::Files(paths) if texts.is_empty() => {
                    for path in paths {
                        if seen.insert(path.to_lowercase()) {
                            files.push(path);
                        }
                    }
                }
                _ => return Err(Fault::new("请选择同类文字或文件合并，图片请单独粘贴")),
            }
        }
        if !texts.is_empty() {
            return Ok(Payload::Text {
                text: texts.join("\r\n"),
                html: None,
                rtf: None,
            });
        }
        if !files.is_empty() {
            return Ok(Payload::Files(files));
        }
        Err(Fault::new("请选择要粘贴的条目"))
    }
    pub fn pin(&self, id: i64) -> Res<()> {
        let mut db = self.db()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| Fault::db("固定状态修改失败", e))?;
        let was_fixed: bool = tx
            .query_row("SELECT pinned FROM entries WHERE id=?1", [id], |r| r.get(0))
            .optional()
            .map_err(|e| Fault::db("固定状态读取失败", e))?
            .ok_or_else(|| Fault::new("条目已移除"))?;
        if was_fixed {
            // A later copy may have separately preserved a new format while this snapshot was pinned.
            let newer: Option<i64> = tx.query_row("SELECT id FROM entries WHERE pinned=0 AND identity=(SELECT identity FROM entries WHERE id=?1)
                ORDER BY copied DESC,id DESC LIMIT 1",[id],|r| r.get(0)).optional().map_err(|e| Fault::db("固定状态修改失败",e))?;
            if let Some(other) = newer {
                tx.execute("DELETE FROM entries WHERE id=CASE WHEN
                        (SELECT copied FROM entries WHERE id=?1)>(SELECT copied FROM entries WHERE id=?2)
                    THEN ?2 ELSE ?1 END",params![id,other]).map_err(|e| Fault::db("固定状态修改失败",e))?;
            }
        }
        tx.execute("UPDATE entries SET pinned=NOT pinned WHERE id=?1", [id])
            .map_err(|e| Fault::db("固定状态修改失败", e))?;
        tx.commit().map_err(|e| Fault::db("固定状态提交失败", e))?;
        self.changed();
        Ok(())
    }
    pub fn delete(&self, id: i64) -> Res<()> {
        self.db()?
            .execute("DELETE FROM entries WHERE id=?1", [id])
            .map_err(|e| Fault::db("删除历史失败", e))?;
        self.changed();
        Ok(())
    }
    pub fn touch(&self, id: i64) -> Res<()> {
        self.db()?
            .execute(
                "UPDATE entries SET used=?1 WHERE id=?2",
                params![now_ms(), id],
            )
            .map_err(|e| Fault::db("使用时间更新失败", e))?;
        self.changed();
        Ok(())
    }
    pub fn stats(&self, scope: Clean) -> Res<Stats> {
        let (all, until) = scope.range();
        self.lock()?
            .query_row(
                "SELECT count(*),count(png),coalesce(sum(length(png)+coalesce(length(thumb),0)),0),
                coalesce(sum(coalesce(length(png),0)+coalesce(length(thumb),0)+coalesce(length(html),0)+coalesce(length(rtf),0)+
                length(cast(text_value AS blob))+length(cast(files AS blob))+length(cast(origin AS blob))+length(identity)),0),
                (SELECT page_count*page_size FROM pragma_page_count,pragma_page_size)
            FROM entries WHERE (?1 OR pinned=0) AND copied<=?2",
                params![all, until],
                |r| {
                    Ok(Stats {
                        count: r.get::<_,i64>(0)? as usize,
                        images: r.get::<_,i64>(1)? as usize,
                        image_bytes: r.get::<_,i64>(2)? as u64,
                        bytes: r.get::<_,i64>(3)? as u64,
                        disk_bytes: r.get::<_,i64>(4)? as u64,
                        pending: self.0.purge_pending.load(Ordering::Acquire),
                    })
                },
            )
            .map_err(|e| Fault::db("统计历史失败", e))
    }
    pub fn clean(&self, scope: Clean) -> Res<usize> {
        self.clean_with_sequence(scope, || unsafe {
            windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber()
        })
    }
    fn clean_with_sequence(
        &self,
        scope: Clean,
        current_sequence: impl FnOnce() -> u32,
    ) -> Res<usize> {
        let db = if scope == Clean::All {
            self.lock()?
        } else {
            self.db()?
        };
        if scope == Clean::All {
            db.execute("INSERT OR IGNORE INTO maintenance(purge) VALUES(1)", [])
                .map_err(|e| Fault::db("全清意图保存失败，请重试", e))?;
            self.0.purge_pending.store(true, Ordering::Release);
        }
        if matches!(scope, Clean::All | Clean::Normal) {
            self.cancel_pending();
            self.0
                .cleared_sequence
                .store(u64::from(current_sequence()), Ordering::Release);
        }
        if scope == Clean::All {
            self.changed();
            let removed = finish_full_purge(&db)?;
            self.0.purge_pending.store(false, Ordering::Release);
            return Ok(removed);
        }
        let (all, until) = scope.range();
        let removed = db
            .execute(
                "DELETE FROM entries WHERE (?1 OR pinned=0) AND copied<=?2",
                params![all, until],
            )
            .map_err(|e| Fault::db("清理历史失败", e))?;
        self.changed();
        // Persistent payload, preview, and index share this database. DELETE journal mode and secure_delete
        // erase deleted cell contents; VACUUM returns free pages to the filesystem. Retry even after a
        // prior committed deletion if disk space/locks prevented compaction. No independent .bak is made.
        db.execute_batch("VACUUM")
            .map_err(|e| Fault::db("历史已移除，释放磁盘空间失败，可重试清理", e))?;
        Ok(removed)
    }
}
fn finish_full_purge(db: &Connection) -> Res<usize> {
    let n = db
        .execute("DELETE FROM entries", [])
        .map_err(|e| Fault::db("全清未完成，请重试", e))?;
    db.execute_batch("VACUUM; DELETE FROM maintenance")
        .map_err(|e| Fault::db("全清收尾失败，请重试", e))?;
    Ok(n)
}
impl Clean {
    fn range(self) -> (bool, i64) {
        match self {
            Self::All => (true, i64::MAX),
            Self::Normal => (false, i64::MAX),
            Self::Days30 => (false, now_ms() - 30 * DAY),
            Self::Days90 => (false, now_ms() - 90 * DAY),
        }
    }
}

#[cfg(test)]
mod tests;
