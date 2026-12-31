use super::{CatalogResult, package_files::file_handle};
use lesportal_protocol::{
    MAX_MANIFEST_BYTES, Manifest,
    package::{MAX_EXECUTABLE_BYTES, MAX_TOTAL_RESOURCE_BYTES},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

pub(super) const LIMIT: u64 = MAX_EXECUTABLE_BYTES + MAX_TOTAL_RESOURCE_BYTES + 8 * 1024 * 1024;
fn u16at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}
struct Entry {
    raw: Vec<u8>,
    flags: u16,
    method: u16,
    crc: u32,
    packed: u32,
    size: u32,
    offset: u32,
}
pub(super) struct PackageZip<R = File> {
    file: R,
    entries: BTreeMap<String, Entry>,
    directories: Vec<String>,
    manifest: String,
    central: u64,
}

// The caller verifies the signed SHA-256 on this same locked file handle.
// Only the three Host-owned paths may appear, even in an official archive.
pub(crate) fn extract_host(file: File, root: &Path) -> Result<(), String> {
    let unpack = || -> CatalogResult<()> {
        let size = file.metadata()?.len();
        let mut zip = PackageZip::read_directory(file, size, 4096)?;
        if !zip.directories.is_empty()
            || !zip.entries.contains_key("LesPortal.exe")
            || !zip.entries.contains_key("App/Resources/LICENSE")
            || !zip
                .entries
                .keys()
                .any(|n| n.starts_with("App/Resources/THIRD-PARTY/"))
        {
            return Err("请选择完整的主程序更新小包。".into());
        }
        let mut remaining = 256 * 1024 * 1024_u64;
        for name in zip.entries.keys().cloned().collect::<Vec<_>>() {
            if !matches!(name.as_str(), "LesPortal.exe" | "App/Resources/LICENSE")
                && !name.starts_with("App/Resources/THIRD-PARTY/")
            {
                return Err("主程序更新包包含未授权文件。".into());
            }
            let size = u64::from(zip.entries[&name].size);
            remaining = remaining.checked_sub(size).ok_or("更新包解压体积超限。")?;
            let path = root.join(&name);
            std::fs::create_dir_all(path.parent().ok_or("无效的更新目录")?)?;
            let mut out = File::create_new(&path)?;
            zip.copy(&name, size, &mut out)?;
        }
        Ok(())
    };
    unpack().map_err(|e| format!("解压主程序更新包失败：{e}"))
}

impl PackageZip {
    pub(super) fn open(path: &Path) -> CatalogResult<Self> {
        if !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("zip"))
        {
            return Err("请选择 .zip 插件包或开发目录".into());
        }
        let file = file_handle(path)?;
        let size = file.metadata()?.len();
        Self::from_reader(file, size)
    }
}

