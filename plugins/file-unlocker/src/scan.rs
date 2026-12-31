//! Read-only ownership evidence. An association does not prove a sharing
//! violation. No part of this module takes a process write or termination right.
pub(crate) mod local;
mod process;

use local::Entry;
use process::Instance;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Directory,
    Module,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Lock {
    pub path: PathBuf,
    pub identity: (u32, u64),
    /// Logical length at scan time. Never query the live path during display.
    #[serde(default)]
    pub size: Option<u64>,
    pub pid: u32,
    /// FILETIME creation ticks, or zero when only the PID could be read.
    pub created: u64,
    pub name: String,
    pub exe: Option<PathBuf>,
    pub kind: Kind,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Scan {
    pub target: PathBuf,
    pub identity: (u32, u64),
    pub is_dir: bool,
    pub files_checked: usize,
    pub elevated: bool,
    pub issues: Vec<String>,
    pub locks: Vec<Lock>,
}

pub fn identity(path: &Path) -> Option<(u32, u64)> {
    let (_parents, entry) = local::open_target(path).ok()?;
    (entry.id.1 != 0).then_some(entry.id)
}

pub fn process_matches(pid: u32, created: u64) -> bool {
    created != 0 && Instance::open(pid).is_some_and(|p| p.created == created && p.alive())
}

const MAX_ENTRIES: usize = 24_000;
const MAX_LOCKS: usize = 4096;
const BATCH: usize = 64;
const BUDGET: Duration = Duration::from_secs(10);
const UNREADABLE: &str = "部分目录或文件已变化或无法读取，检查不完整。";
const PROCESS_LIMIT: &str = "部分进程身份或模块无法验证，仅展示可确认的关联。";
const CHANGED: &str = "检查期间有程序退出或更换，请重新检查。";

struct Walker<'a> {
    result: Scan,
    cancel: &'a AtomicBool,
    start: Instant,
    entries: usize,
}

#[derive(Default)]
struct Candidate {
    created: u64,
    // Indices are valid only inside this batch. Never assign a process to
    // every item registered in a Restart Manager session.
    indices: Vec<usize>,
}

