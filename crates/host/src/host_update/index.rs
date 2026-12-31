//! Authenticated, release-specific descriptors. A plugin catalog cannot select a Host update.
use crate::{catalog, official};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek},
    path::Path,
};

pub(super) const NAME: &str = "host-v2.json";
const BASE: &str = "https://raw.githubusercontent.com/LesilyMaple/LesPortal/official-plugins/";
const LIMIT: u64 = 256 * 1024;
pub(super) const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    format: u32,
    kind: String,
    channel: String,
    version: String,
    min_version: String,
    published_at: String,
    notes: String,
    tag: String,
    assets: [Asset; 1],
}

#[derive(Clone, Deserialize)]
pub(super) struct Asset {
    edition: String,
    pub filename: String,
    pub size: u64,
    sha256: String,
}

#[derive(Clone)]
pub(super) struct Release {
    pub version: String,
    pub notes: String,
    pub asset: Asset,
    pub envelope: Vec<u8>,
}

fn stable(raw: &str) -> Result<Version, String> {
    let version = Version::parse(raw).map_err(|_| "无法识别主程序版本。")?;
    if !version.pre.is_empty() || !version.build.is_empty() {
        return Err("当前仅支持稳定版。".into());
    }
    Ok(version)
}

impl Release {
    fn parse(envelope: Vec<u8>) -> Result<Self, String> {
        let data = official::verified_payload(&envelope)?;
        let index: Index = serde_json::from_str(&data).map_err(|_| "主程序更新目录格式错误。")?;
        let v = stable(&index.version)?;
        let minimum = stable(&index.min_version)?;
        if index.format != 2
            || index.kind != "lesportal-host"
            || index.channel != "stable"
            || index.tag != format!("windows-{v}")
            || index.published_at.is_empty()
            || minimum > v
            || index.notes.len() > 16384
        {
            return Err("此文件不是受支持的主程序稳定版目录。".into());
        }
        if minimum > stable(VERSION)? {
            return Err("当前版本过旧，请先下载完整发行包。".into());
        }
        let [asset] = index.assets;
        if asset.edition != "standalone"
            || asset.filename != format!("LesPortal-Host-Update-{v}-win-x64.zip")
            || !(1..=128 * 1024 * 1024).contains(&asset.size)
            || asset.sha256.len() != 64
            || !asset.sha256.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err("主程序包类型、名称、大小或摘要格式无效。".into());
        }
        Ok(Self {
            version: index.version,
            notes: index.notes,
            asset,
            envelope,
        })
    }
    pub fn online() -> Result<Option<Self>, String> {
        official::download::get_optional(&format!("{BASE}{NAME}"), LIMIT)
            .map_err(|e| e.replace("插件", "更新包"))?
            .map(Self::parse)
            .transpose()
    }
    pub fn local(dir: &Path) -> Result<Self, String> {
        let mut data = Vec::new();
        let file = catalog::update_file(&dir.join(NAME))
            .map_err(|_| format!("请将同一版本的 {NAME} 放在更新包旁。"))?;
        file.take(LIMIT + 1)
            .read_to_end(&mut data)
            .map_err(|e| e.to_string())?;
        if data.len() as u64 > LIMIT {
            return Err("主程序更新目录过大。".into());
        }
        Self::parse(data)
    }
    pub fn newer(&self) -> bool {
        stable(&self.version).unwrap() > stable(VERSION).unwrap()
    }
    pub fn url(&self) -> String {
        format!(
            "{}windows-{}/{}",
            official::ASSETS,
            self.version,
            self.asset.filename
        )
    }
    pub fn verify(&self, path: &Path) -> Result<File, String> {
        if path.file_name() != Some(self.asset.filename.as_ref()) {
            return Err("请选择与当前发行类型和目录版本匹配的主程序更新包。".into());
        }
        let mut file = catalog::update_file(path).map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        let size = std::io::copy(&mut (&mut file).take(self.asset.size + 1), &mut hash)
            .map_err(|e| e.to_string())?;
        if size != self.asset.size
            || !format!("{:x}", hash.finalize()).eq_ignore_ascii_case(&self.asset.sha256)
        {
            return Err("主程序更新包大小或 SHA-256 不匹配，请重新下载。".into());
        }
        file.rewind().map_err(|e| e.to_string())?;
        Ok(file)
    }
}

// Packaging uses the same signed-index parser and locked-file extraction as the updater.
// This read-only check accepts the current version and never launches the supplied file.
pub(super) fn verify_distribution(path: &Path) -> Result<(), String> {
    let release = Release::local(path.parent().ok_or("请指定更新包路径。")?)?;
    if release.version != VERSION {
        return Err("发行包版本与核验程序不一致。".into());
    }
    let file = release.verify(path)?;
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    catalog::extract_host(file, temp.path())?;
    Ok(())
}
