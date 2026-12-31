use super::process;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf, Prefix},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
};

const SETTINGS: &str = "recording-tool.json";

/// The saved selection, without an executable handle. A matching display
/// label alone does not imply that the selected binary is unchanged.
#[derive(Clone, Eq, PartialEq)]
pub struct FfmpegSettings {
    path: PathBuf,
    digest: String,
    version: String,
}

impl FfmpegSettings {
    /// Read only the settings file. Starting a recording still requires Ffmpeg::load.
    pub fn read(directory: &Path) -> Result<Option<Self>, ToolError> {
        let invalid = |why: String| {
            failure(
                "FFMPEG_CONFIG_INVALID",
                &why,
                "录屏设置不可用，请重新选择 FFmpeg",
            )
        };
        let file = match OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(directory.join(SETTINGS))
        {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            other => other.map_err(|e| invalid(e.to_string()))?,
        };
        let meta = file.metadata().map_err(|e| invalid(e.to_string()))?;
        if !meta.is_file()
            || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || meta.len() > 128 * 1024
        {
            return Err(invalid(String::new()));
        }
        let record: Value =
            serde_json::from_reader(file.take(128 * 1024)).map_err(|e| invalid(e.to_string()))?;
        let field = |key: &str| record[key].as_str().ok_or_else(|| invalid(String::new()));
        Ok(Some(Self {
            path: PathBuf::from(field("path")?),
            digest: field("sha256")?.to_owned(),
            version: field("version")?.to_owned(),
        }))
    }

    /// Callers may impose stricter local-volume checks before verification.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn label(&self) -> String {
        format!("FFmpeg {} · {}", self.version, self.path.display())
    }
}

// Keep the confirmed executable open without write/delete sharing from the first
// capability query until the last decoder in a recording session has exited.
#[derive(Clone)]
pub struct Ffmpeg {
    _guard: Arc<File>,
    record: FfmpegSettings,
}

pub struct ToolError {
    pub code: &'static str,
    /// For extracting a system error code only. May include private paths.
    pub cause: String,
    pub message: String,
}

fn checked_version(text: &str) -> Option<&str> {
    let version = text
        .strip_prefix("ffmpeg version ")?
        .split_whitespace()
        .next()?;
    let major = version
        .trim_start_matches('n')
        .split('.')
        .next()?
        .parse::<u32>()
        .ok()?;
    (major >= 6 && version.len() <= 120 && version.is_ascii()).then_some(version)
}

fn failure(code: &'static str, cause: &str, message: &str) -> ToolError {
    ToolError {
        code,
        cause: cause.to_owned(),
        message: message.to_owned(),
    }
}

