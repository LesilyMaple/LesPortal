//! Resolve only the Shell view containing the focused list. Multiple Explorer
//! tabs can share a top-level HWND, so matching that HWND alone is unsafe.
mod selection;
use super::{Filters, Request, Session, Trigger, blacklist, selection as watch};
use crate::desktop::{
    context::{self, files::encoded_bytes},
    foreground::{Previous, Source},
};
use selection::selected;
use std::{
    path::Path,
    sync::{Arc, Weak},
    time::Duration,
};
use windows::{
    Win32::{
        System::{Com::*, Variant::VARIANT},
        UI::Shell::*,
    },
    core::Interface,
};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow},
    Storage::FileSystem::*,
    UI::WindowsAndMessaging::*,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::desktop) struct Focus {
    pub(in crate::desktop) root: usize,
    pid: u32,
    list: usize,
    view: usize,
    desktop: bool,
}

pub(super) struct Candidate {
    pub(super) focus: Focus,
    pub(super) revision: u64,
    position: i32,
    path: String,
}

fn class_is(hwnd: HWND, names: &[&str]) -> bool {
    let mut buf = [0u16; 48];
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    len > 0
        && names
            .iter()
            .any(|name| buf[..len as usize].iter().copied().eq(name.encode_utf16()))
}

// Space is an implicit shortcut reserved for Explorer and the desktop.
// Explicit invocations can use a Shell view registered by any host.
fn preview_root(root: HWND) -> bool {
    class_is(
        root,
        &["CabinetWClass", "ExploreWClass", "Progman", "WorkerW"],
    )
}

fn belongs_to(hwnd: HWND, pid: u32) -> bool {
    let mut actual = 0;
    unsafe { GetWindowThreadProcessId(hwnd, &mut actual) != 0 && actual == pid }
}

fn desktop(root: HWND, pid: u32) -> bool {
    class_is(root, &["Progman", "WorkerW"]) && belongs_to(unsafe { GetShellWindow() }, pid)
}

fn desktop_pair(root: HWND, pid: u32, list: HWND) -> bool {
    // The shell's foreground Progman and the WorkerW hosting the desktop
    // icons can be siblings. Only accept both when they belong to the
    // system shell itself. The COM view must still match this exact list.
    let host = unsafe { GetAncestor(list, GA_ROOT) };
    root != host && desktop(host, pid) && belongs_to(host, pid)
}

pub(super) fn possible_foreground() -> bool {
    preview_root(unsafe { GetForegroundWindow() })
}

fn windowed(root: HWND) -> bool {
    // With an auto-hidden taskbar a normal maximized Explorer window can
    // cover the entire monitor. The caption distinguishes it from F11.
    if unsafe {
        IsZoomed(root) != 0 && GetWindowLongW(root, GWL_STYLE) as u32 & WS_CAPTION == WS_CAPTION
    } {
        return true;
    }
    let monitor = unsafe { MonitorFromWindow(root, MONITOR_DEFAULTTONULL) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as _,
        ..Default::default()
    };
    let mut bounds = RECT::default();
    if monitor.is_null()
        || unsafe {
            GetMonitorInfoW(monitor, &mut info) == 0 || GetWindowRect(root, &mut bounds) == 0
        }
    {
        return false;
    }
    let screen = info.rcMonitor;
    bounds.left > screen.left
        || bounds.top > screen.top
        || bounds.right < screen.right
        || bounds.bottom < screen.bottom
}

impl Focus {
    // Only nonblocking HWND queries here; this path also runs in the hook.
    pub(super) fn current() -> Option<Self> {
        Self::inspect().ok()
    }

