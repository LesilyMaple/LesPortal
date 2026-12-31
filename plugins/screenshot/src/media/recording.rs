mod display;
use super::{
    Ffmpeg, asset_dir,
    process::{self, Child},
};
use crate::geometry::Area;
use crate::ipc::Ticket;
pub use display::RecordingDisplay;
use std::{
    ffi::OsString,
    fs,
    io::{self, Read, Seek, SeekFrom, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf, Prefix},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo, FileIdInfo,
    GetFileInformationByHandleEx, SetFileInformationByHandle,
};

#[derive(Clone, Copy, Debug)]
pub struct RecordingRegion {
    pub monitor_index: u32,
    pub offset_x: u32,
    pub offset_y: u32,
    pub width: u32,
    pub height: u32,
    absolute_x: i32,
    absolute_y: i32,
}

fn recording_region(area: Area, display: &RecordingDisplay) -> Result<RecordingRegion, String> {
    const CHANGED: &str = "录屏显示器或桌面布局已变化，请重新框选";
    if area.w < 8
        || area.h < 8
        || area.w % 2 != 0
        || area.h % 2 != 0
        || display.bounds.intersect(area) != Some(area)
    {
        return Err("录制区域无效，请重新框选".into());
    }
    if !display.is_current() {
        return Err(CHANGED.into());
    }
    let cmd = Command::new(asset_dir()?.join("screenshot-displays.exe"));
    let output = process::run(&cmd, &[], 65536, Duration::from_secs(5))
        .map_err(|e| format!("枚举录屏显示器失败 · {e}"))?;
    let display_list =
        String::from_utf8(output).map_err(|e| format!("读取录屏显示器列表失败 · {e}"))?;
    for row in display_list.lines() {
        let values: Vec<i32> = row
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map_err(|_| "显示器坐标无效")?;
        let [index, x1, y1, x2, y2] = values.as_slice() else {
            return Err("显示器输出无效".into());
        };
        let original = display.bounds;
        if (*x1, *y1, *x2, *y2) != (original.x, original.y, original.right(), original.bottom()) {
            continue;
        }
        if !display.is_current() {
            return Err(CHANGED.into());
        }
        return Ok(RecordingRegion {
            monitor_index: u32::try_from(*index).unwrap_or(u32::MAX),
            offset_x: area.x.abs_diff(*x1),
            offset_y: area.y.abs_diff(*y1),
            width: area.w as u32,
            height: area.h as u32,
            absolute_x: area.x,
            absolute_y: area.y,
        });
    }
    Err(CHANGED.into())
}

#[derive(Clone, Copy)]
struct Encoder {
    name: &'static str,
    args: &'static [&'static str],
    gpu: bool,
}
const ENCODERS: &[Encoder] = &[
    Encoder {
        name: "h264_nvenc",
        args: &["-preset", "p4", "-cq", "23"],
        gpu: true,
    },
    Encoder {
        name: "h264_qsv",
        args: &["-global_quality", "23"],
        gpu: true,
    },
    Encoder {
        name: "h264_amf",
        args: &["-quality", "balanced"],
        gpu: true,
    },
    Encoder {
        name: "libx264",
        args: &["-preset", "veryfast", "-crf", "23", "-pix_fmt", "yuv420p"],
        gpu: false,
    },
];

// FFmpeg's file protocol strips this prefix and opens the remaining native path
// verbatim. In particular, this is not a percent-encoded file:// URL.
pub(super) fn file_url(path: &Path) -> OsString {
    let mut url = OsString::from("file:");
    url.push(path);
    url
}

fn concat_entry(path: &Path) -> io::Result<String> {
    let name = path
        .to_str()
        .ok_or_else(|| io::Error::other("视频路径无法表示为 UTF-8"))?;
    if name.contains(['\r', '\n']) {
        return Err(io::Error::other("视频路径含换行符"));
    }
    // av_get_token preserves backslashes inside quotes. An apostrophe is
    // represented by ending the quote, escaping it, then reopening the quote.
    Ok(format!("file 'file:{}'\n", name.replace('\'', "'\\''")))
}

