use super::*;
use crate::{
    actions::{self, Role},
    presentation::{short_name, size_label},
};
use groups::{Process, Resource};
use std::collections::BTreeMap;

pub(super) struct Sheet {
    pub(super) size: Size<Pixels>,
    pub(super) fit_zoom: f32,
    pub(super) initial_offset: Point<Pixels>,
    pub(super) headers: Vec<(Point<Pixels>, f32, &'static str, usize)>,
    pub(super) references: Vec<(Point<Pixels>, Pick, bool)>,
    pub(super) nodes: Vec<Node>,
    pub(super) edges: Vec<Edge>,
    pub(super) compact: bool,
    pub(super) body: Pixels,
    pub(super) icon_size: f32,
}

fn filename(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn hierarchy(path: &Path, target: &Path, deep: bool) -> Vec<String> {
    let Ok(relative) = path.strip_prefix(target) else {
        return vec![filename(path)];
    };
    let mut parts: Vec<_> = relative
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    if !deep && parts.len() > 1 {
        return vec![format!("…\\{}", filename(path))];
    }
    if parts.len() > 8 {
        let skipped = parts.len() - 7;
        parts.splice(3..3 + skipped, [format!("… {skipped} 层 …")]);
    }
    parts
}

fn fan(port: usize, count: usize, extent: f32, separation: f32) -> f32 {
    let span = count.saturating_sub(1) as f32;
    (port as f32 - span * 0.5) * separation.min(extent / span.max(1.))
}

// Column positions are measured on the unzoomed sheet. A large tree grows
// leftward from the file column instead of reducing its available label width.
struct Columns {
    width: f32,
    margin: f32,
    left: f32,
    folder: f32,
    stride: f32,
    file_x: f32,
    file: f32,
    owner_x: f32,
    owner: f32,
}

impl Columns {
    fn new(depth: usize, folder_only: bool, width: f32, scale: f32, unit: f32) -> Self {
        let single = depth == 0 || folder_only;
        let extra = depth.saturating_sub(1) as f32 * 228.;
        let available = (width / scale - extra).max(if single { 552. } else { 764. });
        let w = available.min(if single { 812. } else { 1310. });
        let margin = (w * 0.039).clamp(18., 52.);
        let start = (available - w) * 0.5 + margin;
        let folder = (w * 0.238).clamp(197., 260.);
        let file = (w * 0.279).clamp(232., 312.);
        let owner = (w * 0.235).clamp(194., 265.);
        let owner_x = available + extra - start - owner;
        let file_x = if single {
            start
        } else {
            start + folder + extra + (w - 2. * margin - folder - file - owner) * 0.47
        };
        Self {
            width: (available + extra) * unit,
            margin: margin * unit,
            left: start * unit,
            folder: (if depth > 1 { folder.min(197.) } else { folder }) * unit,
            stride: 228. * unit,
            file_x: file_x * unit,
            file: file * unit,
            owner_x: owner_x * unit,
            owner: owner * unit,
        }
    }
}

struct Lanes {
    height: f32,
    header: f32,
    card: f32,
    gap: f32,
    mid: f32,
    refs: usize,
    visible: f32,
    first_content: f32,
}

impl Lanes {
    fn new(rows: &groups::DiagramRows<'_>, width: f32, height: f32, scale: f32, zoom: f32) -> Self {
        let refs = if rows.files.is_empty() {
            0
        } else {
            rows.root_count
        };
        let count = rows.files.len().max(rows.order.len() - refs);
        // Empty lanes guide spacing on roomy screens but must not create
        // overflow in a filtered graph with only one or two visible rows.
        let slots = refs + count;
        let unit = scale * zoom;
        let h = height / scale;
        let compact = zoom < 0.82;
        let min_body = if compact {
            design::TOOL_HEIGHT * scale
        } else {
            (design::AUXILIARY_LINE_HEIGHT + design::CAPTION_LINE_HEIGHT) * scale
        };
        let header = if h > 570. { 30. } else { 18. } * unit;
        let top = header
            + ((h * 0.087).clamp(36., 72.) * unit)
                .max((design::CAPTION_LINE_HEIGHT * scale + design::FIELD_GAP.pixels()).as_f32());
        let foot = (h * 0.062).clamp(12., 66.) * unit;
        let span = (slots - 1) as f32;
        let spacing = design::GROUP_GAP.pixels().as_f32() * zoom;
        let available = height * zoom;
        let per_row = (available - top - foot - spacing * span) / slots as f32;
        // Use spare height to open up the cards. Preserve both lines of
        // text and the minimum hit area when genuine overflow is necessary.
        let card = (((h - 58.) / if refs > 0 { 5. } else { 4.2 })
            .clamp(64., if width / scale > 1120. { 92. } else { 82. })
            * unit)
            .min(per_row)
            .max((min_body + inset()).as_f32())
            .max((design::CONTROL_HEIGHT * scale + design::HAIRLINE * 2.).as_f32());
        let first = top + card * 0.5;
        let bottom = foot + card * 0.5;
        let preferred = span.max(if refs > 0 { 3. } else { 2. });
        let gap = ((available - bottom - first) / preferred)
            .min(184. * unit)
            .max(card + spacing);
        let sheet = available.max(first + gap * span + bottom);
        let mid = (first + sheet - bottom + gap * refs as f32) * 0.5;
        let first_content = mid - gap * (slots - refs - 1) as f32 * 0.5;
        Self {
            height: sheet,
            header,
            card,
            gap,
            mid,
            refs,
            visible: height,
            first_content,
        }
    }

    fn row(&self, i: usize, len: usize, factor: f32) -> f32 {
        let span = (len - 1) as f32;
        let first = self.mid - self.gap * factor * span * 0.5;
        // An uneven graph (one file and dozens of owners, or vice versa)
        // should have a visible endpoint in both columns on first open.
        let start = if first + self.card * 0.5 <= self.visible {
            first
        } else {
            first.min((self.visible * 0.45).max(self.first_content))
        };
        start + (2. * (self.mid - start)) * i as f32 / span.max(1.)
    }

    fn owner(&self, i: usize, owners: usize, files: usize) -> f32 {
        if i < self.refs {
            self.first_content - self.gap * (self.refs - i) as f32
        } else {
            let n = owners - self.refs;
            self.row(
                i - self.refs,
                n,
                if n == 2 && files == 3 { 1.08 } else { 1. },
            )
        }
    }
}

fn inset() -> Pixels {
    design::COMPACT_INSET * 2. + design::HAIRLINE * 2.
}

#[allow(clippy::too_many_arguments)]
pub(super) fn arrange(
    target: &Path,
    locks: &[Lock],
    visible: &[usize],
    selected: Option<Pick>,
    hot: Option<Pick>,
    zoom: f32,
    deep: bool,
    grouped: bool,
    viewport: Size<Pixels>,
    scale: f32,
) -> Result<Sheet, &'static str> {
    let width = viewport.width.as_f32();
    let height = viewport.height.as_f32();
    let mut rows = groups::arrange_rows(target, locks, visible, grouped)?;
    let direct = rows.dirs.remove(target).unwrap_or_default();
    let has_root = rows.root.is_some() || !direct.is_empty();
    let folders: Vec<_> = rows
        .dirs
        .iter()
        .map(|(path, members)| (*path, members, hierarchy(path, target, deep)))
        .collect();
    let depth = folders
        .iter()
        .map(|(_, _, labels)| labels.len())
        .max()
        .unwrap_or(0)
        + usize::from(has_root);
    let zoom = zoom.clamp(0.5, 1.7);
    let unit = scale * zoom;
    let col = Columns::new(depth, rows.files.is_empty(), width, scale, unit);
    let lanes = Lanes::new(&rows, width, height, scale, zoom);
    // Minimum label and hit heights don't scale linearly with the diagram.
    // Find the largest whole percentage that fits, including the compact mode.
    let fits = |percent: u32| {
        let z = percent as f32 / 100.;
        let tolerance = design::HAIRLINE.pixels().as_f32();
        col.width / zoom * z <= width + tolerance
            && Lanes::new(&rows, width, height, scale, z).height <= height + tolerance
    };
    let mut fit = 100;
    if !fits(fit) {
        fit = 50;
        let mut end = 100;
        while fit + 1 < end {
            let step = (fit + end) / 2;
            if fits(step) {
                fit = step;
            } else {
                end = step;
            }
        }
    }
    let view = width.max(1.);
    let origin = if rows.files.is_empty() {
        col.left
    } else {
        col.file_x
    };
    let left = if col.owner_x + col.owner - origin + 2. * col.margin <= view
        || selected.is_some_and(|p| p.scope == Scope::Process)
    {
        col.owner_x + col.owner + col.margin - view
    } else {
        origin - col.margin
    };
    let mut sheet = Sheet {
        size: size(px(col.width), px(lanes.height)),
        fit_zoom: fit as f32 / 100.,
        initial_offset: point(px(-left.max(0.)), Pixels::ZERO),
        headers: Vec::new(),
        references: Vec::new(),
        nodes: Vec::new(),
        edges: Vec::new(),
        compact: zoom < 0.82,
        body: px(lanes.card) - inset(),
        icon_size: (if width > 1080. { 34. } else { 30. } * zoom).clamp(18., 42.),
    };
    let spot = |x: f32, y: f32| point(px(x), px(y - lanes.card * 0.5));
    let chosen = |scope: Scope, indices: &[usize]| {
        selected.is_some_and(|p| p.scope == scope && indices.iter().any(|i| p.matches(*i, locks)))
    };
    let current = hot.or(selected);
    let active = |indices: &[usize]| {
        current.is_some_and(|p| {
            // A root selection traces its handle and hierarchy, not every file
            // handle belonging to an unrelated application in this directory.
            if p.scope == Scope::Directory && locks[p.index].path.parent() == Some(target) {
                return false;
            }
            indices.iter().any(|i| p.matches(*i, locks))
        })
    };
    let focus_y = |y: f32| {
        let h = height.max(lanes.card);
        if y + lanes.card * 0.5 + col.margin <= h {
            Pixels::ZERO
        } else {
            px(-(y - h * 0.5).max(0.))
        }
    };
    let file_y = |i| lanes.row(i, rows.files.len(), 1.);
    let file = |i: usize| &rows.files[i].bundle;
    let all_videos = !rows.files.is_empty()
        && rows
            .files
            .iter()
            .all(|r| matches!(Art::for_lock(&locks[r.bundle.first()]), Art::Video));
    let row_count = rows.files.iter().map(|r| r.bundle.count).sum::<usize>();
    let mut column = |x, w, label, n| {
        sheet
            .headers
            .push((point(px(x), px(lanes.header)), w, label, n));
    };
    if has_root {
        column(col.left, col.folder, "目标文件夹", 1);
    }
    for level in usize::from(has_root)..depth {
        let one_level = depth - usize::from(has_root) == 1;
        let count = folders
            .iter()
            .filter(|(_, _, labels)| labels.len() > level - usize::from(has_root))
            .count();
        column(
            col.left + level as f32 * col.stride,
            col.folder,
            if one_level {
                "所在目录"
            } else {
                "子目录"
            },
            count,
        );
    }
    if !rows.files.is_empty() {
        let label = if row_count > rows.files.len() {
            "资源与分组"
        } else if all_videos {
            "视频文件"
        } else {
            "相关资源"
        };
        column(col.file_x, col.file, label, rows.files.len());
    }
    column(col.owner_x, col.owner, "占用进程", rows.order.len());

    // A directory handle and the structural root share one card. Its incoming
    // arrow is distinct from the parent-child dotted branches below it.
    let root_y = if let (Some(&a), Some(&b)) = (direct.first(), direct.last()) {
        (file_y(a) + file_y(b)) * 0.5
    } else {
        lanes.row(0, 1, 1.)
    };
    let root_pick = direct
        .first()
        .map(|&i| Pick::new(file(i).first(), Scope::Directory))
        .or_else(|| {
            rows.root
                .as_ref()
                .map(|row| Pick::new(row.bundle.first(), Scope::File))
        });
    let root_match = |p: Pick| {
        let path = &locks[p.index].path;
        (p.scope == Scope::Directory && path.parent() == Some(target))
            || (p.scope == Scope::File && path == target && rows.root.is_some())
    };
    let root_hot = current.is_some_and(root_match);
    if let Some(pick) = root_pick {
        let selected_root = selected.is_some_and(root_match);
        if selected_root
            || rows
                .root
                .as_ref()
                .is_some_and(|r| chosen(Scope::Edge, &r.bundle.indices))
        {
            sheet.initial_offset = point(Pixels::ZERO, focus_y(root_y));
        }
        let mut note = if row_count == 0 {
            "文件夹本身".into()
        } else if all_videos {
            format!("{row_count} 个视频")
        } else {
            format!("{row_count} 项资源")
        };
        if row_count > 0 && rows.root.is_some() {
            note.push_str(&format!(" · {} 个引用", rows.root_count));
        }
        sheet.nodes.push(Node {
            pos: spot(col.left, root_y),
            width: px(col.folder),
            title: filename(target),
            note,
            tip: target.display().to_string(),
            art: Art::Folder,
            badge: Badge::None,
            pick: Some(pick),
            selected: selected_root,
            related: root_hot
                || rows
                    .root
                    .as_ref()
                    .is_some_and(|r| active(&r.bundle.indices)),
        });
        for &i in &direct {
            sheet.branch(
                col.left + col.folder,
                root_y,
                col.file_x,
                file_y(i),
                root_hot || active(&file(i).indices),
            );
        }
    }

    for (path, members, labels) in folders {
        let indices = members
            .iter()
            .flat_map(|&i| file(i).indices.iter().copied())
            .collect::<Vec<_>>();
        let n: usize = members.iter().map(|&i| file(i).count).sum();
        let y = (file_y(members[0]) + file_y(members[members.len() - 1])) * 0.5;
        let related = active(&indices);
        for (j, title) in labels.iter().enumerate() {
            let leaf = j + 1 == labels.len();
            let x = col.left + (usize::from(has_root) + j) as f32 * col.stride;
            let is_selected = leaf && chosen(Scope::Directory, &indices);
            if is_selected {
                sheet.initial_offset = point(px(-(x - col.margin).max(0.)), focus_y(y));
            }
            sheet.nodes.push(Node {
                pos: spot(x, y),
                width: px(col.folder),
                title: title.clone(),
                note: if leaf {
                    format!("{n} 项资源")
                } else {
                    "上级目录".into()
                },
                tip: path.display().to_string(),
                art: Art::Folder,
                badge: Badge::None,
                pick: leaf.then(|| Pick::new(indices[0], Scope::Directory)),
                selected: is_selected,
                related,
            });
            if j > 0 {
                sheet.branch(x - col.stride + col.folder, y, x, y, related);
            } else if has_root {
                sheet.branch(col.left + col.folder, root_y, x, y, related || root_hot);
            }
            if leaf {
                for &i in members {
                    sheet.branch(
                        x + col.folder,
                        y,
                        col.file_x,
                        file_y(i),
                        active(&file(i).indices),
                    );
                }
            }
        }
    }

    let mut anchors = BTreeMap::new();
    for (j, owner) in rows.order.iter().enumerate() {
        let y = lanes.owner(j, rows.order.len(), rows.files.len());
        anchors.insert(*owner, y);
        let indices = &rows.owners[owner];
        if chosen(Scope::Process, indices) {
            sheet.initial_offset.y = focus_y(y);
        }
        let lock = &locks[indices[0]];
        let mut tip = lock
            .exe
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "程序位置未知".to_owned());
        let mut note = format!("PID {}", lock.pid);
        let badge = match actions::role(lock) {
            Role::Protected => {
                tip.push_str(" · 操作受限");
                Badge::Protected
            }
            Role::Shell => {
                note.push_str(" · 桌面外壳");
                Badge::None
            }
            Role::User => Badge::None,
        };
        sheet.nodes.push(Node {
            pos: spot(col.owner_x, y),
            width: px(col.owner),
            title: lock.name.clone(),
            note,
            tip,
            art: Art::process(lock),
            badge,
            pick: Some(Pick::new(indices[0], Scope::Process)),
            selected: chosen(Scope::Process, indices),
            related: active(indices) || (root_hot && j < rows.root_count),
        });
    }

