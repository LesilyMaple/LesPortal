//! Offline bundle verification and integrity checks shared with GitHub downloads.
pub(crate) mod download;
pub(crate) mod github;
use crate::{catalog::Catalog, installation};
use lesportal_protocol::{
    HOST_API,
    package::{MAX_EXECUTABLE_BYTES, MAX_TOTAL_RESOURCE_BYTES},
};
use ring::signature::{ED25519, UnparsedPublicKey};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

const INDEX: &str = "catalog-v1.json";
pub(crate) const BUNDLED: &str = "App/Bundled";
pub(crate) const ASSETS: &str = "https://github.com/LesilyMaple/LesPortal/releases/download/";
const KEY: &[u8; 32] = include_bytes!("../catalog-key.bin");
const INDEX_LIMIT: u64 = 2 * 1024 * 1024;

#[derive(Deserialize)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Deserialize)]
struct Index {
    format: u32,
    plugins: Vec<Entry>,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Entry {
    pub plugin_id: String,
    pub name: String,
    pub description: String,
    pub notes: String,
    pub version: String,
    pub host_api_min: String,
    pub host_api_max: String,
    pub sha256: String,
    pub content_hash: String,
    pub size: u64,
    filename: String,
    tag: String,
    #[serde(skip)]
    directory: PathBuf,
}

impl Entry {
    pub(crate) fn bundled_path(&self) -> PathBuf {
        self.directory.join(&self.filename)
    }

    pub fn compatible(&self) -> bool {
        let host = Version::parse(HOST_API).expect("Host API version");
        Version::parse(&self.host_api_min).is_ok_and(|min| min <= host)
            && Version::parse(&self.host_api_max).is_ok_and(|max| host < max)
    }
}

fn hex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != 2 * N || !s.is_ascii() {
        return None;
    }
    let mut bytes = [0; N];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(bytes)
}

fn valid_part(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.len() <= 180
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
}

pub(crate) fn verified_payload(bytes: &[u8]) -> Result<String, String> {
    let signed: Envelope =
        serde_json::from_slice(bytes).map_err(|_| "无法读取官方目录，请重新获取。")?;
    let sig = hex::<64>(&signed.signature).ok_or("官方目录签名格式错误。")?;
    UnparsedPublicKey::new(&ED25519, KEY)
        .verify(signed.payload.as_bytes(), &sig)
        .map_err(|_| "官方目录签名校验失败，已停止使用该目录。")?;
    Ok(signed.payload)
}

fn parse(bytes: &[u8], directory: &Path) -> Result<Vec<Entry>, String> {
    let mut index: Index =
        serde_json::from_str(&verified_payload(bytes)?).map_err(|_| "官方目录内容无效。")?;
    if index.format != 1 || index.plugins.is_empty() {
        return Err("无法识别官方目录版本或目录为空。".into());
    }
    let mut ids = HashSet::new();
    let mut files = HashSet::new();
    for entry in &mut index.plugins {
        if !valid_part(&entry.filename)
            || !entry.filename.ends_with(".zip")
            || !valid_part(&entry.tag)
            || !entry.tag.starts_with("plugins-")
            || !valid_part(&entry.plugin_id)
            || entry.name.is_empty()
            || !ids.insert(entry.plugin_id.to_ascii_lowercase())
            || !files.insert(entry.filename.to_ascii_lowercase())
            || !Version::parse(&entry.version).is_ok_and(|v| v.pre.is_empty() && v.build.is_empty())
            || Version::parse(&entry.host_api_min).is_err()
            || Version::parse(&entry.host_api_max).is_err()
            || hex::<32>(&entry.sha256).is_none()
            || hex::<32>(&entry.content_hash).is_none()
            || entry.size == 0
            || entry.size > MAX_EXECUTABLE_BYTES + MAX_TOTAL_RESOURCE_BYTES + 8 * 1024 * 1024
        {
            return Err("官方插件信息有误，请重新获取目录。".into());
        }
        entry.directory = directory.to_owned();
    }
    // Verify older signed snapshots in full before filtering retired packages.
    index
        .plugins
        .retain(|entry| crate::catalog::retired_plugin(&entry.plugin_id).is_none());
    Ok(index.plugins)
}

