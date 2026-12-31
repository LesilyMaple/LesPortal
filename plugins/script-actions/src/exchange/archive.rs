//! ZIP32 records for the offline action package. The supported methods and
//! header checks follow the Host's package importer. Members are read as
//! bounded byte arrays; archive paths are never passed to filesystem writers.
use super::{MAX_FILE_BYTES, MAX_MANIFEST_BYTES, MAX_TOTAL_BYTES, invalid, open_input};
use flate2::{Decompress, FlushDecompress, Status};
use lesportal_protocol::MAX_SCRIPT_ITEMS;
use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};

const LOCAL: u32 = 0x04034b50;
const CENTRAL: u32 = 0x02014b50;
const END: u32 = 0x06054b50;
const DESCRIPTOR: u32 = 0x08074b50;
const MAX_PHYSICAL: u64 = (MAX_TOTAL_BYTES + 2 * 1024 * 1024) as u64;

fn u16at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}
fn header<const N: usize>(reader: &mut File) -> io::Result<[u8; N]> {
    let mut b = [0; N];
    reader.read_exact(&mut b)?;
    Ok(b)
}

#[derive(Clone)]
struct Member {
    name: String,
    flags: u16,
    method: u16,
    crc: u32,
    packed: u32,
    size: u32,
    offset: u32,
    data: u64,
}

fn check_member_path(name: &str) -> bool {
    match name
        .trim_end_matches('/')
        .split('/')
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["manifest.json"] => !name.ends_with('/'),
        ["icons"] => name == "icons/",
        ["icons", leaf] => {
            !name.ends_with('/')
                && leaf
                    .strip_suffix(".png")
                    .is_some_and(super::format::valid_id)
        }
        ["files"] => name == "files/",
        ["files", id] => name.ends_with('/') && super::format::valid_id(id),
        ["files", id, leaf] => {
            !name.ends_with('/')
                && super::format::valid_id(id)
                && super::native::check_filename(leaf).is_ok()
        }
        _ => false,
    }
}

fn extra(reader: &mut File, len: u16) -> io::Result<()> {
    let mut bytes = vec![0; usize::from(len)];
    reader.read_exact(&mut bytes)?;
    let mut p = bytes.as_slice();
    while !p.is_empty() {
        if p.len() < 4 {
            return Err(invalid("ZIP 扩展字段损坏。"));
        }
        let tag = u16at(p, 0);
        let size = usize::from(u16at(p, 2));
        if tag == 1 || tag == 0x7075 || size > p.len() - 4 {
            return Err(invalid("不支持 ZIP64、路径别名或损坏的扩展字段。"));
        }
        p = &p[4 + size..];
    }
    Ok(())
}

pub(super) struct Archive {
    file: File,
    members: BTreeMap<String, Member>,
}