    pub(super) fn inspect() -> Result<Self, &'static str> {
        let root = unsafe { GetForegroundWindow() };
        if !preview_root(root) {
            return Err("preview_external");
        }
        let focus = Self::inspect_list(root)?;
        // Only the implicit Space shortcut yields to full-screen mode.
        if !focus.desktop && !windowed(focus.root as HWND) {
            return Err("preview_fullscreen");
        }
        Ok(focus)
    }

    fn inspect_list(root: HWND) -> Result<Self, &'static str> {
        let mut pid = 0;
        let thread = unsafe { GetWindowThreadProcessId(root, &mut pid) };
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as _,
            ..Default::default()
        };
        if thread == 0
            || unsafe { GetGUIThreadInfo(thread, &mut gui) == 0 }
            || gui.hwndActive != root
        {
            return Err("preview_focus");
        }
        if !class_is(
            gui.hwndFocus,
            &["DirectUIHWND", "SysListView32", "SHELLDLL_DefView"],
        ) {
            // Text fields and unrelated controls keep Space without logging.
            return Err("preview_external");
        }
        let desktop = desktop(root, pid);
        if !gui.hwndCapture.is_null()
            || !gui.hwndMenuOwner.is_null()
            || gui.flags
                & (GUI_INMENUMODE | GUI_INMOVESIZE | GUI_POPUPMENUMODE | GUI_SYSTEMMENUMODE)
                != 0
            || unsafe { IsWindowVisible(gui.hwndFocus) == 0 }
            || !belongs_to(gui.hwndFocus, pid)
            || (unsafe { IsChild(root, gui.hwndFocus) == 0 }
                && !(desktop && desktop_pair(root, pid, gui.hwndFocus)))
        {
            return Err("preview_focus_busy");
        }
        // A hidden caret may still belong to an inactive Explorer text box.
        // Native editor focus was excluded above. UIA also checks DirectUI.
        if gui.flags & GUI_CARETBLINKING != 0 {
            return Err("preview_caret");
        }
        let mut view = gui.hwndFocus;
        for _ in 0..8 {
            if view.is_null() || view == root {
                break;
            }
            if class_is(view, &["SHELLDLL_DefView"]) && belongs_to(view, pid) {
                return Ok(Self {
                    root: root as usize,
                    pid,
                    list: gui.hwndFocus as usize,
                    view: view as usize,
                    desktop,
                });
            }
            view = unsafe { GetAncestor(view, GA_PARENT) };
        }
        Err("preview_list_host")
    }

    fn owns_tab(self, hwnd: HWND) -> bool {
        !self.desktop
            && class_is(hwnd, &["ShellTabWindowClass"])
            && belongs_to(hwnd, self.pid)
            && unsafe { IsChild(self.root as HWND, hwnd) != 0 }
            && unsafe { IsChild(hwnd, self.view as HWND) != 0 }
    }

    fn matching_view(self, window: IDispatch, valid: &impl Fn() -> bool) -> Option<IFolderView2> {
        let provider = window.cast::<IServiceProvider>().ok()?;
        let browser: IShellBrowser = unsafe {
            provider
                .QueryService(&SID_STopLevelBrowser)
                .or_else(|_| provider.QueryService(&SID_SCommDlgBrowser))
        }
        .ok()?;
        if !valid() {
            return None;
        }
        let view = unsafe { browser.QueryActiveShellView() }.ok()?;
        // Some proxies only expose the tab HWND via IShellBrowser. Never
        // substitute the top-level HWND shared by several Explorer tabs.
        let matches = match unsafe { view.GetWindow() } {
            Ok(hwnd) if [self.view, self.list].contains(&(hwnd.0 as usize)) => true,
            Ok(hwnd) if class_is(hwnd.0, &["SHELLDLL_DefView"]) => false,
            Ok(hwnd) if self.owns_tab(hwnd.0) => true,
            _ => {
                !self.desktop
                    && unsafe { browser.GetWindow() }.is_ok_and(|hwnd| self.owns_tab(hwnd.0))
            }
        };
        if !matches || !valid() {
            return None;
        }
        view.cast().ok()
    }

    fn folder(self) -> Option<IFolderView2> {
        self.resolve_folder(|| Self::current() == Some(self))
    }

    fn resolve_folder(self, valid: impl Fn() -> bool) -> Option<IFolderView2> {
        let windows: IShellWindows =
            unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER) }.ok()?;
        if self.desktop {
            let mut hwnd = 0;
            let window = unsafe {
                windows.FindWindowSW(
                    &VARIANT::from(0i32),
                    &VARIANT::default(),
                    SWC_DESKTOP,
                    &mut hwnd,
                    SWFO_NEEDDISPATCH,
                )
            }
            .ok()?;
            return self.matching_view(window, &valid);
        }
        for index in 0..unsafe { windows.Count() }.ok()?.min(128) {
            if !valid() {
                return None;
            }
            if let Ok(window) = unsafe { windows.Item(&VARIANT::from(index)) }
                && let Some(view) = self.matching_view(window, &valid)
            {
                return Some(view);
            }
        }
        None
    }
}

// Shell interfaces stay on a single STA for the duration of a lookup.
// Uninitialize after the last view drops, before blocking on the next job.
struct Apartment;
impl Apartment {
    fn enter() -> Result<Self, &'static str> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
            .ok()
            .map_err(|_| "preview_shell_init")?;
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

pub(super) struct Shell {
    filters: Filters,
    focus: context::ExplorerFocus,
}

impl Shell {
    pub(super) fn new(filters: Filters) -> Self {
        Self {
            filters,
            focus: context::ExplorerFocus::new(),
        }
    }

    fn path(&self, view: &IFolderView2, index: i32, desktop: bool) -> Option<String> {
        let item: IShellItem = unsafe { view.GetItem(index) }.ok()?;
        let path = selection::item_path(&item)?;
        let bytes = path.as_bytes();
        if bytes.len() < 4
            || !bytes[0].is_ascii_alphabetic()
            || &bytes[1..3] != b":\\"
            || !self.filters.allows(desktop, Path::new(&path))
        {
            return None;
        }
        let root = [bytes[0] as u16, b':' as u16, b'\\' as u16, 0];
        if !matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 6) {
            return None;
        }
        // Reject redirects before querying the next component. Only inspect
        // metadata; the decoder independently pins parents at read time.
        let excluded = FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_REPARSE_POINT
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
        let mut wide = root[..2].to_vec();
        let mut parts = path[3..].split('\\').peekable();
        while let Some(part) = parts.next() {
            if part.is_empty() || part.contains([':', '/']) || part.ends_with([' ', '.']) {
                return None;
            }
            wide.push(b'\\' as u16);
            wide.extend(part.encode_utf16().chain([0]));
            let flags = unsafe { GetFileAttributesW(wide.as_ptr()) };
            wide.pop();
            if flags == INVALID_FILE_ATTRIBUTES
                || flags & excluded != 0
                || (flags & FILE_ATTRIBUTE_DIRECTORY != 0) != parts.peek().is_some()
            {
                return None;
            }
        }
        Some(path)
    }