fn from_directory(dir: &Path) -> Result<Vec<Entry>, String> {
    let mut bytes = Vec::new();
    crate::catalog::update_file(&dir.join(INDEX))
        .map_err(io::Error::other)
        .and_then(|f| f.take(INDEX_LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("无法读取随附的官方目录，请重新获取完整发行包。{e}"))?;
    if bytes.len() as u64 > INDEX_LIMIT {
        return Err("随附的官方目录过大。".into());
    }
    parse(&bytes, dir)
}

pub(crate) fn bundled() -> Result<Vec<Entry>, String> {
    let app = installation::current().map_err(|e| e.to_string())?;
    let dir = app.directory.join(if installation::switchable() {
        BUNDLED
    } else {
        "official-plugins"
    });
    if !dir.try_exists().map_err(|e| e.to_string())? {
        return Ok(vec![]);
    }
    let _guard = crate::catalog::profile_directory(&dir).map_err(|e| e.to_string())?;
    from_directory(&dir)
}

enum PackageSource<'a> {
    Bundled(&'a Path),
    Github(&'a str),
}

// Keep incomplete or corrupt data out of the installation queue.
pub(crate) fn package(entry: &Entry, destination: &Path) -> Result<(), String> {
    if !entry.compatible() {
        return Err("插件与当前主程序不兼容，请先更新 LesPortal。".into());
    }
    verified_package(
        destination,
        entry.size,
        &entry.sha256,
        PackageSource::Bundled(&entry.bundled_path()),
    )
}

fn verified_package(
    destination: &Path,
    size: u64,
    sha256: &str,
    source: PackageSource<'_>,
) -> Result<(), String> {
    let parent = destination.parent().ok_or("缺少插件暂存目录。")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut written = 0;
    let sink = tmp.as_file_mut();
    let mut consume = |data: &[u8]| -> io::Result<()> {
        written += data.len() as u64;
        if written > size {
            return Err(io::Error::other("插件包过大"));
        }
        hash.update(data);
        sink.write_all(data)
    };
    match source {
        PackageSource::Bundled(path) => {
            let mut copy = || -> io::Result<()> {
                if !fs::symlink_metadata(path)?.is_file() {
                    return Err(io::Error::other("随附插件必须是普通文件"));
                }
                let mut file = crate::catalog::update_file(path).map_err(io::Error::other)?;
                let mut buf = [0; 65536];
                loop {
                    let n = file.read(&mut buf)?;
                    if n == 0 {
                        return Ok(());
                    }
                    consume(&buf[..n])?;
                }
            };
            copy().map_err(|e| format!("读取随附插件失败，请重新获取完整发行包。{e}"))?;
        }
        PackageSource::Github(url) => download::stream(url, &mut consume)?,
    }
    if written != size || format!("{:x}", hash.finalize()) != sha256 {
        return Err("插件包的大小或 SHA-256 不匹配，已取消安装。".into());
    }
    tmp.persist_noclobber(destination)
        .map_err(|e| e.error.to_string())?;
    Ok(())
}

pub(crate) fn verify_command(mut args: impl Iterator<Item = OsString>) -> Option<ExitCode> {
    if args.next()?.as_os_str() != "--verify-official-bundle" {
        return None;
    }
    let mut verify = || -> Result<(), String> {
        let path = args.next().ok_or("缺少官方插件目录")?;
        if args.next().is_some() {
            return Err("只接受一个官方插件目录".into());
        }
        let entries = from_directory(Path::new(&path))?;
        let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
        let catalog = Catalog::open(scratch.path())?;
        catalog.remember_official(&entries)?;
        if !catalog.prepare_official(&entries)? {
            return Err("未进入首次选择流程".into());
        }
        let installed = catalog.list()?;
        if installed.len() != entries.len()
            || !entries.iter().all(|e| {
                installed.iter().any(|p| {
                    !p.enabled
                        && p.manifest.plugin_id == e.plugin_id
                        && p.manifest.version == e.version
                })
            })
        {
            return Err("实际预装记录与官方目录不一致".into());
        }
        Ok(())
    };
    Some(match verify() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("官方插件发行校验失败：{error}");
            ExitCode::FAILURE
        }
    })
}
