use super::{Apartment, Focus, belongs_to, desktop, desktop_pair};
use crate::desktop::context::files::{FileRead, collect_paths};
use std::time::Instant;
use windows::{
    Win32::{
        Foundation::S_OK,
        System::Com::CoTaskMemFree,
        UI::Shell::{IFolderView2, IShellItem, SIGDN_FILESYSPATH, SVGIO_SELECTION},
    },
    core::Interface,
};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};

impl Focus {
    // Capture only HWNDs at the gesture. The palette takes foreground before
    // submission, so looking up the active Explorer window later is unsafe.
    pub(in crate::desktop) fn pin(root: usize, pid: u32) -> Option<Self> {
        if unsafe { GetForegroundWindow() } as usize != root {
            return None;
        }
        Self::inspect_list(root as HWND)
            .ok()
            .filter(|focus| focus.pid == pid)
    }

    pub(in crate::desktop) fn pin_wheel(root: usize, hit: usize, pid: u32) -> Option<Self> {
        let focus = Self::pin(root, pid)?;
        // The foreground Progman and the WorkerW under the pointer can be
        // siblings. Only accept the actual host of this focused desktop view.
        let view = focus.view as HWND;
        (hit == root
            || (focus.desktop
                && unsafe { GetAncestor(view, GA_ROOT) } as usize == hit
                && desktop_pair(root as HWND, pid, view)))
        .then_some(focus)
    }

    fn visible(self) -> bool {
        let root = self.root as HWND;
        let list = self.list as HWND;
        let view = self.view as HWND;
        belongs_to(root, self.pid)
            && belongs_to(view, self.pid)
            && belongs_to(list, self.pid)
            && desktop(root, self.pid) == self.desktop
            && unsafe {
                IsWindowVisible(list) != 0
                    && (list == view || IsChild(view, list) != 0)
                    && (IsChild(root, view) != 0
                        || (self.desktop && desktop_pair(root, self.pid, view)))
            }
    }

    pub(in crate::desktop) fn files(self, deadline: Instant) -> FileRead {
        let valid = || Instant::now() < deadline && self.visible();
        if !valid() {
            return FileRead::NoSelection;
        }
        let Ok(_sta) = Apartment::enter() else {
            return FileRead::Unsupported;
        };
        let Some(view) = self.resolve_folder(valid) else {
            return FileRead::Unsupported;
        };
        // A directory may contain many unselected neighbours. Never fall
        // back to a focused row, a parent folder or a partial selection.
        let read = || {
            if !valid() {
                return None;
            }
            let items = unsafe {
                view.GetSelection(false)
                    .or_else(|_| view.Items(SVGIO_SELECTION))
            }
            .ok()?;
            let count = unsafe { items.GetCount() }.ok()?;
            collect_paths(count as usize, |index| {
                if !valid() {
                    return None;
                }
                item_path(&unsafe { items.GetItemAt(index as u32) }.ok()?)
            })
        };
        match read() {
            Some(paths) if read().as_ref() == Some(&paths) && valid() => FileRead::Selected(paths),
            _ => FileRead::NoSelection,
        }
    }
}

pub(super) fn item_path(item: &IShellItem) -> Option<String> {
    let name = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.ok()?;
    if name.is_null() {
        return None;
    }
    let path = unsafe { name.to_string() };
    unsafe { CoTaskMemFree(Some(name.0.cast())) };
    path.ok()
}

pub(super) fn selected(view: &IFolderView2) -> Option<i32> {
    let count = unsafe { view.ItemCount(SVGIO_SELECTION) }.ok();
    if count.is_some_and(|n| n != 1) {
        return None;
    }
    // The projected Result<i32> also treats S_FALSE (no match) as success
    // and can expose a zero-initialized output as a spurious first item.
    let mut index = -1;
    let status = unsafe { (view.vtable().GetSelectedItem)(view.as_raw(), 0, &mut index) };
    if status == S_OK && index >= 0 && count == Some(1) {
        return Some(index);
    }

    // Some Shell proxies omit the index API. Only accept a hint (including
    // row zero) when the view's sole selected item has that exact file path.
    let items = unsafe {
        view.GetSelection(false)
            .or_else(|_| view.Items(SVGIO_SELECTION))
    }
    .ok()?;
    if unsafe { items.GetCount() }.ok()? != 1 {
        return None;
    }
    let path = item_path(&unsafe { items.GetItemAt(0) }.ok()?)?;
    let matches = |i: i32| {
        i >= 0
            && unsafe { view.GetItem::<IShellItem>(i) }
                .ok()
                .and_then(|item| item_path(&item))
                .as_ref()
                == Some(&path)
    };
    if status == S_OK && index >= 0 {
        return matches(index).then_some(index);
    }
    unsafe { view.GetSelectionMarkedItem() }
        .ok()
        .filter(|&i| matches(i))
        .or_else(|| matches(0).then_some(0))
}
