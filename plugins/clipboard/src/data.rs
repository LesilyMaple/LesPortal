pub(crate) mod images;
pub(crate) mod search;
mod terms;
pub(crate) use terms::Terms;

use image::DynamicImage;
use images::encode_png;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::{
    fmt, fs,
    io::{self, Write},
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
        // The precise failing step and numeric code are kept separately by log().
        f.write_str(match self.stage {
            "历史建库失败" | "历史建库提交失败" | "搜索初始化失败" | "历史库初始化失败" => {
                "无法打开历史，请重试"
            }
            "全清意图保存失败，请重试" | "全清收尾失败，请重试" => {
                "历史未清空，请重试"
            }
            "剪贴板内存分配失败" | "剪贴板内存锁定失败" | "打开剪贴板失败" | "替换剪贴板失败" => {
                "未写入剪贴板，请重试"
            }
            "写入前剪贴板被占用" => "剪贴板被占用，本次未写入，请稍后重试",
            "文本包含无效终止符" => "文本无效，未写入剪贴板，请重新选择",
            "文件清单为空" | "文件路径无效" => "文件清单无效，未写入剪贴板，请重新选择",
            "原图读取失败" | "原图尺寸无效" => "原图不可用，未写入剪贴板，请重新选择",
            "清空后首个剪贴板格式写入失败" => {
                "剪贴板原内容已清空，新内容未写入，请重试"
            }
            "后续剪贴板格式写入失败" => "只写入了部分格式，请重新复制",
            "清空后写入失败且剪贴板已改变" | "部分写入后剪贴板已改变" => {
                "剪贴板内容已改变，请重新选择"
            }
            "写入后关闭剪贴板失败" => "已写入，无法确认剪贴板可用，请稍后重试",
            "剪贴板位图头无效" | "剪贴板位图解码失败" | "历史图片解码失败" => {
                "无法读取图片"
            }
            "剪贴板线程启动失败"
            | "剪贴板线程未就绪"
            | "创建剪贴板消息窗口失败"
            | "启动剪贴板工作线程失败" => "剪贴板不可用，请重试",
            "历史采集线程启动失败" | "注册剪贴板监听失败" => {
                "无法开始记录，请重试"
            }
            "注册剪贴板格式失败" | "锁定剪贴板格式失败" | "读取剪贴板格式失败" => {
                "无法读取剪贴板，请重试"
            }
            stage => stage,
        })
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
    /// True when the bounded list excerpt does not contain the whole record.
    pub text_omitted: bool,
    pub char_count: usize,
    pub link_host: Option<String>,
    pub source: String,
    pub copied_ms: i64,
    pub used_ms: Option<i64>,
    pub pinned: bool,
    pub rich: bool,
    pub file_count: usize,
    pub files: Vec<String>,
    pub width: u32,
    pub height: u32,
}

// The stored origin stays the process stem. Search both names so changing
// the caption never makes an existing source query stop working.
fn source_alias(folded: &str) -> Option<&'static str> {
    match folded {
        "" => Some("未知来源"),
        "EXPLORER" => Some("资源管理器"),
        "LESPORTAL-SCREENSHOT" => Some("LesPortal 截图"),
        "LESPORTAL-HOST" => Some("LesPortal"),
        "MSEDGE" => Some("Microsoft Edge"),
        "CHROME" => Some("Chrome"),
        "FIREFOX" => Some("Firefox"),
        "CODE" => Some("Visual Studio Code"),
        "NOTEPAD" => Some("记事本"),
        "WINWORD" => Some("Word"),
        "EXCEL" => Some("Excel"),
        "POWERPNT" => Some("PowerPoint"),
        _ => None,
    }
}

impl Item {
    pub fn source_label(&self, folded_query: &str) -> &str {
        let origin = self.source.to_uppercase();
        source_alias(&origin)
            .filter(|label| {
                folded_query.is_empty()
                    || !origin.contains(folded_query)
                    || label.to_uppercase().contains(folded_query)
            })
            .unwrap_or(&self.source)
    }
}

