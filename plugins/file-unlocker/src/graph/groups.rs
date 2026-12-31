//! Keep an edge tied to a specific scan row even when visually bundling files.
use super::{Kind, Lock};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::Path,
};

pub(super) struct Bundle {
    pub(super) indices: Vec<usize>,
    pub(super) count: usize,
}

impl Bundle {
    pub(super) fn first(&self) -> usize {
        self.indices[0]
    }
}

pub(super) fn bundles(locks: &[Lock], visible: &[usize], grouped: bool) -> Vec<Bundle> {
    let mut files = BTreeMap::<&Path, Vec<usize>>::new();
    for &index in visible {
        if let Some(entry) = locks.get(index) {
            files.entry(&entry.path).or_default().push(index);
        }
    }
    let mut rows = Vec::<Bundle>::new();
    if !grouped || files.len() <= 10 {
        rows.extend(
            files
                .into_values()
                .map(|indices| Bundle { indices, count: 1 }),
        );
    } else {
        // A search can hide another owner. Include both the complete signature
        // and its visible subset so no relation is attributed to the wrong file.
        let shown: HashSet<_> = visible.iter().copied().collect();
        let mut owners = BTreeMap::<&Path, Vec<_>>::new();
        for (i, lock) in locks.iter().enumerate() {
            if files.contains_key(lock.path.as_path()) {
                let kind = match lock.kind {
                    Kind::File => 0,
                    Kind::Module => 1,
                    Kind::Directory => 2,
                };
                owners.entry(&lock.path).or_default().push((
                    lock.pid,
                    lock.created,
                    kind,
                    shown.contains(&i),
                ));
            }
        }
        let mut groups = BTreeMap::new();
        for (path, indices) in files {
            if matches!(locks[indices[0]].kind, Kind::Directory) {
                rows.push(Bundle { indices, count: 1 });
                continue;
            }
            let mut signature = owners.remove(path).unwrap_or_default();
            signature.sort_unstable();
            signature.dedup();
            let extension = path.extension().map(|ext| ext.to_ascii_lowercase());
            let idx = *groups
                .entry((path.parent(), extension, signature))
                .or_insert_with(|| {
                    rows.push(Bundle {
                        indices: Vec::new(),
                        count: 0,
                    });
                    rows.len() - 1
                });
            rows[idx].indices.extend(indices);
            rows[idx].count += 1;
        }
    }
    // Reserve contiguous space for each directory, including files in the root.
    rows.sort_by(|a, b| {
        let a = &locks[a.first()].path;
        let b = &locks[b.first()].path;
        a.parent().cmp(&b.parent()).then_with(|| a.cmp(b))
    });
    rows
}

pub(crate) fn group_indices(locks: &[Lock], visible: &[usize], index: usize) -> Vec<usize> {
    bundles(locks, visible, true)
        .into_iter()
        .find(|row| row.indices.contains(&index))
        .map(|row| row.indices)
        .unwrap_or_default()
}

pub(super) type Process = (u32, u64);
pub(super) type Ports = BTreeMap<(Process, bool), Vec<usize>>;

/// One drawable resource or group. Each port owns its exact scan records.
pub(super) struct Resource {
    pub bundle: Bundle,
    pub ports: Ports,
    pub owners: usize,
}

pub(super) struct DiagramRows<'a> {
    pub root: Option<Resource>,
    pub files: Vec<Resource>,
    pub dirs: BTreeMap<&'a Path, Vec<usize>>,
    pub owners: BTreeMap<Process, Vec<usize>>,
    pub order: Vec<Process>,
    pub root_count: usize,
}

pub(super) fn arrange_rows<'a>(
    target: &Path,
    locks: &'a [Lock],
    visible: &[usize],
    grouped: bool,
) -> Result<DiagramRows<'a>, &'static str> {
    let bundles = bundles(locks, visible, grouped);
    if bundles.is_empty() {
        return Err("当前范围没有可显示的关联");
    }
    if bundles.len() > 120 {
        return Err("相关资源超过 120 项。可按文件、目录或进程筛选，或切换到列表查看全部关联。");
    }

    // The visible wires follow the query, while the badge reports the full
    // owner count, including any other process hidden by a PID filter.
    let mut totals = BTreeMap::<&Path, BTreeSet<Process>>::new();
    for lock in locks {
        totals
            .entry(&lock.path)
            .or_default()
            .insert((lock.pid, lock.created));
    }
    let mut root = None;
    let mut files = Vec::new();
    let mut dirs = BTreeMap::<&Path, Vec<usize>>::new();
    let mut owners = BTreeMap::<Process, Vec<usize>>::new();
    let mut ranks = BTreeMap::<Process, (usize, usize)>::new();
    let mut refs = BTreeSet::new();
    let mut count = 0;
    for bundle in bundles {
        let entry = &locks[bundle.first()];
        let is_root = entry.kind == Kind::Directory && entry.path == target;
        let mut ports = Ports::new();
        for &index in &bundle.indices {
            let lock = &locks[index];
            let pid = (lock.pid, lock.created);
            owners.entry(pid).or_default().push(index);
            ports
                .entry((pid, lock.kind == Kind::Module))
                .or_default()
                .push(index);
        }
        count += ports.len();
        if count > 320 || owners.len() > 120 {
            return Err(
                "进程超过 120 个或关联线超过 320 条。请缩小筛选范围，或切换到列表查看全部关联。",
            );
        }
        for &(pid, _) in ports.keys() {
            if is_root {
                refs.insert(pid);
            } else {
                let rank = ranks.entry(pid).or_default();
                rank.0 += files.len();
                rank.1 += 1;
            }
        }
        let row = Resource {
            bundle,
            ports,
            owners: totals[entry.path.as_path()].len(),
        };
        if is_root {
            root = Some(row);
        } else {
            if entry.path != target
                && let Some(dir) = entry.path.parent()
            {
                dirs.entry(dir).or_default().push(files.len());
            }
            files.push(row);
        }
    }
    // Reserve the top lanes for directory handles. A process with both a
    // directory handle and open files still has exactly one card.
    let mut order: Vec<_> = owners.keys().copied().collect();
    order.sort_by_key(|pid| {
        let rank = ranks.get(pid).map_or(0, |(sum, n)| sum * 1024 / n);
        (!refs.contains(pid), rank)
    });
    Ok(DiagramRows {
        root,
        files,
        dirs,
        owners,
        order,
        root_count: refs.len(),
    })
}