fn concat_index(dir: &Path, segments: &[String]) -> io::Result<fs::File> {
    let list = dir.join("segments.ffconcat");
    let mut entries = String::from("ffconcat version 1.0\n");
    for segment in segments {
        entries.push_str(&concat_entry(&dir.join(segment))?);
    }
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(entries.as_bytes())?;
    drop(temp.persist(&list)?);
    // The absolute file directives require -safe 0. Pin and verify the exact
    // bytes before FFmpeg opens the index, so another writer cannot add inputs.
    let mut guard = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&list)?;
    let metadata = guard.metadata()?;
    if !metadata.is_file()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || metadata.len() != entries.len() as u64
    {
        return Err(io::Error::other("录屏分段清单发生变化"));
    }
    let mut verified = Vec::with_capacity(entries.len());
    guard.read_to_end(&mut verified)?;
    if verified != entries.as_bytes() {
        return Err(io::Error::other("录屏分段清单发生变化"));
    }
    Ok(guard)
}

fn add_recording_input(
    cmd: &mut Command,
    dir: &Path,
    segments: &[String],
) -> Result<Option<fs::File>, String> {
    cmd.args(["-nostdin", "-protocol_whitelist", "file"]);
    match segments {
        [] => Err("没有可合并的视频片段".into()),
        [segment] => {
            // A single MKV only needs a container change.
            cmd.arg("-i").arg(file_url(&dir.join(segment)));
            Ok(None)
        }
        _ => {
            // The '?' in a Windows verbatim path truncates the concat demuxer's
            // base URL for relative entries. Use only our explicit file: URLs.
            let guard =
                concat_index(dir, segments).map_err(|e| format!("准备录屏分段清单失败 · {e}"))?;
            cmd.args(["-f", "concat", "-safe", "0", "-i"])
                .arg(file_url(&dir.join("segments.ffconcat")));
            Ok(Some(guard))
        }
    }
}
fn capture_cmd(tool: &Ffmpeg, r: RecordingRegion, dda: bool, enc: Encoder) -> Command {
    let mut cmd = tool.command();
    let size = format!("{}x{}", r.width, r.height);
    if dda {
        cmd.args(["-f", "lavfi", "-i"]).arg(format!(
            "ddagrab=output_idx={}:framerate=30:offset_x={}:offset_y={}:video_size={size}",
            r.monitor_index, r.offset_x, r.offset_y
        ));
        if !enc.gpu {
            cmd.args(["-vf", "hwdownload,format=bgra"]);
        }
    } else {
        cmd.args(["-f", "gdigrab", "-framerate", "30", "-offset_x"])
            .arg(r.absolute_x.to_string())
            .arg("-offset_y")
            .arg(r.absolute_y.to_string())
            .args(["-video_size", &size, "-i", "desktop"]);
    }
    cmd.args(["-an", "-c:v", enc.name]).args(enc.args);
    cmd
}
fn check_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("录屏已取消".into())
    } else {
        Ok(())
    }
}
fn run_cancellable(cmd: &Command, cancel: &AtomicBool, timeout: Duration) -> Result<(), String> {
    check_cancel(cancel)?;
    let mut child = Child::spawn(cmd, 0).map_err(|e| e.to_string())?;
    child.stdin.take();
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Err(e) = check_cancel(cancel) {
            let _ = child.finish(Duration::ZERO);
            return Err(e);
        }
        if child
            .done(Duration::from_millis(50))
            .map_err(|e| e.to_string())?
        {
            break;
        }
    }
    child.finish(Duration::ZERO).map(|_| ())
}
fn choose_encoder(
    tool: &Ffmpeg,
    r: RecordingRegion,
    cancel: &AtomicBool,
) -> Result<(bool, Encoder), String> {
    let mut error = String::new();
    for dda in [true, false] {
        if dda && r.monitor_index == u32::MAX {
            continue;
        }
        for &enc in ENCODERS {
            check_cancel(cancel)?;
            if !dda && enc.gpu {
                continue;
            }
            let mut cmd = capture_cmd(tool, r, dda, enc);
            cmd.args(["-frames:v", "1", "-f", "null", "-"]);
            match run_cancellable(&cmd, cancel, Duration::from_secs(4)) {
                Ok(_) => return Ok((dda, enc)),
                Err(e) => {
                    let source = if dda { "ddagrab" } else { "gdigrab" };
                    error = format!("{source} / {} · {e}", enc.name);
                }
            }
        }
    }
    check_cancel(cancel)?;
    Err(format!("屏幕采集或 H.264 编码不可用 · {error}"))
}