impl<R: Read + Seek> PackageZip<R> {
    pub(super) fn from_reader(file: R, size: u64) -> CatalogResult<Self> {
        let mut zip = Self::read_directory(file, size, 256)?;
        let mut names = zip
            .entries
            .keys()
            .filter(|n| n.rsplit('/').next() == Some("manifest.json"));
        zip.manifest = match (names.next(), names.next()) {
            (Some(name), None) => name.clone(),
            _ => return Err("每个 ZIP 必须恰好有一份 manifest.json".into()),
        };
        Ok(zip)
    }
    fn read_directory(mut file: R, size: u64, max_entries: u16) -> CatalogResult<Self> {
        if !(22..=LIMIT).contains(&size) {
            return Err("ZIP 文件大小不在可接受范围".into());
        }
        let tail_len = size.min(65557);
        file.seek(SeekFrom::End(-(tail_len as i64)))?;
        let mut tail = vec![0; tail_len as usize];
        file.read_exact(&mut tail)?;
        let end = (0..=tail.len() - 22)
            .rev()
            .find(|&i| {
                tail[i..].starts_with(b"PK\x05\x06")
                    && i + 22 + u16at(&tail, i + 20) as usize == tail.len()
            })
            .ok_or("无法读取 ZIP 目录尾部")?;
        let e = &tail[end..];
        let count = u16at(e, 10);
        let central = u64::from(u32at(e, 16));
        let central_end = size - tail_len + end as u64;
        if u32at(e, 4) != 0
            || count != u16at(e, 8)
            || !(1..=max_entries).contains(&count)
            || central + u64::from(u32at(e, 12)) != central_end
        {
            return Err("不支持分卷、ZIP64 或异常的插件目录".into());
        }
        file.seek(SeekFrom::Start(central))?;
        let mut entries = BTreeMap::new();
        let mut directories = Vec::new();
        let mut names = std::collections::BTreeSet::new();
        for _ in 0..count {
            let mut b = [0; 46];
            file.read_exact(&mut b)?;
            if &b[..4] != b"PK\x01\x02" || u16at(&b, 34) != 0 {
                return Err("ZIP 中央目录无效".into());
            }
            let n = usize::from(u16at(&b, 28));
            if !(1..=1024).contains(&n) {
                return Err("ZIP 路径超长或为空".into());
            }
            let mut raw = vec![0; n];
            file.read_exact(&mut raw)?;
            let name = std::str::from_utf8(&raw)?.replace('\\', "/");
            let normalized = name.trim_end_matches('/');
            if normalized.is_empty()
                || normalized.split('/').any(|s| {
                    s.is_empty()
                        || s == "."
                        || s == ".."
                        || s.ends_with([' ', '.'])
                        || s.chars().any(|c| c.is_control() || "<>:\"|?*".contains(c))
                })
                || !names.insert(normalized.to_lowercase())
            {
                return Err("ZIP 包含重复或不安全的路径".into());
            }
            let flags = u16at(&b, 8);
            let method = u16at(&b, 10);
            let unix_kind = (u32at(&b, 38) >> 16) & 0xf000;
            if flags & !0x080e != 0
                || !matches!(method, 0 | 8)
                || !matches!(unix_kind, 0 | 0x4000 | 0x8000)
                || u32at(&b, 38) & 0x400 != 0
            {
                return Err("不支持加密、链接或此压缩格式".into());
            }
            file.seek_relative(i64::from(u16at(&b, 30)) + i64::from(u16at(&b, 32)))?;
            if name.ends_with('/') {
                directories.push(name);
            } else {
                entries.insert(
                    name,
                    Entry {
                        raw,
                        flags,
                        method,
                        crc: u32at(&b, 16),
                        packed: u32at(&b, 20),
                        size: u32at(&b, 24),
                        offset: u32at(&b, 42),
                    },
                );
            }
        }
        if file.stream_position()? != central_end {
            return Err("ZIP 中央目录长度不一致".into());
        }
        Ok(Self {
            file,
            entries,
            directories,
            manifest: String::new(),
            central,
        })
    }
    fn copy(&mut self, name: &str, limit: u64, out: &mut impl Write) -> CatalogResult<()> {
        let e = self.entries.get(name).ok_or("ZIP 缺少清单指定的文件")?;
        if u64::from(e.size) > limit {
            return Err("ZIP 解压内容超出限制".into());
        }
        self.file.seek(SeekFrom::Start(u64::from(e.offset)))?;
        let mut h = [0; 30];
        self.file.read_exact(&mut h)?;
        if &h[..4] != b"PK\x03\x04"
            || u16at(&h, 6) != e.flags
            || u16at(&h, 8) != e.method
            || u16at(&h, 26) as usize != e.raw.len()
        {
            return Err("ZIP 本地文件头不一致".into());
        }
        let mut raw = vec![0; e.raw.len()];
        self.file.read_exact(&mut raw)?;
        if raw != e.raw {
            return Err("ZIP 本地路径不一致".into());
        }
        self.file.seek_relative(i64::from(u16at(&h, 28)))?;
        if self.file.stream_position()? + u64::from(e.packed) > self.central {
            return Err("ZIP 数据越界".into());
        }
        let input = (&mut self.file).take(u64::from(e.packed));
        let mut source: Box<dyn Read + '_> = match e.method {
            0 => Box::new(input),
            8 => Box::new(flate2::read::DeflateDecoder::new(input)),
            _ => unreachable!(),
        };
        let mut n = 0u64;
        let mut hash = crc32fast::Hasher::new();
        let mut buf = [0u8; 32768];
        loop {
            let read = source.read(&mut buf)?;
            if read == 0 {
                break;
            }
            n += read as u64;
            if n > u64::from(e.size) {
                return Err("ZIP 实际解压内容超过声明".into());
            }
            hash.update(&buf[..read]);
            out.write_all(&buf[..read])?;
        }
        if n != u64::from(e.size) || hash.finalize() != e.crc {
            return Err("ZIP 文件长度或 CRC 校验失败".into());
        }
        Ok(())
    }
    pub(super) fn manifest(&mut self) -> CatalogResult<(Vec<u8>, Manifest)> {
        let mut bytes = Vec::new();
        self.copy(
            &self.manifest.clone(),
            MAX_MANIFEST_BYTES as u64,
            &mut bytes,
        )?;
        let manifest = Manifest::parse(&bytes)?;
        Ok((bytes, manifest))
    }
    pub(super) fn check_files(&self, manifest: &Manifest) -> CatalogResult<()> {
        let folder = self.manifest.strip_suffix("manifest.json").unwrap();
        let mut expected = BTreeSet::from([
            self.manifest.clone(),
            format!("{folder}{}", manifest.entrypoint.replace('\\', "/")),
        ]);
        for file in &manifest.package_files {
            let name = format!("{folder}{}", file.path.replace('\\', "/"));
            if !self
                .entries
                .get(&name)
                .is_some_and(|entry| u64::from(entry.size) == file.size)
            {
                return Err(format!("ZIP 资源缺失或大小不符：{}", file.path).into());
            }
            expected.insert(name);
        }
        if expected.iter().ne(self.entries.keys())
            || self
                .directories
                .iter()
                .any(|dir| !expected.iter().any(|name| name.starts_with(dir)))
        {
            return Err("ZIP 成员与清单声明的文件集合不符".into());
        }
        Ok(())
    }

    pub(super) fn package_file(
        &mut self,
        path: &Path,
        limit: u64,
        output: &mut File,
    ) -> CatalogResult<()> {
        let folder = self.manifest.strip_suffix("manifest.json").unwrap();
        self.copy(
            &format!("{folder}{}", path.to_string_lossy().replace('\\', "/")),
            limit,
            output,
        )
    }
}
