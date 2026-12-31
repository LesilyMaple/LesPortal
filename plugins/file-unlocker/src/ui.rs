//! One foreground invocation owns one target and at most one background job.
mod details;
mod prompt;
mod render;
mod results;
mod task;

use crate::{
    actions::{self, Action, Role},
    files::{self, FileAction},
    graph,
    scan::{self, Kind, Lock, Scan},
    window::{Event, Reply, Selection},
};
use gpui_kit::{
    component::input::{InputEvent, InputState},
    prelude::*,
    *,
};
use lesportal_ui::design::{self as d, FeedbackTone as Tone};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    File,
    Process,
    Directory,
    Edge,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Edit {
    Rename,
    Move,
    Copy,
    Recycle,
}
impl Edit {
    fn title(self) -> &'static str {
        match self {
            Self::Rename => "重命名",
            Self::Move => "移动到",
            Self::Copy => "复制到",
            Self::Recycle => "移入回收站",
        }
    }
}

#[derive(Clone)]
enum Intent {
    Program(Action, Lock),
    Original(Edit, FileAction),
    Admin,
    Reveal(PathBuf),
}

#[derive(Default)]
struct Filter {
    text: String,
    shared: bool,
    subset: Option<HashSet<usize>>,
}
impl Filter {
    fn active(&self) -> bool {
        self.shared || self.subset.is_some() || !self.text.is_empty()
    }
}

pub(crate) struct Unlocker {
    id: String,
    queue: async_channel::Sender<Event>,
    replies: Sender<Reply>,
    live: Arc<AtomicBool>,
    allowed: bool,
    ready: bool,
    focus: FocusHandle,
    entry: Entity<InputState>,
    search: Entity<InputState>,
    value: Entity<InputState>,
    choices: Vec<PathBuf>,
    confirm_files: bool,
    target: Option<PathBuf>,
    data: Option<Scan>,
    cancel: Option<Arc<AtomicBool>>,
    acting: bool,
    picking: bool,
    recheck_on_return: bool,
    notice: Option<(Tone, String)>,
    issue: Option<String>,
    selected: Option<usize>,
    scope: Scope,
    page: usize,
    detail_page: usize,
    detail_only: bool,
    compact: bool,
    filter: Filter,
    map: bool,
    pub(crate) zoom: f32,
    deep: bool,
    grouped: bool,
    pub(crate) diagram: graph::Diagram,
    edit: Option<Edit>,
    pending: Option<Intent>,
}

const PAGE: usize = 40;
const RELATED: usize = 12;
fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}
fn instance(lock: &Lock) -> (u32, u64) {
    (lock.pid, lock.created)
}
fn program(lock: &Lock) -> String {
    format!("{}  ·  PID {}", lock.name, lock.pid)
}
fn kind(lock: &Lock) -> &'static str {
    match lock.kind {
        Kind::File => "文件使用",
        Kind::Directory => "目录引用",
        Kind::Module => "模块加载",
    }
}

fn parse(value: &str) -> PathBuf {
    let value = value.trim();
    PathBuf::from(
        value
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(value),
    )
}