pub struct Recording {
    tool: Ffmpeg,
    dir: PathBuf,
    _parent_guard: PinnedDirectory,
    dir_guard: Option<PinnedDirectory>,
    area: Area,
    display: RecordingDisplay,
    dda: bool,
    encoder: Encoder,
    segments: Vec<String>,
    child: Option<Child>,
    segment_started: Option<Instant>,
    captured: Duration,
    next_segment: u32,
    finished: bool,
}

struct PinnedDirectory {
    file: fs::File,
    path: PathBuf,
}

fn pin_directory(path: &Path) -> io::Result<PinnedDirectory> {
    // Allow creation and editing of children while pinning the directory's name.
    let file = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    check_directory(&file)?;
    Ok(PinnedDirectory {
        file,
        path: path.to_owned(),
    })
}

fn check_directory(file: &fs::File) -> io::Result<()> {
    let metadata = file.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("录屏会话目录已被替换"));
    }
    Ok(())
}

const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CleanupPart {
    Segment,
    Index,
    Preview,
    Directory,
}

impl CleanupPart {
    fn labels(self) -> (&'static str, &'static str) {
        match self {
            Self::Segment => ("录屏分段", "MP4_CLEANUP_SEGMENT_FAILED"),
            Self::Index => ("录屏分段清单", "MP4_CLEANUP_INDEX_FAILED"),
            Self::Preview => ("录屏 MP4", "MP4_CLEANUP_PREVIEW_FAILED"),
            Self::Directory => ("录屏会话目录", "MP4_CLEANUP_DIR_FAILED"),
        }
    }
    fn failure(self, cause: io::Error) -> CleanupError {
        CleanupError {
            part: self,
            cause,
            rollback: None,
        }
    }
}

#[derive(Debug)]
pub struct CleanupError {
    part: CleanupPart,
    cause: io::Error,
    rollback: Option<(CleanupPart, io::Error)>,
}
impl CleanupError {
    pub fn report(&self, ticket: &Ticket) {
        let error = self.cause.to_string();
        ticket.error(self.part.labels().1, &error);
        ticket.error("MP4_CLEANUP_FAILED", &error);
        if let Some((part, cause)) = &self.rollback {
            ticket.error(part.labels().1, &cause.to_string());
            ticket.error("MP4_CLEANUP_ROLLBACK_FAILED", &cause.to_string());
        }
    }
    pub fn cause_is_in_use(&self) -> bool {
        matches!(self.cause.raw_os_error(), Some(32 | 33))
    }
    pub fn message(&self) -> String {
        let name = self.part.labels().0;
        if self.cause_is_in_use() {
            if self.part == CleanupPart::Preview {
                return "录像文件正在使用，请关闭占用它的程序后重试，也可尝试另存录像。".into();
            }
            return format!("{name}正在使用，请关闭占用它的程序后重试。");
        }
        format!("清理{name}失败 · {}", self.cause)
    }
}

fn disposition(file: &fs::File, delete: bool) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: delete };
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const info).cast(),
            size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Retain all DELETE handles until every file is marked. In particular, a