    pub(super) fn probe(&self, focus: Focus) -> Result<Candidate, &'static str> {
        let revision = watch::revision();
        if !self.filters.location_enabled(focus.desktop)
            || !blacklist::allows_hotkey(Previous::current(), false)
        {
            return Err("preview_scope");
        }
        if !context::process_name(focus.pid).is_some_and(|p| p.eq_ignore_ascii_case("explorer.exe"))
        {
            return Err("preview_process");
        }
        self.focus.on_item(focus.pid)?;
        let _sta = Apartment::enter()?;
        let view = focus.folder().ok_or("preview_view")?;
        let position = selected(&view).ok_or("preview_single")?;
        let path = self
            .path(&view, position, focus.desktop)
            .ok_or("preview_file")?;
        if revision != watch::revision() || Focus::current() != Some(focus) {
            return Err("preview_selection_changed");
        }
        Ok(Candidate {
            focus,
            revision,
            position,
            path,
        })
    }

    pub(super) fn request(
        &self,
        key: Trigger,
        source: Arc<Source>,
        session: Weak<Session>,
    ) -> Result<Request, &'static str> {
        let current = &key.candidate;
        let focus = current.focus;
        let valid = || {
            key.started.elapsed() < Duration::from_millis(600)
                && key.revision == watch::revision()
                && Focus::current() == Some(focus)
        };
        if !valid() {
            return Err("preview_trigger_changed");
        }
        self.focus.on_item(focus.pid)?;
        let _sta = Apartment::enter()?;
        let view = focus.folder().ok_or("preview_view")?;
        let position = selected(&view).ok_or("preview_single")?;
        if position != current.position
            || self.path(&view, position, focus.desktop).as_ref() != Some(&current.path)
        {
            return Err("preview_target_changed");
        }
        // Use the visible view's own order, including custom sorting and search
        // results. Balance both directions under a shared time and byte budget.
        let count = unsafe { view.ItemCount(SVGIO_ALLVIEW) }.unwrap_or(position.saturating_add(1));
        let mut bytes = 1 + encoded_bytes(&current.path);
        if bytes > 48 * 1024 || position >= count {
            return Err("preview_view_range");
        }
        let mut items = vec![(position, current.path.clone())];
        for distance in 1..=100 {
            if key.started.elapsed() > Duration::from_millis(220) || !valid() {
                break;
            }
            for i in [position - distance, position.saturating_add(distance)] {
                if (0..count).contains(&i)
                    && let Some(path) = self.path(&view, i, focus.desktop)
                    && bytes + encoded_bytes(&path) <= 48 * 1024
                {
                    bytes += encoded_bytes(&path);
                    items.push((i, path));
                }
            }
        }
        if !valid()
            || selected(&view) != Some(position)
            || self.path(&view, position, focus.desktop).as_ref() != Some(&current.path)
        {
            return Err("preview_target_changed");
        }
        items.sort_unstable_by_key(|(i, _)| *i);
        let index = items.partition_point(|(i, _)| *i < position);
        let (positions, neighbors) = items.into_iter().unzip();
        Ok(Request {
            path: current.path.clone(),
            index,
            neighbors,
            positions,
            focus,
            source,
            revision: key.revision,
            session,
        })
    }

    pub(super) fn restore(&self, request: &Request, index: usize) {
        let focus = request.focus;
        let revision = watch::revision();
        let previous = Previous::current();
        if Focus::current() != Some(focus)
            || !blacklist::allows_hotkey(previous, false)
            || self.focus.on_item(focus.pid).is_err()
        {
            return;
        }
        let Ok(_sta) = Apartment::enter() else { return };
        let Some(view) = focus.folder() else { return };
        let original = request.positions[request.index];
        let target = request.positions[index];
        if selected(&view) == Some(original)
            && self.path(&view, original, focus.desktop).as_ref() == Some(&request.path)
            && self.path(&view, target, focus.desktop).as_ref() == Some(&request.neighbors[index])
            && Focus::current() == Some(focus)
            && request.same_session()
            && previous.still_foreground()
            && blacklist::allows_preview()
            && revision == watch::revision()
        {
            let flags = SVSI_SELECT.0
                | SVSI_DESELECTOTHERS.0
                | SVSI_FOCUSED.0
                | SVSI_ENSUREVISIBLE.0
                | SVSI_NOTAKEFOCUS.0;
            let _ = unsafe { view.SelectItem(target, flags as u32) };
        }
    }
}