    // Separate ports on both sides of a many-to-many relation. The source
    // order follows the actual file row, the destination order follows the PID
    // card. Count bundled wires once, regardless of the number of files.
    let mut sources = BTreeMap::<Process, (usize, usize)>::new();
    for row in rows.root.iter().chain(rows.files.iter()) {
        for &(owner, _) in row.ports.keys() {
            sources.entry(owner).or_default().1 += 1;
        }
    }
    let mut connect = |sheet: &mut Sheet, row: &Resource, x: f32, y: f32, root: bool| {
        let mut ports = row.ports.iter().collect::<Vec<_>>();
        ports.sort_by(|((a, _), _), ((b, _), _)| anchors[a].total_cmp(&anchors[b]));
        let total = ports.len();
        let over = root && !rows.files.is_empty();
        for (port, ((owner, module), indices)) in ports.into_iter().enumerate() {
            let (next, n) = sources.entry(*owner).or_default();
            let sy = anchors[owner] + fan(*next, *n, lanes.card * 0.62, 24. * unit);
            *next += 1;
            let target = if over {
                let end =
                    col.left + col.folder * 0.5 + fan(port, total, col.folder * 0.68, 28. * unit);
                point(px(end), px(y - lanes.card * 0.5 - 3. * unit))
            } else {
                point(
                    px(x + 3. * unit),
                    px(y + fan(port, total, lanes.card * 0.62, 24. * unit)),
                )
            };
            let pick = if row.bundle.count > 1 {
                Pick {
                    index: row.bundle.first(),
                    scope: Scope::File,
                    group: true,
                }
            } else {
                Pick::new(indices[0], Scope::Edge)
            };
            let highlighted = (root && root_hot) || active(indices);
            if root && (over || total == 1) && col.owner_x - x > 112. * scale {
                sheet.references.push((
                    point(px((x + col.owner_x) * 0.5), px(sy)),
                    pick,
                    highlighted,
                ));
            }
            sheet.edges.push(Edge {
                line: RelationLine {
                    source: point(px(col.owner_x), px(sy)),
                    target,
                    style: if over {
                        RelationStyle::Overhead
                    } else if *module {
                        RelationStyle::Indirect
                    } else {
                        RelationStyle::Direct
                    },
                    highlighted,
                },
                pick: Some(pick),
            });
        }
    };
    if let Some(root) = &rows.root {
        connect(&mut sheet, root, col.left + col.folder, root_y, true);
    }
    for (i, row) in rows.files.iter().enumerate() {
        let y = file_y(i);
        let bundle = &row.bundle;
        let is_selected = chosen(Scope::File, &bundle.indices);
        if is_selected || chosen(Scope::Edge, &bundle.indices) {
            sheet.initial_offset.y = focus_y(y);
        }
        let entry = &locks[bundle.first()];
        let grouped = bundle.count > 1;
        let n = row.owners;
        let (title, note, tip, badge) = if grouped {
            let ext = entry
                .path
                .extension()
                .map(|e| format!(".{}", e.to_string_lossy()))
                .unwrap_or_else(|| "无扩展名".into());
            (
                format!("{ext} · {} 个文件", bundle.count),
                "展开这一组".into(),
                format!("{n} 个进程 · 目录、类型及使用方相同"),
                Badge::None,
            )
        } else {
            let meta = match entry.kind {
                Kind::Directory => "目录引用".into(),
                Kind::Module => "已加载模块".into(),
                Kind::File => size_label(entry).unwrap_or_default(),
            };
            let (note, badge) = if n > 1 {
                (meta, Badge::Shared(n))
            } else if meta.is_empty() {
                ("1 个进程".into(), Badge::None)
            } else {
                (format!("{meta} · 1 个进程"), Badge::None)
            };
            (
                short_name(&entry.path, locks),
                note,
                entry.path.display().to_string(),
                badge,
            )
        };
        sheet.nodes.push(Node {
            pos: spot(col.file_x, y),
            width: px(col.file),
            title,
            note,
            tip,
            art: if grouped {
                Art::Files
            } else {
                Art::for_lock(entry)
            },
            badge,
            pick: Some(Pick {
                index: bundle.first(),
                scope: Scope::File,
                group: grouped,
            }),
            selected: is_selected,
            related: active(&bundle.indices),
        });
        connect(&mut sheet, row, col.file_x + col.file, y, false);
    }
    Ok(sheet)
}

impl Sheet {
    fn branch(&mut self, x: f32, y: f32, next_x: f32, next_y: f32, highlighted: bool) {
        self.edges.push(Edge {
            line: RelationLine {
                source: point(px(x), px(y)),
                target: point(px(next_x), px(next_y)),
                style: RelationStyle::Hierarchy,
                highlighted,
            },
            pick: None,
        });
    }
}