/// non-sharing player must never cost the user their recoverable segments.
fn delete_media_files(
    dir: &Path,
    last: u32,
    active: Option<&Ticket>,
) -> Result<bool, CleanupError> {
    let mut files = Vec::new();
    let names = (1..=last)
        .map(|n| (CleanupPart::Segment, format!("segment-{n:06}.mkv")))
        .chain([
            (CleanupPart::Index, "segments.ffconcat".into()),
            (CleanupPart::Preview, "recording.mp4".into()),
        ]);
    for (part, name) in names {
        let file = match fs::OpenOptions::new()
            .access_mode(DELETE | FILE_READ_ATTRIBUTES)
            .share_mode(SHARE_ALL)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(dir.join(name))
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(part.failure(e)),
        };
        let meta = file.metadata().map_err(|e| part.failure(e))?;
        if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(part.failure(io::Error::other("文件已被替换")));
        }
        if meta.file_attributes() & FILE_ATTRIBUTE_READONLY != 0 {
            return Err(part.failure(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "文件带有只读属性",
            )));
        }
        files.push((part, file));
    }
    // Cancellation may win while the files are being inspected. Once accepted,
    // a discard commits the complete set before passing the gate to cancellation.
    let _gate = active.map(|t| t.commit_gate.lock().unwrap_or_else(|p| p.into_inner()));
    if active.is_some_and(|t| t.cancelled.load(Ordering::Acquire)) {
        return Ok(false);
    }
    for (index, (part, file)) in files.iter().enumerate() {
        if let Err(e) = disposition(file, true) {
            let mut error = part.failure(e);
            for (previous, file) in files[..index].iter().rev() {
                if let Err(e) = disposition(file, false) {
                    error.rollback.get_or_insert((*previous, e));
                }
            }
            return Err(error);
        }
    }
    drop(files);
    Ok(true)
}

fn directory_id(file: &fs::File) -> io::Result<FILE_ID_INFO> {
    let mut id = FILE_ID_INFO::default();
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut id).cast(),
            size_of_val(&id) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if id.FileId.Identifier == [0; 16] {
        return Err(io::Error::other("无法确认录屏会话目录身份"));
    }
    Ok(id)
}

fn remove_session_directory(guard: PinnedDirectory) -> io::Result<()> {
    // ReOpenFile can reject directories. Use the path only to locate candidates,
    // and require the pinned volume and file ID before acting on a new handle.
    let id = directory_id(&guard.file)?;
    let reopen = |access| -> io::Result<fs::File> {
        let file = fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES | access)
            .share_mode(SHARE_ALL)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&guard.path)?;
        check_directory(&file)?;
        let actual = directory_id(&file)?;
        if actual.VolumeSerialNumber != id.VolumeSerialNumber
            || actual.FileId.Identifier != id.FileId.Identifier
        {
            return Err(io::Error::other("录屏会话目录已被替换"));
        }
        Ok(file)
    };
    // Keep the original directory alive across the handoff so its ID cannot
    // be reused. External locks must still prevent the DELETE open.
    let _anchor = reopen(0)?;
    drop(guard.file);
    let delete = reopen(DELETE)?;
    match disposition(&delete, true) {
        Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(()),
        other => other,
    }
}
pub struct PreparedRecording {
    tool: Ffmpeg,
    area: Area,
    display: RecordingDisplay,
    dda: bool,
    encoder: Encoder,
}