// Exists only on the capture worker. A decoded bitmap never enters the
// listener queue, the history database or a write-back request as raw pixels.
pub(crate) enum Captured {
    Original(Payload),
    Bitmap(DynamicImage),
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
use lesportal_protocol::clipboard::{CleanScope as Clean, ClipboardPrivacy, Stats};

/// Keep the age cutoff fixed from the moment the user previews a cleanup.
#[derive(Clone, Copy)]
pub struct CleanPlan {
    pub scope: Clean,
    pub revision: u64,
    until: i64,
}

#[derive(Clone)]
pub struct History(Arc<Store>);
struct Store {
    db: Mutex<Connection>,
    recording: AtomicBool,
    captures: Mutex<Captures>,
    generation: AtomicU64,
    revision: AtomicU64,
    formats: Mutex<FormatChanges>,
    cleared_sequence: AtomicU64,
    purge_pending: AtomicBool,
    last_fault: Mutex<Option<(u64, Fault)>>,
}

// Guard the short interval between rendering a row and preparing its formats.
// Only replaced formats matter. Never keep payloads or write versions to disk.
#[derive(Default)]
struct FormatChanges {
    expired: u64,
    recent: std::collections::VecDeque<(u64, i64)>,
}

impl FormatChanges {
    fn record(&mut self, revision: u64, id: i64) {
        if self.recent.len() == search::PAGE
            && let Some((old, _)) = self.recent.pop_front()
        {
            self.expired = old;
        }
        self.recent.push_back((revision, id));
    }