impl Walker<'_> {
    fn note(&mut self, message: &str) {
        if !self.result.issues.iter().any(|old| old == message) {
            self.result.issues.push(message.to_owned());
        }
    }

    fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
            || self.start.elapsed() >= BUDGET
            || self.result.locks.len() >= MAX_LOCKS
    }

    fn bounded(&self) -> bool {
        self.entries >= MAX_ENTRIES || self.stopped()
    }

    fn inspect(&mut self, files: &[Entry], images: bool) {
        if files.is_empty() || self.stopped() {
            return;
        }
        let directory = files[0].directory;
        let mut candidates = BTreeMap::<u32, Candidate>::new();
        let before = process::now();
        let mut needs_fallback = false;
        for (index, entry) in files.iter().enumerate() {
            if self.stopped() {
                return;
            }
            if !directory {
                self.result.files_checked += 1;
            }
            if let Some(users) = local::users(&entry.file) {
                for pid in users {
                    if pid != 0 && pid != std::process::id() {
                        candidates.entry(pid).or_default().indices.push(index);
                    }
                }
            } else {
                needs_fallback = true;
            }
        }

        // Restart Manager rejects directory paths. For ordinary files use
        // it as a fallback, for standalone files and images as a second source.
        if directory && needs_fallback {
            self.note("文件系统未提供部分目录自身的占用信息。");
        } else if !directory && (images || needs_fallback) && !self.stopped() {
            self.supplement(files, 0, needs_fallback, &mut candidates);
        }

        for (pid, candidate) in candidates {
            if self.stopped() {
                return;
            }
            self.record(pid, candidate, files, before, images);
        }
    }

    /// On filesystems without the per-file PID query, narrow only non-empty
    /// batches to singletons. The set returned for a folder is never a claim
    /// that each process opened every sibling file.
    fn supplement(
        &mut self,
        files: &[Entry],
        base: usize,
        narrow: bool,
        candidates: &mut BTreeMap<u32, Candidate>,
    ) {
        if self.stopped() {
            return;
        }
        let Some(mut owners) = process::restart_manager(files) else {
            self.note("系统未能完成文件关联复查，结果可能不完整。");
            return;
        };
        owners.retain(|(pid, _)| *pid != 0 && *pid != std::process::id());
        if narrow && files.len() > 1 && !owners.is_empty() {
            let mid = files.len() / 2;
            self.supplement(&files[..mid], base, true, candidates);
            self.supplement(&files[mid..], base + mid, true, candidates);
            return;
        }
        for (pid, created) in owners {
            let candidate = candidates.entry(pid).or_default();
            candidate.created = created;
            if files.len() == 1 {
                candidate.indices.push(base);
            }
        }
    }

    fn record(
        &mut self,
        pid: u32,
        mut candidate: Candidate,
        files: &[Entry],
        before: u64,
        images: bool,
    ) {
        let instance = Instance::open(pid);
        let mut created = 0;
        let mut exe = None;
        let mut loaded = Vec::new();
        if let Some(instance) = &instance {
            created = instance.created;
            if created > before
                || (candidate.created != 0 && candidate.created != created)
                || !instance.alive()
            {
                self.note(CHANGED);
                return;
            }
            exe = instance.executable();
            if images {
                if let Some(found) = process::loaded(pid, files, || self.stopped()) {
                    loaded = found;
                    candidate.indices.extend_from_slice(&loaded);
                } else if !self.stopped() {
                    self.note(PROCESS_LIMIT);
                }
            }
            if !instance.alive() {
                self.note(CHANGED);
                return;
            }
        }
        if exe.is_none() {
            self.note(PROCESS_LIMIT);
        }
        if candidate.indices.is_empty() {
            self.note("有程序与这批文件相关，但未能核对具体路径。");
            return;
        }
        let name = exe
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| if pid == 4 { "System" } else { "未知程序" }.to_owned());
        candidate.indices.sort_unstable();
        candidate.indices.dedup();
        for i in candidate.indices {
            if self.stopped() {
                break;
            }
            self.result.locks.push(Lock {
                path: files[i].path.clone(),
                identity: files[i].id,
                size: files[i].size,
                pid,
                created,
                name: name.clone(),
                exe: exe.clone(),
                kind: if files[i].directory {
                    Kind::Directory
                } else if loaded.contains(&i) {
                    Kind::Module
                } else {
                    Kind::File
                },
            });
        }
    }

    fn directory(&mut self, entry: Entry, depth: usize) {
        self.inspect(std::slice::from_ref(&entry), false);
        if self.stopped() {
            return;
        }
        if depth >= local::MAX_DEPTH {
            self.note("已到目录深度上限，请选择更小的范围。");
            return;
        }
        let Ok(read) = fs::read_dir(&entry.path) else {
            self.note(UNREADABLE);
            return;
        };
        let mut files = Vec::new();
        let mut images = Vec::new();
        for item in read {
            if self.bounded() {
                break;
            }
            self.entries += 1;
            let Ok(item) = item else {
                self.note(UNREADABLE);
                continue;
            };
            let child = match Entry::open(item.path()) {
                Ok(child) => child,
                Err(issue) => {
                    self.note(issue);
                    continue;
                }
            };
            if child.directory {
                // Do not retain pending files at every level of a deep tree.
                self.inspect(&files, false);
                self.inspect(&images, true);
                files.clear();
                images.clear();
                self.directory(child, depth + 1);
            } else {
                let image = possible_image(&child.path);
                let batch = if image { &mut images } else { &mut files };
                batch.push(child);
                if batch.len() == BATCH {
                    self.inspect(batch, image);
                    batch.clear();
                }
            }
        }
        self.inspect(&files, false);
        self.inspect(&images, true);
    }
}

fn possible_image(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    [
        "dll", "exe", "ocx", "pyd", "cpl", "ax", "node", "acm", "drv", "scr",
    ]
    .iter()
    .any(|candidate| ext.eq_ignore_ascii_case(candidate))
}

/// Run on a background worker. On cancellation, return the verified portion
/// rather than treating an interrupted pass as an empty or successful scan.
pub fn scan(target: &Path, cancel: &AtomicBool) -> Result<Scan, String> {
    scan_scope(target, cancel, true)
}

/// Revalidate one specific object before an action. In particular, a process
/// using a descendant is not evidence that it also holds the directory.
pub(crate) fn scan_one(target: &Path) -> Result<Scan, String> {
    scan_scope(target, &AtomicBool::new(false), false)
}

fn scan_scope(target: &Path, cancel: &AtomicBool, recursive: bool) -> Result<Scan, String> {
    let start = Instant::now();
    let (_parents, entry) = local::open_target(target)?;
    let mut walker = Walker {
        result: Scan {
            target: entry.path.clone(),
            identity: entry.id,
            is_dir: entry.directory,
            files_checked: 0,
            elevated: process::elevated(),
            issues: Vec::new(),
            locks: Vec::new(),
        },
        cancel,
        start,
        entries: 0,
    };
    if entry.directory && recursive {
        walker.directory(entry, 0);
    } else {
        let is_file = !entry.directory;
        walker.inspect(&[entry], is_file);
    }
    if cancel.load(Ordering::Relaxed) {
        walker.note("已停止检查，结果不完整。");
    } else if walker.start.elapsed() >= BUDGET {
        walker.note("已到检查时间上限，请缩小范围后重试。");
    } else if walker.bounded() {
        walker.note("检查范围或关联数量达到上限，请选择下级目录继续。");
    }
    walker
        .result
        .locks
        .sort_by(|a, b| a.path.cmp(&b.path).then(a.pid.cmp(&b.pid)));
    Ok(walker.result)
}