impl Recording {
    pub fn prepare(
        tool: Ffmpeg,
        area: Area,
        display: RecordingDisplay,
        cancel: &AtomicBool,
    ) -> Result<PreparedRecording, String> {
        let region = recording_region(area, &display)?;
        let (dda, encoder) = choose_encoder(&tool, region, cancel)?;
        Ok(PreparedRecording {
            tool,
            area,
            display,
            dda,
            encoder,
        })
    }
    pub fn start(
        prepared: PreparedRecording,
        session_parent: &Path,
        ticket: &Ticket,
    ) -> Result<Self, String> {
        let cancel = ticket.cancelled.as_ref();
        check_cancel(cancel)?;
        let PreparedRecording {
            tool,
            area,
            display,
            dda,
            encoder,
        } = prepared;
        fs::create_dir_all(session_parent).map_err(|e| format!("创建录屏恢复目录失败 · {e}"))?;
        let parent_guard =
            pin_directory(session_parent).map_err(|e| format!("打开录屏恢复目录失败 · {e}"))?;
        let dir = session_parent
            .canonicalize()
            .map_err(|e| format!("定位录屏恢复目录失败 · {e}"))?
            .join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).map_err(|e| format!("创建本次录屏目录失败 · {e}"))?;
        let dir_guard = pin_directory(&dir).map_err(|e| format!("打开本次录屏目录失败 · {e}"))?;
        let mut rec = Self {
            tool,
            dir,
            _parent_guard: parent_guard,
            dir_guard: Some(dir_guard),
            area,
            display,
            dda,
            encoder,
            segments: Vec::new(),
            child: None,
            segment_started: None,
            captured: Duration::ZERO,
            next_segment: 0,
            finished: false,
        };
        if let Err(e) = rec.resume(ticket) {
            if let Some(guard) = rec.dir_guard.take() {
                let _ = remove_session_directory(guard);
            }
            return Err(e);
        }
        if let Err(e) = check_cancel(cancel) {
            let _ = rec.discard(None).map_err(|e| e.message())?;
            return Err(e);
        }
        Ok(rec)
    }
    pub fn recovery_directory(&self) -> PathBuf {
        Self::shell_path(&self.dir)
    }
    fn shell_path(path: &Path) -> PathBuf {
        // Explorer accepts drive/UNC display names. File I/O keeps the verbatim
        // canonical path, including when an individual segment exceeds MAX_PATH.
        let mut components = path.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return path.to_owned();
        };
        let mut display = match prefix.kind() {
            Prefix::VerbatimDisk(letter) => PathBuf::from(format!("{}:\\", char::from(letter))),
            Prefix::VerbatimUNC(server, share) => {
                let mut server_name = OsString::from(r"\\");
                server_name.push(server);
                PathBuf::from(server_name).join(share)
            }
            _ => return path.to_owned(),
        };
        for component in components {
            if let Component::Normal(name) = component {
                display.push(name);
            }
        }
        display
    }
    pub fn has_segments(&self) -> bool {
        !self.segments.is_empty()
    }
    pub fn elapsed(&self) -> Duration {
        self.captured
            + self
                .segment_started
                .map(|i| i.elapsed())
                .unwrap_or_default()
    }
    /// Detect a driver disconnect or encoder termination before a user clicks Stop.
    pub fn check_running(&mut self) -> Result<(), String> {
        let exited = self
            .child
            .as_ref()
            .map(|c| c.done(Duration::ZERO))
            .transpose()
            .map_err(|e| e.to_string())?
            .unwrap_or(false);
        if exited {
            self.pause()?;
            return Err("采集进程提前退出".into());
        }
        Ok(())
    }
    pub fn resume(&mut self, ticket: &Ticket) -> Result<(), String> {
        if self.finished {
            return Err("录屏已经结束".into());
        }
        if self.child.is_some() {
            return Ok(());
        }
        check_cancel(&ticket.cancelled)?;
        let region = recording_region(self.area, &self.display)?;
        if self.dda && region.monitor_index == u32::MAX {
            return Err("录屏显示器的采集设备已变化，请重新框选".into());
        }
        self.next_segment += 1;
        let name = format!("segment-{:06}.mkv", self.next_segment);
        let mut cmd = capture_cmd(&self.tool, region, self.dda, self.encoder);
        // Matroska keeps completed clusters recoverable if Windows interrupts the process before the trailer.
        cmd.args([
            "-n",
            "-g",
            "60",
            "-cluster_time_limit",
            "1000",
            "-f",
            "matroska",
        ])
        .arg(file_url(&self.dir.join(&name)));
        self.child = Some(ticket.commit_if_active(|| {
            Child::spawn(&cmd, 0).map_err(|e| format!("无法启动录制 · {e}"))
        })?);
        self.segment_started = Some(Instant::now());
        Ok(())
    }
    pub fn pause(&mut self) -> Result<(), String> {
        let Some(mut child) = self.child.take() else {
            return Ok(());
        };
        if let Some(start) = self.segment_started.take() {
            self.captured += start.elapsed();
        }
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(b"q\n");
        }
        let name = format!("segment-{:06}.mkv", self.next_segment);
        let exit = child.finish(Duration::from_secs(8));
        if !fs::metadata(self.dir.join(&name)).is_ok_and(|m| m.len() > 0) {
            let error = exit.err().unwrap_or_else(|| "没有生成有效视频片段".into());
            return Err(format!("结束录屏分段失败 · {error}"));
        }
        // A stopped encoder may still have written recoverable Matroska clusters.
        self.segments.push(name);
        exit.map(|_| ())
            .map_err(|e| format!("结束录屏分段失败 · {e}"))
    }
    pub fn finish(
        &mut self,
        cancel: &AtomicBool,
        capture_stopped: impl FnOnce(),
    ) -> Result<PathBuf, String> {
        check_cancel(cancel)?;
        let file = self.dir.join("recording.mp4");
        if self.finished {
            return Ok(file);
        }
        self.pause()?;
        check_cancel(cancel)?;
        // Only the encoder's confirmed exit makes it safe to show a status
        // above the captured area on systems without capture exclusion.
        capture_stopped();
        let mut cmd = self.tool.command();
        let _index_guard = add_recording_input(&mut cmd, &self.dir, &self.segments)?;
        let candidate = tempfile::Builder::new()
            .prefix(".merging-")
            .suffix(".mp4")
            .tempfile_in(&self.dir)
            .map_err(|e| format!("创建录屏 MP4 临时文件失败 · {e}"))?
            .into_temp_path();
        cmd.args([
            "-map",
            "0:v:0",
            "-an",
            "-c:v",
            "copy",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
            "-y",
        ])
        .arg(file_url(&candidate));
        run_cancellable(&cmd, cancel, Duration::from_secs(600))
            .map_err(|e| format!("封装录屏 MP4 失败 · {e}"))?;
        let duration = movie_duration(&candidate).map_err(|e| format!("读取视频时长失败 · {e}"))?;
        check_cancel(cancel)?;
        candidate
            .persist(&file)
            .map_err(|e| format!("写入录屏 MP4 失败 · {e}"))?;
        self.captured = duration;
        self.finished = true;
        Ok(file)
    }
    pub fn clipboard_copy(&self, ticket: &Ticket) -> Result<tempfile::TempPath, String> {
        let cache = std::env::var_os("LESPORTAL_PLUGIN_CACHE_DIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or("缺少插件缓存目录")?;
        let cache = Self::shell_path(&cache).join("recordings");
        fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
        let _guard = pin_directory(&cache).map_err(|e| e.to_string())?;
        // Reserve a unique name. The regular export atomically replaces the empty
        // file. Until publication, dropping the TempPath rolls back this copy.
        let path = tempfile::Builder::new()
            .prefix("record-")
            .rand_bytes(12)
            .suffix(".mp4")
            .tempfile_in(cache)
            .map_err(|e| e.to_string())?
            .into_temp_path();
        self.save(&path, ticket)?;
        Ok(path)
    }
    pub fn save(&self, destination: &Path, ticket: &Ticket) -> Result<(), String> {
        let cancel = ticket.cancelled.as_ref();
        check_cancel(cancel)?;
        let failed = |code, reason: String| {
            if !cancel.load(Ordering::Acquire) {
                ticket.error(code, &reason);
            }
            reason
        };
        let io_failure = |code| move |e: io::Error| failed(code, e.to_string());
        if !self.finished {
            return Err(failed("MP4_SOURCE_UNFINISHED", "视频尚未合并完成".into()));
        }
        let src = self.dir.join("recording.mp4");
        let target_parent = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let filename = destination
            .file_name()
            .ok_or_else(|| failed("MP4_TARGET_NAME_INVALID", "无效的保存文件名".into()))?;
        let parent = target_parent
            .canonicalize()
            .map_err(io_failure("MP4_TARGET_DIR_FAILED"))?;
        let _destination_dir =
            pin_directory(&parent).map_err(io_failure("MP4_TARGET_DIR_PIN_FAILED"))?;
        let canonical_session = self
            .dir
            .canonicalize()
            .map_err(io_failure("MP4_RECOVERY_DIR_FAILED"))?;
        if parent.ancestors().any(|p| {
            p.as_os_str()
                .eq_ignore_ascii_case(canonical_session.as_os_str())
        }) {
            return Err(failed(
                "MP4_TARGET_IN_RECOVERY",
                "请选择录制临时目录以外的保存位置".into(),
            ));
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&parent)
            .map_err(io_failure("MP4_TEMP_CREATE_FAILED"))?;
        let mut from = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(src)
            .map_err(io_failure("MP4_SOURCE_OPEN_FAILED"))?;
        let metadata = from
            .metadata()
            .map_err(io_failure("MP4_SOURCE_METADATA_FAILED"))?;
        if !metadata.is_file()
            || metadata.len() == 0
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(failed(
                "MP4_SOURCE_INVALID",
                "录屏文件已发生变化，请检查恢复目录".into(),
            ));
        }
        let mut chunk = vec![0u8; 256 * 1024];
        loop {
            check_cancel(cancel)?;
            let n = from
                .read(&mut chunk)
                .map_err(io_failure("MP4_COPY_READ_FAILED"))?;
            if n == 0 {
                break;
            }
            tmp.write_all(&chunk[..n])
                .map_err(io_failure("MP4_COPY_WRITE_FAILED"))?;
        }
        tmp.as_file()
            .sync_all()
            .map_err(io_failure("MP4_FLUSH_FAILED"))?;
        ticket.commit_if_active(|| {
            tmp.persist(parent.join(filename))
                .map(|_| ())
                .map_err(|e| io_failure("MP4_REPLACE_FAILED")(e.error))
        })
    }
    /// A directory warning follows successful removal of all owned media.
    pub fn discard(
        &mut self,
        active: Option<&Ticket>,
    ) -> Result<Option<CleanupError>, CleanupError> {
        let _ = self.pause();
        self.finished = true;
        if self.dir_guard.is_none() || !delete_media_files(&self.dir, self.next_segment, active)? {
            return Ok(None);
        }
        Ok(self
            .dir_guard
            .take()
            .and_then(|guard| remove_session_directory(guard).err())
            .map(|e| CleanupPart::Directory.failure(e)))
    }
}
impl Drop for Recording {
    fn drop(&mut self) {
        let _ = self.pause();
    }
}