impl Archive {
    pub fn open(path: &Path, budget: usize) -> io::Result<Self> {
        let mut file = open_input(path)?;
        let size = file.metadata()?.len();
        if !(22..=MAX_PHYSICAL).contains(&size) {
            return Err(invalid("动作包文件大小超出范围。"));
        }
        let tail_size = size.min(65557);
        file.seek(SeekFrom::End(-(tail_size as i64)))?;
        let mut tail = vec![0; tail_size as usize];
        file.read_exact(&mut tail)?;
        let end = (0..=tail.len() - 22)
            .rev()
            .find(|&i| {
                u32at(&tail, i) == END && i + 22 + usize::from(u16at(&tail, i + 20)) == tail.len()
            })
            .ok_or_else(|| invalid("找不到 ZIP 目录尾部。"))?;
        let b = &tail[end..];
        let count = usize::from(u16at(b, 10));
        let central = u64::from(u32at(b, 16));
        let central_end = size - tail_size + end as u64;
        if count == 0
            // manifest, files/, icons/, and at most one directory, script and icon per ID.
            || count > 3 * MAX_SCRIPT_ITEMS + 3
            || u32at(b, 4) != 0
            || u16at(b, 8) != u16at(b, 10)
            || central + u64::from(u32at(b, 12)) != central_end
        {
            return Err(invalid("ZIP 分卷、条目数或目录位置无效。"));
        }
        file.seek(SeekFrom::Start(central))?;
        let mut members = Vec::with_capacity(count);
        let mut names = HashSet::new();
        let mut total = 0u64;
        for _ in 0..count {
            let b = header::<46>(&mut file)?;
            if u32at(&b, 0) != CENTRAL || u16at(&b, 34) != 0 {
                return Err(invalid("ZIP 中央目录无效。"));
            }
            let len = usize::from(u16at(&b, 28));
            if !(1..=1024).contains(&len) {
                return Err(invalid("ZIP 路径为空或过长。"));
            }
            let mut raw = vec![0; len];
            file.read_exact(&mut raw)?;
            let name = String::from_utf8(raw).map_err(|_| invalid("ZIP 成员名称须为 UTF-8。"))?;
            if name.contains("//")
                || !check_member_path(&name)
                || !names.insert(name.trim_end_matches('/').to_lowercase())
            {
                return Err(invalid("动作包包含无效、越界或重复成员名。"));
            }
            let flags = u16at(&b, 8);
            let method = u16at(&b, 10);
            let attributes = u32at(&b, 38);
            let mode = (attributes >> 16) & 0xf000;
            let dir = name.ends_with('/');
            if flags & !0x080e != 0
                || !matches!(method, 0 | 8)
                || attributes & 0x400 != 0
                || (mode != 0 && mode != if dir { 0x4000 } else { 0x8000 })
                || (attributes & 0x10 != 0 && !dir)
            {
                return Err(invalid(
                    "动作包不支持加密、符号链接、重解析点或这种压缩方式。",
                ));
            }
            let packed = u32at(&b, 20);
            let size = u32at(&b, 24);
            let limit = if name == "manifest.json" {
                MAX_MANIFEST_BYTES
            } else if name.starts_with("icons/") {
                super::MAX_ICON_BYTES
            } else {
                MAX_FILE_BYTES
            };
            if size as usize > limit
                || packed as usize > limit + 65536
                || method == 0 && size != packed
                || dir && (size != 0 || packed > 65536 || u32at(&b, 16) != 0)
            {
                return Err(invalid("ZIP 成员的大小或类型无效。"));
            }
            total += u64::from(size);
            if total > budget as u64 {
                return Err(invalid("动作包或所选文件的解压总量超过 64 MiB。"));
            }
            extra(&mut file, u16at(&b, 30))?;
            file.seek_relative(i64::from(u16at(&b, 32)))?;
            members.push(Member {
                name,
                flags,
                method,
                crc: u32at(&b, 16),
                packed,
                size,
                offset: u32at(&b, 42),
                data: 0,
            });
        }
        if file.stream_position()? != central_end {
            return Err(invalid("ZIP 中央目录长度不一致。"));
        }
        members.sort_by_key(|m| m.offset);
        let mut next = 0;
        for m in &mut members {
            if u64::from(m.offset) != next {
                return Err(invalid("ZIP 本地成员重叠或包含未声明的数据。"));
            }
            file.seek(SeekFrom::Start(next))?;
            let h = header::<30>(&mut file)?;
            if u32at(&h, 0) != LOCAL
                || u16at(&h, 6) != m.flags
                || u16at(&h, 8) != m.method
                || usize::from(u16at(&h, 26)) != m.name.len()
            {
                return Err(invalid("ZIP 本地文件头与中央目录不一致。"));
            }
            for (o, expected) in [(14, m.crc), (18, m.packed), (22, m.size)] {
                let local = u32at(&h, o);
                if local != expected && !(m.flags & 8 != 0 && local == 0) {
                    return Err(invalid("ZIP 本地 CRC 或长度不一致。"));
                }
            }
            let mut raw = vec![0; m.name.len()];
            file.read_exact(&mut raw)?;
            if raw != m.name.as_bytes() {
                return Err(invalid("ZIP 本地路径与中央目录不一致。"));
            }
            extra(&mut file, u16at(&h, 28))?;
            m.data = file.stream_position()?;
            next = m.data + u64::from(m.packed);
            if next > central {
                return Err(invalid("ZIP 负载超出文件边界。"));
            }
            if m.flags & 8 != 0 {
                file.seek(SeekFrom::Start(next))?;
                let first = u32::from_le_bytes(header::<4>(&mut file)?);
                let crc = if first == DESCRIPTOR {
                    u32::from_le_bytes(header::<4>(&mut file)?)
                } else {
                    first
                };
                let lengths = header::<8>(&mut file)?;
                if crc != m.crc || u32at(&lengths, 0) != m.packed || u32at(&lengths, 4) != m.size {
                    return Err(invalid("ZIP 数据描述符不一致。"));
                }
                next = file.stream_position()?;
            }
        }
        if next != central {
            return Err(invalid("ZIP 含有隐藏或越界数据。"));
        }
        Ok(Self {
            file,
            members: members.into_iter().map(|m| (m.name.clone(), m)).collect(),
        })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.members.keys().map(String::as_str)
    }