impl Ffmpeg {
    fn pin(path: PathBuf, cancelled: &AtomicBool) -> Result<Self, ToolError> {
        let local = matches!(path.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)));
        if !local
            || !path.is_absolute()
            || !path
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("ffmpeg.exe"))
        {
            return Err(failure(
                "FFMPEG_PATH_INVALID",
                "",
                "请选择本机磁盘上的 ffmpeg.exe",
            ));
        }
        let read = || -> io::Result<(File, String)> {
            let mut file = OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)?;
            let meta = file.metadata()?;
            if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(io::Error::other("请选择实际程序文件"));
            }
            let mut digest = Sha256::new();
            let mut chunk = [0u8; 64 * 1024];
            loop {
                if cancelled.load(Ordering::Acquire) {
                    return Err(io::Error::other("已取消"));
                }
                let n = file.read(&mut chunk)?;
                if n == 0 {
                    break;
                }
                digest.update(&chunk[..n]);
            }
            Ok((file, format!("{:x}", digest.finalize())))
        };
        let (file, digest) = read().map_err(|e| {
            failure(
                "FFMPEG_OPEN_FAILED",
                &e.to_string(),
                "无法读取 FFmpeg，请重新选择程序",
            )
        })?;
        Ok(Self {
            _guard: Arc::new(file),
            record: FfmpegSettings {
                path,
                digest,
                version: String::new(),
            },
        })
    }

    pub fn configured_label(directory: &Path) -> Result<Option<String>, ToolError> {
        Ok(FfmpegSettings::read(directory)?.map(|record| record.label()))
    }

    pub fn settings(&self) -> &FfmpegSettings {
        &self.record
    }

    pub fn load(directory: &Path, cancelled: &AtomicBool) -> Result<Option<Self>, ToolError> {
        let Some(record) = FfmpegSettings::read(directory)? else {
            return Ok(None);
        };
        Self::verify(record, cancelled).map(Some)
    }

    pub fn verify(record: FfmpegSettings, cancelled: &AtomicBool) -> Result<Self, ToolError> {
        let mut tool = Self::pin(record.path, cancelled)?;
        if record.digest != tool.record.digest {
            return Err(failure(
                "FFMPEG_CHANGED",
                "",
                "FFmpeg 文件已变更，请重新选择并检测",
            ));
        }
        tool.record.version = record.version;
        Ok(tool)
    }

    pub fn detect(path: PathBuf, cancelled: &AtomicBool) -> Result<Self, ToolError> {
        let mut tool = Self::pin(path, cancelled)?;
        let query = |flag: &str| {
            let mut cmd = Command::new(&tool.record.path);
            cmd.args(["-hide_banner", "-nostdin", flag]);
            process::run_cancellable(
                &cmd,
                &[],
                512 * 1024,
                Duration::from_secs(5),
                Some(cancelled),
            )
            .map(|data| String::from_utf8_lossy(&data).into_owned())
            .map_err(|cause| {
                failure(
                    "FFMPEG_PROBE_FAILED",
                    &cause,
                    "检测失败，请选择可运行的 Windows 版 FFmpeg",
                )
            })
        };
        let banner = query("-version")?;
        let version = checked_version(&banner).ok_or_else(|| {
            failure(
                "FFMPEG_VERSION_UNSUPPORTED",
                "",
                "请选择 FFmpeg 6.0 或更高版本的正式版",
            )
        })?;
        for (flag, needed) in [
            ("-encoders", &["libx264", "png", "pam"][..]),
            ("-decoders", &["h264"][..]),
            ("-devices", &["gdigrab"][..]),
            ("-formats", &["matroska", "mp4", "concat", "image2pipe"][..]),
            ("-filters", &["fps", "scale"][..]),
        ] {
            let list = query(flag)?;
            for name in needed {
                if !list.lines().any(|line| {
                    line.split_whitespace()
                        .nth(1)
                        .is_some_and(|names| names.split(',').any(|item| item == *name))
                }) {
                    return Err(failure(
                        "FFMPEG_FEATURE_MISSING",
                        "",
                        &format!("缺少 {name}，请选择包含该组件的 FFmpeg 版本"),
                    ));
                }
            }
        }
        tool.record.version = version.to_owned();
        Ok(tool)
    }

    pub fn save(&self, directory: &Path) -> Result<(), ToolError> {
        let write = || -> Result<(), String> {
            let mut temp = tempfile::NamedTempFile::new_in(directory).map_err(|e| e.to_string())?;
            let record = json!({
                "path": self.record.path.to_str().ok_or("程序路径编码无效")?,
                "sha256": self.record.digest, "version": self.record.version
            });
            writeln!(temp, "{record}").map_err(|e| e.to_string())?;
            temp.as_file().sync_all().map_err(|e| e.to_string())?;
            temp.persist(directory.join(SETTINGS))
                .map(|_| ())
                .map_err(|e| e.error.to_string())
        };
        write().map_err(|e| {
            failure(
                "FFMPEG_SAVE_FAILED",
                &e,
                "设置未保存，请检查插件数据目录能否写入后重试",
            )
        })
    }

    pub fn label(&self) -> String {
        self.record.label()
    }

    pub fn command(&self) -> Command {
        let mut cmd = Command::new(&self.record.path);
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostats"]);
        cmd
    }
}