    fn changed_since(&self, revision: u64, id: i64) -> bool {
        // When even the oldest retained change is too new to verify a selection,
        // fail closed instead of guessing from the wall clock.
        revision < self.expired
            || self
                .recent
                .iter()
                .rev()
                .take_while(|(at, _)| *at > revision)
                .any(|(_, changed)| *changed == id)
    }
}

#[derive(Default)]
struct Captures {
    privacy: Arc<ClipboardPrivacy>,
    observed: Option<u32>,
    pending: usize,
}

// Owned from before the clipboard read until the worker commits or drops it.
// Never hold the admission lock while reading formats, encoding or locking the DB.
pub(crate) struct CaptureTicket {
    pub privacy: Arc<ClipboardPrivacy>,
    history: History,
    pub generation: u64,
}

impl Drop for CaptureTicket {
    fn drop(&mut self) {
        self.history.0.captures.lock().unwrap().pending -= 1;
    }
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
            .ok_or_else(|| Fault::new("缺少便携历史目录"))?;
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
        let version: i64 = db
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|e| Fault::db("历史版本读取失败", e))?;
        if version < 0 {
            return Err(Fault::new("历史库版本无效，已保护原件"));
        }
        if version > 2 {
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
        if version < 2 {
            // v1 kept no cloud permission. Never infer upload permission from
            // its absence. Older readers reject v2 rather than dropping this bit.
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| Fault::db("历史隐私升级未开始", e))?;
            tx.execute_batch("ALTER TABLE entries ADD COLUMN block_cloud INTEGER NOT NULL DEFAULT 1 CHECK(block_cloud IN (0,1));
                PRAGMA user_version=2;")
                .map_err(|e| Fault::db("历史隐私升级失败，已保留原库", e))?;
            tx.commit()
                .map_err(|e| Fault::db("历史隐私升级提交失败", e))?;
        }
        db.prepare("SELECT block_cloud FROM entries LIMIT 0")
            .map_err(|e| Fault::db("历史隐私字段无效，已保护原件", e))?;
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
            recording: AtomicBool::new(false),
            captures: Mutex::default(),
            generation: AtomicU64::new(0),
            revision: AtomicU64::new(0),
            formats: Mutex::default(),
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
    pub(crate) fn recording(&self) -> bool {
        self.0.recording.load(Ordering::Acquire)
    }
    pub(crate) fn start_recording(&self) {
        self.0.recording.store(true, Ordering::Release);
    }
    pub(crate) fn stop_recording(&self) {
        self.0.recording.store(false, Ordering::Release);
        self.cancel_pending();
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
    // Only a capture-rule change creates a new boundary. A paste preference
    // must never discard an accepted copy. Do not hold this lock during I/O.
    pub(crate) fn set_capture_rules(&self, privacy: &ClipboardPrivacy) {
        let mut captures = self.0.captures.lock().unwrap();
        let mut rules = privacy.clone();
        rules.plain_text = false;
        if *captures.privacy != rules {
            captures.privacy = Arc::new(rules);
            self.cancel_pending();
            if self.recording() {
                captures.observed = Some(unsafe {
                    windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber()
                });
            }
        }
    }
    pub(crate) fn set_baseline(&self, sequence: u32) {
        self.0.captures.lock().unwrap().observed = Some(sequence);
    }
    pub(crate) fn begin_capture(&self) -> Option<(u32, CaptureTicket)> {
        let mut captures = self.0.captures.lock().unwrap();
        // Sample under the same lock as set_capture_rules. A queued notification
        // must not replace a newer exclusion baseline with an earlier sequence.
        let sequence =
            unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() };
        let generation = self.generation();
        if !self.recording()
            || captures.observed.replace(sequence) == Some(sequence)
            || self.was_cleared(sequence)
        {
            return None;
        }
        captures.pending += 1;
        Some((
            sequence,
            CaptureTicket {
                privacy: captures.privacy.clone(),
                history: self.clone(),
                generation,
            },
        ))
    }
    pub(crate) fn capture_barrier(&self) -> Res<()> {
        drop(self.lock()?);
        Ok(())
    }
    fn changed(&self) {
        self.0.revision.fetch_add(1, Ordering::Release);
    }

    #[cfg(test)]
    fn record(&self, payload: Payload, source: &str, copied: i64, generation: u64) -> Res<()> {
        self.record_snapshot(
            Captured::Original(payload),
            source,
            copied,
            generation,
            false,
        )
    }

    pub(crate) fn record_snapshot(
        &self,
        capture: Captured,
        source: &str,
        copied: i64,
        generation: u64,
        block_cloud: bool,
    ) -> Res<()> {
        if self.generation() != generation {
            return Ok(());
        }
        let (payload, bitmap) = match capture {
            Captured::Original(value) => (value, None),
            Captured::Bitmap(image) => {
                // The DIB buffer was released by decode_dib. Reuse its pixels
                // for the thumbnail and identity instead of decoding our own PNG.
                let bytes = encode_png(&image)?;
                images::Format::Png.charge(&bytes)?;
                (Payload::Image(bytes), Some(image))
            }
        };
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
                let decoded = match bitmap {
                    Some(image) => image,
                    None => images::decode_for_storage(&bytes)?,
                };
                if self.generation() != generation {
                    return Ok(());
                }
                width = decoded.width();
                height = decoded.height();
                let miniature = decoded.thumbnail(160, 128);
                thumb = Some(encode_png(&miniature)?);
                // Deduplicate images from different source encoders by their pixels.
                hash.update([2]);
                hash.update(width.to_le_bytes());
                hash.update(height.to_le_bytes());
                hash.update(decoded.into_rgba8().as_raw());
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
        // Unpinning can leave several formats of the same text. Prefer a matching
        // snapshot before updating the latest ordinary copy with a new format.
        let existing: Option<(i64, bool, bool)> = tx
            .query_row(
                "SELECT id, pinned, html IS ?2 AND rtf IS ?3 AS same_format
                 FROM entries WHERE identity=?1
                 AND (pinned=0 OR (html IS ?2 AND rtf IS ?3))
                 ORDER BY same_format DESC, pinned DESC, copied DESC, id DESC LIMIT 1",
                params![key, html, rtf],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| Fault::db("去重查询失败", e))?;
        match existing {
            // A pinned row is eligible only on an exact format match. For
            // ordinary copies with the same formats, avoid rebinding both blobs.
            Some((id, pinned, same)) if pinned || same => {
                let stage = if pinned {
                    "固定条目复制时间更新失败"
                } else {
                    "历史更新失败"
                };
                tx.execute(
                    "UPDATE entries SET copied=?1,origin=?2,block_cloud=block_cloud OR ?3 WHERE id=?4",
                    params![copied, source, block_cloud, id],
                )
                .map_err(|e| Fault::db(stage, e))?;
            }
            Some((id, ..)) => {
                tx.execute(
                    "UPDATE entries SET copied=?1,origin=?2,html=?3,rtf=?4,block_cloud=block_cloud OR ?5 WHERE id=?6",
                    params![copied, source, html, rtf, block_cloud, id],
                )
                .map_err(|e| Fault::db("历史更新失败", e))?;
            }
            None => {
                tx.execute("INSERT INTO entries(kind,identity,text_value,html,rtf,files,png,thumb,width,height,origin,copied,block_cloud)
                    VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",params![kind.code(),key,text,html,rtf,files,png,thumb,width,height,source,copied,block_cloud])
                    .map_err(|e| Fault::db("历史写入失败", e))?;
            }
        }
        if self.generation() != generation {
            return Ok(());
        }
        tx.commit().map_err(|e| Fault::db("历史提交失败", e))?;
        self.changed();
        if let Some((id, false, false)) = existing {
            self.0.formats.lock().unwrap().record(self.revision(), id);
        }
        Ok(())
    }
}

const EXCERPT: usize = 320;

/// Normalize only generated markers. Keep sentence punctuation, indentation
/// and the original clipboard value intact.
pub fn append_ellipsis(text: &mut String) {
    let mut end = text.trim_end();
    while let Some(rest) = end.strip_suffix('…').or_else(|| end.strip_suffix("...")) {
        end = rest.trim_end();
    }
    text.truncate(end.len());
    text.push('…');
}

pub fn snippet(text: &str, offset: usize) -> String {
    let prefix = &text[..offset];
    // A search hit stays on the first preview line, even after blank lines.
    let start = prefix
        .char_indices()
        .rev()
        .take(6)
        .take_while(|&(_, c)| !matches!(c, '\r' | '\n'))
        .last()
        .map_or(offset, |(i, _)| i);
    let content = &text[start..];
    let end = content
        .char_indices()
        .nth(EXCERPT)
        .map_or(content.len(), |(i, _)| i);
    let mut excerpt = String::new();
    if start > 0 {
        excerpt.push('…');
    }
    excerpt.push_str(&content[..end]);
    if end < content.len() {
        append_ellipsis(&mut excerpt);
    }
    excerpt
}

// A compact row may end inside the scheme, user info or host. Only a
// delimiter or the end of the original text terminates the authority.
fn link_authority(text: &str, truncated: bool) -> Option<&str> {
    let url = text.trim_start();
    let rest = if url.get(..4)?.eq_ignore_ascii_case("www.") {
        url
    } else {
        let (scheme, rest) = url.split_once("://")?;
        if scheme.contains(char::is_whitespace) {
            return None;
        }
        rest
    };
    let authority = rest
        .split(|c: char| c.is_whitespace() || matches!(c, '/' | '\\' | '?' | '#'))
        .next()?;
    (!truncated || authority.len() < rest.len()).then_some(authority)
}

fn display_host(authority: &str) -> Option<String> {
    let authority = authority.rsplit('@').next()?;
    let host = if authority.starts_with('[') {
        &authority[..=authority.find(']')?]
    } else {
        authority.split(':').next()?
    };
    (!host.is_empty() && host.len() <= 255).then(|| host.to_owned())
}

fn file_list(encoded: &str) -> rusqlite::Result<Vec<String>> {
    serde_json::from_str(encoded).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })
}
fn read_payload(db: &Connection, id: i64, rich: bool) -> Res<(Payload, bool)> {
    // Keep unused format blobs out of both the SQLite result and the Rust payload.
    let mut stmt = db
        .prepare_cached(
            "SELECT kind,text_value,CASE WHEN ?3 THEN html END,CASE WHEN ?3 THEN rtf END,files,
                CASE WHEN length(png)<=?2 THEN png END,block_cloud
         FROM entries WHERE id=?1",
        )
        .map_err(|e| Fault::db("读取历史条目失败", e))?;
    stmt.query_row(params![id, images::MAX_ENCODED as i64, rich], |r| {
        let payload = match Kind::from_code(r.get(0)?)? {
            Kind::Text | Kind::Link => Payload::Text {
                text: r.get(1)?,
                html: r.get(2)?,
                rtf: r.get(3)?,
            },
            Kind::Files => Payload::Files(file_list(r.get_ref(4)?.as_str()?)?),
            Kind::Image => Payload::Image(r.get(5)?),
        };
        Ok((payload, r.get(6)?))
    })
    .optional()
    .map_err(|e| Fault::db("读取历史条目失败", e))?
    .ok_or_else(|| Fault::new("条目已移除，请重新选择"))
}