    pub fn bytes(&mut self, name: &str, remaining: &mut usize) -> io::Result<Vec<u8>> {
        let m = self
            .members
            .get(name)
            .ok_or_else(|| invalid(format!("缺少动作包成员 {name}")))?;
        if m.size as usize > *remaining {
            return Err(invalid("所选文件超过总容量限制。"));
        }
        self.file.seek(SeekFrom::Start(m.data))?;
        let mut bytes = Vec::with_capacity(m.size as usize);
        let input = (&mut self.file).take(u64::from(m.packed));
        if m.method == 0 {
            input.take(u64::from(m.size)).read_to_end(&mut bytes)?;
        } else {
            let mut packed = Vec::with_capacity(m.packed as usize);
            let mut input = input;
            input.read_to_end(&mut packed)?;
            let mut decoder = Decompress::new(false);
            bytes.resize(m.size as usize + 1, 0);
            let status = decoder
                .decompress(&packed, &mut bytes, FlushDecompress::Finish)
                .map_err(|_| invalid("DEFLATE 压缩数据损坏。"))?;
            if status != Status::StreamEnd
                || decoder.total_in() != u64::from(m.packed)
                || decoder.total_out() != u64::from(m.size)
            {
                return Err(invalid("DEFLATE 结束标记或实际长度与 ZIP 清单不一致。"));
            }
            bytes.truncate(m.size as usize);
        }
        if bytes.len() != m.size as usize || crc32fast::hash(&bytes) != m.crc {
            return Err(invalid("ZIP 原始长度或 CRC32 校验失败。"));
        }
        *remaining -= bytes.len();
        Ok(bytes)
    }
}

fn half(out: &mut Vec<u8>, v: u16) {
    out.extend(v.to_le_bytes())
}
fn word(out: &mut Vec<u8>, v: u32) {
    out.extend(v.to_le_bytes())
}

pub fn write(
    file: &mut File,
    members: impl IntoIterator<Item = (String, impl AsRef<[u8]>)>,
) -> io::Result<()> {
    let mut center = vec![];
    let mut count = 0u16;
    for (name, bytes) in members {
        let bytes = bytes.as_ref();
        let n = bytes.len() as u32;
        let off = file.stream_position()? as u32;
        let mut body = vec![];
        for v in [20, 0x800, 0, 0, 0x21] {
            half(&mut body, v);
        }
        for v in [crc32fast::hash(bytes), n, n] {
            word(&mut body, v);
        }
        half(&mut body, name.len() as u16);
        half(&mut body, 0);
        file.write_all(&LOCAL.to_le_bytes())?;
        file.write_all(&body)?;
        file.write_all(name.as_bytes())?;
        file.write_all(bytes)?;
        word(&mut center, CENTRAL);
        half(&mut center, 20);
        center.extend(&body);
        for _ in 0..3 {
            half(&mut center, 0);
        }
        word(&mut center, 0);
        word(&mut center, off);
        center.extend(name.as_bytes());
        count += 1;
    }
    let start = file.stream_position()? as u32;
    file.write_all(&center)?;
    let mut end = vec![];
    word(&mut end, END);
    for v in [0, 0, count, count] {
        half(&mut end, v);
    }
    word(&mut end, center.len() as u32);
    word(&mut end, start);
    half(&mut end, 0);
    file.write_all(&end)
}