impl Unlocker {
    pub(crate) fn new(
        id: String,
        selection: Selection,
        queue: async_channel::Sender<Event>,
        replies: Sender<Reply>,
        live: Arc<AtomicBool>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let entry = cx.new(|cx| InputState::new(w, cx).placeholder("粘贴文件或文件夹的完整路径"));
        let search = cx.new(|cx| InputState::new(w, cx).placeholder("搜索文件、进程或 PID"));
        let value = cx.new(|cx| InputState::new(w, cx));
        cx.subscribe_in(&entry, w, |v, _, e: &InputEvent, w, cx| {
            if matches!(e, InputEvent::PressEnter { .. }) && v.target.is_none() {
                v.open_entry(w, cx)
            }
        })
        .detach();
        cx.subscribe_in(&search, w, |v, input, e: &InputEvent, _, cx| {
            if matches!(e, InputEvent::Change) {
                v.filter.text = input.read(cx).value().trim().to_lowercase();
                v.refilter(cx);
            }
        })
        .detach();
        cx.observe_window_activation(w, |v, w, cx| {
            if w.is_window_active() && v.recheck_on_return && v.idle() {
                v.recheck_on_return = false;
                v.check(false, cx);
            }
        })
        .detach();
        Self {
            id,
            queue,
            replies,
            live,
            allowed: selection.allowed,
            ready: false,
            focus: cx.focus_handle(),
            entry,
            search,
            value,
            confirm_files: selection.confirm_files && !selection.files.is_empty(),
            choices: selection.files,
            target: None,
            data: None,
            cancel: None,
            acting: false,
            picking: false,
            recheck_on_return: false,
            notice: None,
            issue: None,
            selected: None,
            scope: Scope::Edge,
            page: 0,
            detail_page: 0,
            detail_only: false,
            compact: false,
            filter: Filter::default(),
            map: false,
            zoom: 1.,
            deep: false,
            grouped: true,
            diagram: Default::default(),
            edit: None,
            pending: None,
        }
    }