impl History {
    // Keep the data fixtures on the same search path as the panel.
    #[cfg(test)]
    fn query(&self, kind: Option<Kind>, query: &str) -> Res<Vec<Item>> {
        use search::{Load, Search, Step};
        let terms = Arc::new(Terms::new(query));
        let valid = AtomicBool::new(true);
        let mut load = Load::Head;
        let mut rows = Vec::new();
        loop {
            let mut request = Search::new(terms.clone(), kind, false, load, None, Vec::new());
            loop {
                match request.query(self, &valid)? {
                    Step::Continue => continue,
                    Step::Changed => return Err(Fault::new("历史已变化")),
                    Step::Ready(page) => {
                        rows.extend(page.rows);
                        if !page.older {
                            return Ok(rows);
                        }
                        load = Load::After(rows.last().unwrap().key());
                        break;
                    }
                }
            }
        }
    }
    #[cfg(test)]
    fn payload(&self, id: i64) -> Res<Payload> {
        self.prepare(&[id], false)
    }

    pub fn preview(&self, id: i64) -> Res<Payload> {
        let (payload, _) = read_payload(&*self.db()?, id, false)?;
        if let Payload::Image(bytes) = &payload {
            images::check_preview(bytes)?;
        }
        Ok(payload)
    }
    pub fn thumbnails(&self, ids: &[i64]) -> Res<Vec<(i64, Vec<u8>)>> {
        let db = self.db()?;
        let mut stmt = db
            // Old rows can have no thumbnail. Skip those ids without failing
            // the other visible images in this batch.
            .prepare_cached("SELECT thumb FROM entries WHERE id=?1 AND kind=2 AND length(thumb)>0")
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

    /// Upgrade one visible thumbnail in memory. The original can outlive a
    /// missing or outdated thumbnail, so read it independently of that column.
    pub fn row_image(
        &self,
        id: i64,
        width: u32,
        height: u32,
        wanted: impl Fn() -> bool,
    ) -> Option<Vec<u8>> {
        if !wanted() || width == 0 || height == 0 {
            return None;
        }
        let bytes: Vec<u8> = {
            let db = self.db().ok()?;
            if !wanted() {
                return None;
            }
            db.query_row(
                "SELECT png FROM entries WHERE id=?1 AND kind=2
                 AND length(png) BETWEEN 1 AND ?2 AND width * height <= ?3",
                params![id, images::ROW_BYTES as i64, images::ROW_PIXELS],
                |row| row.get(0),
            )
            .ok()?
        };
        // The controller and the capture thread need the same connection.
        images::row_image(&bytes, width, height, wanted)
    }

    #[cfg(test)]
    fn prepare(&self, ids: &[i64], plain: bool) -> Res<Payload> {
        self.prepare_for_write(ids, plain, self.revision())
            .map(|(payload, _)| payload)
    }

    pub fn prepare_for_write(
        &self,
        ids: &[i64],
        plain: bool,
        revision: u64,
    ) -> Res<(Payload, bool)> {
        let db = self.db()?;
        if let [id] = ids {
            let (payload, restricted) = read_payload(&db, *id, !plain)?;
            if !plain
                && matches!(payload, Payload::Text { .. })
                && revision != self.revision()
                && self.0.formats.lock().unwrap().changed_since(revision, *id)
            {
                return Err(Fault::new("历史已更新，请重新选择"));
            }
            return Ok((payload, restricted));
        }
        let mut block_cloud = false;
        let mut merged: Option<String> = None;
        let mut files = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for &id in ids {
            let (payload, restricted) = read_payload(&db, id, false)?;
            block_cloud |= restricted;
            match payload {
                Payload::Text { text, .. } if files.is_empty() => match &mut merged {
                    None => merged = Some(text),
                    Some(out) => {
                        out.reserve(2 + text.len());
                        out.push_str("\r\n");
                        out.push_str(&text);
                    }
                },
                Payload::Files(paths) if merged.is_none() => {
                    for path in paths {
                        if seen.insert(path.to_lowercase()) {
                            files.push(path);
                        }
                    }
                }
                _ => return Err(Fault::new("请选择同类文字或文件合并，图片请单独粘贴")),
            }
        }
        if let Some(text) = merged {
            return Ok((
                Payload::Text {
                    text,
                    html: None,
                    rtf: None,
                },
                block_cloud,
            ));
        }
        if !files.is_empty() {
            return Ok((Payload::Files(files), block_cloud));
        }
        Err(Fault::new("请选择要粘贴的条目"))
    }
    // File checks and the user's choice can outlive a capture or cleanup.
    // File lists are immutable per id, but their cloud restriction can tighten.
    pub fn recheck_files(&self, ids: &[i64], revision: u64) -> Res<bool> {
        let db = self.db()?;
        if self.revision() == revision {
            return Ok(false);
        }
        let mut check = db
            .prepare_cached("SELECT block_cloud FROM entries WHERE id=?1 AND kind=3")
            .map_err(|e| Fault::db("读取历史条目失败", e))?;
        let mut restricted = false;
        for &id in ids {
            restricted |= check
                .query_row([id], |r| r.get::<_, bool>(0))
                .optional()
                .map_err(|e| Fault::db("读取历史条目失败", e))?
                .ok_or_else(|| Fault::new("条目已移除，请重新选择"))?;
        }
        Ok(restricted)
    }

    #[cfg(test)]
    fn pin(&self, id: i64) -> Res<()> {
        self.pin_at_revision(id, self.revision())
    }

    pub fn pin_at_revision(&self, id: i64, revision: u64) -> Res<()> {
        // A matching text identity alone does not imply matching HTML/RTF.
        let db = self.db()?;
        if revision != self.revision() {
            return Err(Fault::new("历史已更新，请重新选择要固定或取消固定的条目"));
        }
        let changed = db
            .execute("UPDATE entries SET pinned=NOT pinned WHERE id=?1", [id])
            .map_err(|e| Fault::db("固定状态修改失败", e))?;
        if changed == 0 {
            return Err(Fault::new("条目已移除"));
        }
        self.changed();
        Ok(())
    }
    pub fn delete_at_revision(&self, id: i64, revision: u64) -> Res<()> {
        let db = self.db()?;
        if revision != self.revision() {
            return Err(Fault::new("历史已更新，请重新选择要删除的条目"));
        }
        let removed = db
            .execute("DELETE FROM entries WHERE id=?1", [id])
            .map_err(|e| Fault::db("删除历史失败", e))?;
        if removed == 0 {
            return Err(Fault::new("条目已移除"));
        }
        self.changed();
        Ok(())
    }
    pub fn touch(&self, id: i64) -> Res<()> {
        let db = self.db()?;
        let updated = db
            .execute(
                "UPDATE entries SET used=?1 WHERE id=?2",
                params![now_ms(), id],
            )
            .map_err(|e| Fault::db("使用时间更新失败", e))?;
        if updated != 0 {
            self.changed();
        }
        Ok(())
    }
    pub fn validate_preview(&self, plan: CleanPlan) -> Res<()> {
        let captures = self.0.captures.lock().unwrap();
        if captures.pending != 0 || plan.revision != self.revision() {
            return Err(Fault::new("历史正在更新，请稍后重新预览清理范围"));
        }
        Ok(())
    }
    pub fn plan(&self, scope: Clean) -> CleanPlan {
        let until = match scope {
            Clean::Normal | Clean::All => i64::MAX,
            Clean::Days30 => now_ms() - 30 * DAY,
            Clean::Days90 => now_ms() - 90 * DAY,
        };
        CleanPlan {
            scope,
            revision: self.revision(),
            until,
        }
    }

    pub fn stats(&self, scope: Clean) -> Res<Stats> {
        self.plan_stats(self.plan(scope))
    }

    pub fn plan_stats(&self, plan: CleanPlan) -> Res<Stats> {
        let (all, until) = (plan.scope == Clean::All, plan.until);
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
    pub fn clean(&self, plan: CleanPlan) -> Res<usize> {
        self.execute_plan(plan, || unsafe {
            windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber()
        })
    }
    #[cfg(test)]
    fn clean_with_sequence(
        &self,
        scope: Clean,
        current_sequence: impl FnOnce() -> u32,
    ) -> Res<usize> {
        self.execute_plan(self.plan(scope), current_sequence)
    }
    fn execute_plan(&self, plan: CleanPlan, current_sequence: impl FnOnce() -> u32) -> Res<usize> {
        let scope = plan.scope;
        let db = if scope == Clean::All {
            self.lock()?
        } else {
            self.db()?
        };
        // DB first, then admission. No capture can slip between validation
        // and publication of the cleared sequence and the next generation.
        let captures = self.0.captures.lock().unwrap();
        if captures.pending != 0 || plan.revision != self.revision() {
            return Err(Fault::new("历史已变化，请重新确认清理范围"));
        }
        if matches!(scope, Clean::All | Clean::Normal) {
            let seq = current_sequence();
            if self.recording()
                && !self.0.purge_pending.load(Ordering::Acquire)
                && captures.observed != Some(seq)
            {
                return Err(Fault::new(
                    "剪贴板正在更新，请重新预览。若仍失败，可先暂停记录",
                ));
            }
            self.0
                .cleared_sequence
                .store(u64::from(seq), Ordering::Release);
            self.cancel_pending();
        }
        drop(captures);
        if scope == Clean::All {
            db.execute("INSERT OR IGNORE INTO maintenance(purge) VALUES(1)", [])
                .map_err(|e| Fault::db("全清意图保存失败，请重试", e))?;
            self.changed();
            // New copies can wait behind the DB lock during a successful purge.
            // On failure, keep blocking reads and writes until recovery.
            let result = finish_full_purge(&db);
            self.0
                .purge_pending
                .store(result.is_err(), Ordering::Release);
            return result;
        }
        let (all, until) = (scope == Clean::All, plan.until);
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

#[cfg(test)]
mod tests;