// The wall clock includes encoder startup and graceful shutdown. Use the actual
// ISO BMFF movie timescale for the player's time cursor and final frame.
fn movie_duration(path: &Path) -> io::Result<Duration> {
    let mut file = fs::File::open(path)?;
    let mut end = file.metadata()?.len();
    let mut in_movie = false;
    while file.stream_position()?.saturating_add(8) <= end {
        let start = file.stream_position()?;
        let mut header = [0u8; 8];
        file.read_exact(&mut header)?;
        let size = u32::from_be_bytes(header[0..4].try_into().unwrap());
        let len = match size {
            0 => end - start,
            1 => {
                let mut extended = [0; 8];
                file.read_exact(&mut extended)?;
                u64::from_be_bytes(extended)
            }
            n => u64::from(n),
        };
        let next = start
            .checked_add(len)
            .ok_or_else(|| io::Error::other("MP4 长度溢出"))?;
        if next < file.stream_position()? || next > end {
            return Err(io::Error::other("无效 MP4 容器"));
        }
        if !in_movie && &header[4..] == b"moov" {
            end = next;
            in_movie = true;
            continue;
        }
        if in_movie && &header[4..] == b"mvhd" {
            let mut vf = [0; 4];
            file.read_exact(&mut vf)?;
            let (skip, bytes) = match vf[0] {
                0 => (8, 4),
                1 => (16, 8),
                _ => return Err(io::Error::other("未知 MP4 版本")),
            };
            if file.stream_position()? + skip + 4 + bytes > next {
                return Err(io::Error::other("视频时长字段不完整"));
            }
            file.seek(SeekFrom::Current(skip as i64))?;
            let mut scale = [0; 4];
            file.read_exact(&mut scale)?;
            let timescale = u32::from_be_bytes(scale);
            let mut ticks = [0u8; 8];
            file.read_exact(&mut ticks[8 - bytes as usize..])?;
            if timescale == 0 {
                return Err(io::Error::other("无效视频时间基"));
            }
            let ticks = u64::from_be_bytes(ticks);
            let denominator = u64::from(timescale);
            return Ok(Duration::new(
                ticks / denominator,
                ((ticks % denominator) * 1_000_000_000 / denominator) as u32,
            ));
        }
        file.seek(SeekFrom::Start(next))?;
    }
    Err(io::Error::other("未找到 MP4 视频时长"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locked_preview_preserves_owned_files_and_discard_can_be_retried() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let files = [
            "segment-000001.mkv",
            "segments.ffconcat",
            "recording.mp4",
            "notes.txt",
        ];
        for name in files {
            fs::write(dir.join(name), name).unwrap();
        }
        let preview = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(dir.join("recording.mp4"))
            .unwrap();

        let error = delete_media_files(dir, 1, None).unwrap_err();
        assert_eq!(error.part, CleanupPart::Preview);
        assert_eq!(error.cause.raw_os_error(), Some(32));
        for name in files {
            assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), name);
        }

        drop(preview);
        assert!(delete_media_files(dir, 1, None).unwrap());
        for name in &files[..3] {
            assert!(!dir.join(name).exists());
        }
        assert_eq!(
            fs::read_to_string(dir.join("notes.txt")).unwrap(),
            "notes.txt"
        );
        assert!(remove_session_directory(pin_directory(dir).unwrap()).is_ok());
        assert!(dir.join("notes.txt").exists());
    }

    #[test]
    fn empty_directory_lock_is_reported_after_owned_media_is_gone() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("session");
        fs::create_dir(&dir).unwrap();
        let guard = pin_directory(&dir).unwrap();
        let external = pin_directory(&dir).unwrap();
        fs::write(dir.join("recording.mp4"), "preview").unwrap();
        assert!(delete_media_files(&dir, 0, None).unwrap());
        assert_eq!(
            remove_session_directory(guard).unwrap_err().raw_os_error(),
            Some(32)
        );
        assert!(!dir.join("recording.mp4").exists());
        drop(external);
        remove_session_directory(pin_directory(&dir).unwrap()).unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn single_segment_input_bypasses_concat() {
        let dir = Path::new(r"\\?\D:\录屏 #1\some folder");
        let mut cmd = Command::new("ffmpeg.exe");
        let segment = "segment-000001.mkv";
        assert!(
            add_recording_input(&mut cmd, dir, &[segment.into()])
                .unwrap()
                .is_none()
        );
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(args.len(), 5);
        assert_eq!(args[0], "-nostdin");
        assert_eq!(args[1], "-protocol_whitelist");
        assert_eq!(args[2], "file");
        assert_eq!(args[3], "-i");
        assert_eq!(
            args[4],
            r"file:\\?\D:\录屏 #1\some folder\segment-000001.mkv"
        );
    }

    #[test]
    fn concat_preserves_verbatim_unc_paths_and_quotes() {
        let segment = Path::new(r"\\?\UNC\server\share\甲's #1\segment-000002.mkv");
        let entry = concat_entry(segment).unwrap();
        assert_eq!(
            entry.trim_end(),
            r"file 'file:\\?\UNC\server\share\甲'\''s #1\segment-000002.mkv'"
        );
        assert!(concat_entry(Path::new("broken\npath")).is_err());
    }

    #[test]
    fn multiple_segments_use_a_pinned_local_file_index_in_order() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let segments = ["segment-000001.mkv".into(), "segment-000002.mkv".into()];
        let mut cmd = Command::new("ffmpeg.exe");
        let guard = add_recording_input(&mut cmd, &dir, &segments)
            .unwrap()
            .unwrap();
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(
            args[1..8],
            [
                "-protocol_whitelist",
                "file",
                "-f",
                "concat",
                "-safe",
                "0",
                "-i"
            ]
        );
        let list = dir.join("segments.ffconcat");
        assert_eq!(args[8], file_url(&list).as_os_str());
        assert!(fs::OpenOptions::new().write(true).open(&list).is_err());
        let expected = format!(
            "ffconcat version 1.0\n{}{}",
            concat_entry(&dir.join(&segments[0])).unwrap(),
            concat_entry(&dir.join(&segments[1])).unwrap()
        );
        assert_eq!(fs::read_to_string(&list).unwrap(), expected);
        drop(guard);
    }
}