    pub(crate) fn start(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.ready = true;
        self.focus.focus(w, cx);
        if self.choices.len() == 1 && !self.confirm_files {
            self.open(self.choices[0].clone(), w, cx)
        } else {
            cx.notify()
        }
    }
    pub(crate) fn running(&self) -> bool {
        self.acting || self.picking
    }
    fn idle(&self) -> bool {
        self.ready && !self.running() && self.cancel.is_none() && self.live.load(Ordering::Acquire)
    }
    pub(crate) fn defer_close(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.running() {
            return false;
        }
        self.notice = Some((Tone::Information, "请等待当前操作返回结果。".into()));
        cx.notify();
        true
    }
    pub(crate) fn stop(&mut self) {
        self.live.store(false, Ordering::Release);
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Release)
        }
    }
    fn open_entry(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let path = parse(&self.entry.read(cx).value());
        self.open(path, w, cx);
    }
    fn open(&mut self, path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        if !self.idle() || self.pending.is_some() || self.edit.is_some() {
            return;
        }
        if !path.is_absolute() {
            self.issue = Some("请输入完整的本地路径。".into());
            cx.notify();
            return;
        }
        self.reset(w, cx);
        self.target = Some(path);
        self.notice = None;
        self.recheck_on_return = false;
        self.data = None;
        self.deep = false;
        self.focus.focus(w, cx);
        self.check(false, cx);
    }
    fn home(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.idle() {
            return;
        }
        self.target = None;
        self.data = None;
        self.pending = None;
        self.edit = None;
        self.issue = None;
        self.notice = None;
        self.recheck_on_return = false;
        self.reset(w, cx);
        self.focus.focus(w, cx);
    }
    fn choose(&mut self, dir: bool, destination: bool, w: &mut Window, cx: &mut Context<Self>) {
        if !self.idle() {
            return;
        }
        self.picking = true;
        cx.notify();
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: !dir,
            directories: dir,
            multiple: false,
            prompt: Some(
                if dir {
                    "选择文件夹"
                } else {
                    "选择文件"
                }
                .into(),
            ),
        });
        cx.spawn_in(w, async move |weak, cx| {
            let result = paths.await;
            let _ = weak.update_in(cx, |v, w, cx| {
                v.picking = false;
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            if destination {
                                v.value.update(cx, |i, cx| {
                                    i.set_value(path.display().to_string(), w, cx)
                                });
                            } else {
                                v.open(path, w, cx)
                            }
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => v.issue = Some("无法打开选择窗口，请粘贴完整路径。".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn visible(&self) -> Vec<usize> {
        let Some(data) = &self.data else {
            return vec![];
        };
        let f = &self.filter;
        let pid_query = f
            .text
            .strip_prefix("pid")
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .unwrap_or(&f.text);
        let mut users = HashMap::<_, HashSet<_>>::new();
        if f.shared {
            for l in &data.locks {
                users.entry(&l.path).or_default().insert(instance(l));
            }
        }
        data.locks
            .iter()
            .enumerate()
            .filter(|(i, l)| {
                (!f.shared || users[&l.path].len() > 1)
                    && f.subset.as_ref().is_none_or(|s| s.contains(i))
                    && (f.text.is_empty()
                        || l.path.to_string_lossy().to_lowercase().contains(&f.text)
                        || l.name.to_lowercase().contains(&f.text)
                        || l.pid.to_string().contains(pid_query)
                        || kind(l).contains(&f.text)
                        || l.exe
                            .as_ref()
                            .is_some_and(|p| p.to_string_lossy().to_lowercase().contains(&f.text)))
            })
            .map(|(i, _)| i)
            .collect()
    }
    fn select_visible(&mut self) {
        let rows = self.visible();
        if self.selected.is_none_or(|i| !rows.contains(&i)) {
            self.selected = if self.map {
                // A shared file is more informative than the folder's own shell reference.
                self.data.as_ref().and_then(|data| {
                    let mut first = HashMap::new();
                    let mut fallback = None;
                    for &i in &rows {
                        let lock = &data.locks[i];
                        if lock.kind == Kind::Directory {
                            continue;
                        }
                        fallback.get_or_insert(i);
                        let j = *first.entry(&lock.path).or_insert(i);
                        if instance(&data.locks[j]) != instance(lock) {
                            return Some(j);
                        }
                    }
                    fallback.or_else(|| rows.first().copied())
                })
            } else {
                rows.first().copied()
            };
            self.scope = if self.map { Scope::File } else { Scope::Edge };
        }
        self.page = rows
            .iter()
            .position(|i| Some(*i) == self.selected)
            .unwrap_or(0)
            / PAGE;
        self.detail_page = 0;
    }
    fn refilter(&mut self, cx: &mut Context<Self>) {
        self.diagram.reset();
        self.select_visible();
        cx.notify();
    }
    fn clear_filters(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.filter = Filter::default();
        self.search.update(cx, |i, cx| i.set_value("", w, cx));
        self.refilter(cx);
    }
    fn reset(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.grouped = true;
        self.zoom = 1.;
        self.detail_only = false;
        self.selected = None;
        self.clear_filters(w, cx);
    }
    pub(crate) fn select(&mut self, index: usize, scope: Scope, cx: &mut Context<Self>) {
        let rows = self.visible();
        let Some(pos) = rows.iter().position(|&i| i == index) else {
            return;
        };
        self.selected = Some(index);
        self.scope = scope;
        self.page = pos / PAGE;
        self.detail_only = self.compact;
        self.detail_page = 0;
        cx.notify();
    }
    pub(crate) fn focus_group(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(data) = &self.data else { return };
        let group = graph::group_indices(&data.locks, &self.visible(), index);
        if group.is_empty() {
            return;
        }
        self.filter.subset = Some(group.into_iter().collect());
        self.grouped = false;
        self.selected = Some(index);
        self.scope = Scope::File;
        self.refilter(cx);
    }
    fn related(&self, rows: &[usize]) -> Vec<usize> {
        let (Some(d), Some(i)) = (&self.data, self.selected) else {
            return vec![];
        };
        let item = &d.locks[i];
        rows.iter()
            .copied()
            .filter(|&j| {
                let other = &d.locks[j];
                match self.scope {
                    Scope::File => other.path == item.path,
                    Scope::Process => instance(item) == instance(other),
                    Scope::Directory => item.path.parent() == other.path.parent(),
                    Scope::Edge => j == i,
                }
            })
            .collect()
    }
    fn back(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::Release)
        } else if self.pending.take().is_some() || self.edit.take().is_some() {
            self.issue = None;
            self.focus.focus(w, cx)
        } else if self.compact && self.detail_only {
            self.detail_only = false;
            self.focus.focus(w, cx);
        } else if self.filter.active() {
            self.clear_filters(w, cx)
        } else if self.target.is_some() {
            self.home(w, cx)
        } else {
            let _ = self.queue.try_send(Event::Dismiss(self.id.clone()));
        }
        cx.notify();
    }
}
