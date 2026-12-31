//! A file list may expose complete paths through UI Automation without a
//! registered Shell view. Keep the provider on its MTA, never the paths.
use super::files::{ListRead, MAX_BYTES, MAX_ITEMS, encoded_bytes};
use super::*;
use std::path::Path;
use windows::Win32::System::Variant::VT_BOOL;
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

pub(super) struct ItemView {
    stamp: Stamp,
    list: IUIAutomationElement,
    // Only a successful fallback keeps row identities and their bare names.
    // The copied paths themselves belong exclusively to the snapshot.
    markers: Vec<Marker>,
}

struct Marker {
    element: IUIAutomationElement,
    name: String,
}

enum Rows {
    Paths(Vec<String>),
    Names(Vec<Marker>),
}

enum Item {
    Path(String),
    Name(String),
}

impl Marker {
    fn visible_extension(&self) -> bool {
        Path::new(&self.name)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| !ext.is_empty() && ext.chars().all(char::is_alphanumeric))
    }

    fn matches(&self, path: &str) -> bool {
        let path = Path::new(path);
        let same = |s: &std::ffi::OsStr| {
            s.to_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(&self.name))
        };
        // Some views hide the extension. Never accept a different visible
        // extension or infer a directory from the label.
        path.file_name().is_some_and(same)
            || (!self.name.contains('.') && path.file_stem().is_some_and(same))
    }
}

impl SelectionRead<'_> {
    fn item_property<T>(&self, get: impl FnOnce() -> windows::core::Result<T>) -> Option<T> {
        self.call(lesportal_ui::zh!("context.inaccessible"), get)
            .ok()
    }

    fn same_item(&self, a: &IUIAutomationElement, b: &IUIAutomationElement) -> bool {
        self.item_property(|| unsafe { self.api.CompareElements(a, b) })
            .is_some_and(|same| same.as_bool())
    }

    // Failure to obtain a pattern is not proof that the provider lacks it.
    fn available(&self, element: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> Option<bool> {
        let result = self.item_property(|| unsafe { element.GetCurrentPropertyValue(property) })?;
        (result.vt() == VT_BOOL).then_some(())?;
        bool::try_from(&result).ok()
    }

    fn copyable_item(&self, element: &IUIAutomationElement) -> Option<()> {
        if !self
            .item_property(|| unsafe { element.CurrentIsEnabled() })?
            .as_bool()
            || self.available(element, UIA_IsTextPatternAvailablePropertyId)?
        {
            return None;
        }
        if self.available(element, UIA_IsValuePatternAvailablePropertyId)? {
            let value = self.item_property(|| unsafe {
                element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            })?;
            self.item_property(|| unsafe { value.CurrentIsReadOnly() })?
                .as_bool()
                .then_some(())?;
        }
        Some(())
    }
}

fn row(kind: UIA_CONTROLTYPE_ID) -> bool {
    [
        UIA_ListItemControlTypeId,
        UIA_TreeItemControlTypeId,
        UIA_DataItemControlTypeId,
    ]
    .contains(&kind)
}

fn container(kind: UIA_CONTROLTYPE_ID) -> bool {
    [
        UIA_ListControlTypeId,
        UIA_TreeControlTypeId,
        UIA_DataGridControlTypeId,
        UIA_TableControlTypeId,
    ]
    .contains(&kind)
}

impl ItemView {
    pub(super) fn capture(
        reader: &SelectionRead<'_>,
        stamp: Stamp,
        authorize: SelectionAuthority,
    ) -> Option<(Self, ListRead)> {
        let (focused, list) = Self::focused_list(reader, stamp, false)?;
        let mut view = Self {
            stamp,
            list,
            markers: Vec::new(),
        };
        stamp.current().then_some(())?;
        let selection = view.read(reader, super::copy::enabled())?;
        let now = reader.item_property(|| unsafe { reader.api.GetFocusedElement() })?;
        reader.check_element(&now, stamp).ok()?;
        stamp.ensure_readable().ok()?;
        (reader.same_item(&focused, &now) && stamp.current()).then_some(())?;
        let result = match selection {
            Rows::Paths(paths) => view.same_paths(reader, paths)?,
            Rows::Names(markers) => {
                // A plain list of names may be a contact list or a tree of
                // commands. Only a direct file action may try such a source.
                match &authorize.trigger {
                    SelectionTrigger::Wheel(_) | SelectionTrigger::Hotkey(..) => {}
                    SelectionTrigger::Panel if markers.iter().any(Marker::visible_extension) => {}
                    _ => return None,
                }
                view.markers = markers;
                let paths = super::copy::files(&authorize, stamp, reader.deadline, || {
                    view.current_rows(reader, &focused).is_some()
                })?;
                if paths.len() != view.markers.len()
                    || !view
                        .markers
                        .iter()
                        .zip(&paths)
                        .all(|(m, path)| m.matches(path))
                {
                    return None;
                }
                ListRead::Copied(paths)
            }
        };
        stamp.current().then_some((view, result))
    }

    fn focused_list(
        reader: &SelectionRead<'_>,
        stamp: Stamp,
        copying: bool,
    ) -> Option<(IUIAutomationElement, IUIAutomationElement)> {
        stamp.current().then_some(())?;
        stamp.ensure_readable().ok()?;
        let focused = reader.item_property(|| unsafe { reader.api.GetFocusedElement() })?;
        reader.check_element(&focused, stamp).ok()?;
        if copying {
            reader.copyable_item(&focused)?;
        }
        let mut node = focused.clone();
        let mut kind = reader.item_property(|| unsafe { node.CurrentControlType() })?;
        // An item label can own keyboard focus. Never walk out of a search
        // box, rename editor or combo box to find a selection below it.
        if kind == UIA_TextControlTypeId || kind == UIA_ImageControlTypeId {
            let walker = reader.item_property(|| unsafe { reader.api.ControlViewWalker() })?;
            node = reader.item_property(|| unsafe { walker.GetParentElement(&node) })?;
            reader.check_element(&node, stamp).ok()?;
            kind = reader.item_property(|| unsafe { node.CurrentControlType() })?;
            row(kind).then_some(())?;
        }
        let list = if row(kind) {
            // A row and the container it names must both belong to the
            // original window, even if several windows share the same PID.
            Self::in_window(reader, stamp, &focused)?;
            let item = selection_item(reader, &node)?;
            if copying {
                reader
                    .item_property(|| unsafe { item.CurrentIsSelected() })?
                    .as_bool()
                    .then_some(())?;
            }
            reader.item_property(|| unsafe { item.CurrentSelectionContainer() })?
        } else {
            container(kind).then_some(())?;
            node
        };
        Some((focused, list))
    }

    fn current_rows(
        &self,
        reader: &SelectionRead<'_>,
        focused: &IUIAutomationElement,
    ) -> Option<()> {
        let (now, list) = Self::focused_list(reader, self.stamp, true)?;
        if !reader.same_item(focused, &now) || !reader.same_item(&self.list, &list) {
            return None;
        }
        self.same_rows(reader)?;
        let now = reader.item_property(|| unsafe { reader.api.GetFocusedElement() })?;
        reader.check_element(&now, self.stamp).ok()?;
        self.stamp.ensure_readable().ok()?;
        (reader.same_item(focused, &now) && self.stamp.current()).then_some(())
    }

    fn same_rows(&self, reader: &SelectionRead<'_>) -> Option<()> {
        self.stamp.ensure_readable().ok()?;
        let Rows::Names(rows) = self.read(reader, true)? else {
            return None;
        };
        (self.markers.len() == rows.len()
            && self
                .markers
                .iter()
                .zip(&rows)
                .all(|(a, b)| a.name == b.name && reader.same_item(&a.element, &b.element)))
        .then_some(())
    }

    fn same_paths(&self, reader: &SelectionRead<'_>, paths: Vec<String>) -> Option<ListRead> {
        match self.read(reader, false)? {
            Rows::Paths(again) if paths == again => Some(ListRead::Direct(paths)),
            _ => None,
        }
    }

    pub(super) fn verify(&self, reader: &SelectionRead<'_>) -> Option<ListRead> {
        if !self.markers.is_empty() {
            self.same_rows(reader)?;
            self.same_rows(reader)?;
            return Some(ListRead::SameRows);
        }
        let Rows::Paths(paths) = self.read(reader, false)? else {
            return None;
        };
        self.same_paths(reader, paths)
    }

    // The panel may now own focus. Recheck the very same visible container
    // under the original native window, without asking for the new focus.
    fn visible(&self, reader: &SelectionRead<'_>) -> Option<()> {
        reader.check_element(&self.list, self.stamp).ok()?;
        let kind = reader.item_property(|| unsafe { self.list.CurrentControlType() })?;
        if !container(kind)
            || reader
                .item_property(|| unsafe { self.list.CurrentIsOffscreen() })?
                .as_bool()
        {
            return None;
        }
        Self::in_window(reader, self.stamp, &self.list)
    }

    fn in_window(
        reader: &SelectionRead<'_>,
        stamp: Stamp,
        element: &IUIAutomationElement,
    ) -> Option<()> {
        // Virtual controls can have no native handle of their own.
        let walker = reader.item_property(|| unsafe { reader.api.ControlViewWalker() })?;
        let mut node = element.clone();
        for _ in 0..12 {
            let hwnd = reader
                .item_property(|| unsafe { node.CurrentNativeWindowHandle() })?
                .0;
            if !hwnd.is_null() {
                let root = stamp.window as HWND;
                let mut pid = 0;
                return unsafe {
                    (GetAncestor(hwnd, GA_ROOT) == root
                        && GetWindowThreadProcessId(root, &mut pid) != 0
                        && pid == stamp.pid
                        && GetWindowThreadProcessId(hwnd, &mut pid) != 0
                        && pid == stamp.pid
                        && IsWindowVisible(hwnd) != 0
                        && IsIconic(root) == 0)
                        .then_some(())
                };
            }
            node = reader.item_property(|| unsafe { walker.GetParentElement(&node) })?;
            reader.check_element(&node, stamp).ok()?;
        }
        None
    }

    fn read(&self, reader: &SelectionRead<'_>, names: bool) -> Option<Rows> {
        self.visible(reader)?;
        let pattern = reader.item_property(|| unsafe {
            self.list
                .GetCurrentPatternAs::<IUIAutomationSelectionPattern>(UIA_SelectionPatternId)
        })?;
        let items = reader.item_property(|| unsafe { pattern.GetCurrentSelection() })?;
        let count = usize::try_from(reader.item_property(|| unsafe { items.Length() })?).ok()?;
        (1..=MAX_ITEMS).contains(&count).then_some(())?;
        let mut paths = Vec::new();
        let mut markers: Vec<Marker> = Vec::new();
        let mut bytes = 1;
        for i in 0..count {
            let element = reader.item_property(|| unsafe { items.GetElement(i as i32) })?;
            reader.check_element(&element, self.stamp).ok()?;
            row(reader.item_property(|| unsafe { element.CurrentControlType() })?).then_some(())?;
            let item = selection_item(reader, &element)?;
            let owner = reader.item_property(|| unsafe { item.CurrentSelectionContainer() })?;
            if !reader.same_item(&self.list, &owner)
                || !reader
                    .item_property(|| unsafe { item.CurrentIsSelected() })?
                    .as_bool()
            {
                return None;
            }
            let item = item_value(reader, &element, names && paths.is_empty())?;
            reader.check_element(&element, self.stamp).ok()?;
            match item {
                Item::Path(path) if markers.is_empty() => {
                    bytes += encoded_bytes(&path);
                    paths.push(path);
                }
                Item::Name(name) if paths.is_empty() => {
                    if markers.iter().any(|m| m.name.eq_ignore_ascii_case(&name)) {
                        return None;
                    }
                    reader.copyable_item(&element)?;
                    Self::in_window(reader, self.stamp, &element)?;
                    // Even a drive root adds at least four encoded bytes.
                    bytes += encoded_bytes(&name) + 4;
                    markers.push(Marker { element, name });
                }
                // Never repair a partial view with a second provider.
                _ => return None,
            }
            if bytes > MAX_BYTES {
                return None;
            }
        }
        self.visible(reader)?;
        if markers.is_empty() {
            Some(Rows::Paths(paths))
        } else {
            reader.copyable_item(&self.list)?;
            Some(Rows::Names(markers))
        }
    }
}

fn selection_item(
    reader: &SelectionRead<'_>,
    element: &IUIAutomationElement,
) -> Option<IUIAutomationSelectionItemPattern> {
    reader.item_property(|| unsafe {
        element.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
    })
}

fn item_value(
    reader: &SelectionRead<'_>,
    element: &IUIAutomationElement,
    mut names: bool,
) -> Option<Item> {
    let value = reader.item_property(|| unsafe {
        element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
    });
    if let Some(value) = &value {
        if !reader
            .item_property(|| unsafe { value.CurrentIsReadOnly() })?
            .as_bool()
        {
            return None;
        }
        let raw = reader.item_property(|| unsafe { value.CurrentValue() })?;
        if let Some(path) = inspect_value(Some(raw), &mut names) {
            return Some(Item::Path(path));
        }
    }
    let legacy = reader.item_property(|| unsafe {
        element.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
            UIA_LegacyIAccessiblePatternId,
        )
    });
    if let Some(legacy) = &legacy
        && let Some(path) = inspect_value(
            reader.item_property(|| unsafe { legacy.CurrentValue() }),
            &mut names,
        )
    {
        return Some(Item::Path(path));
    }
    let name = value_string(reader.item_property(|| unsafe { element.CurrentName() })?)?;
    if !names || !bare_name(&name) {
        return local_file_path(name).map(Item::Path);
    }
    if reader.available(element, UIA_IsValuePatternAvailablePropertyId)? != value.is_some()
        || reader.available(element, UIA_IsLegacyIAccessiblePatternAvailablePropertyId)?
            != legacy.is_some()
    {
        return None;
    }
    if let Some(legacy) = legacy
        && (reader.item_property(|| unsafe { legacy.CurrentState() })? & STATE_SYSTEM_PROTECTED
            != 0
            || reader.item_property(|| unsafe { legacy.CurrentRole() })? == ROLE_SYSTEM_TEXT)
    {
        return None;
    }
    Some(Item::Name(name))
}

fn value_string(value: windows::core::BSTR) -> Option<String> {
    if value.len() > 32_767 {
        return None;
    }
    String::try_from(value).ok()
}

// A malformed, inaccessible or nonlocal path is not a missing value.
fn inspect_value(value: Option<windows::core::BSTR>, names: &mut bool) -> Option<String> {
    let Some(raw) = value.and_then(value_string) else {
        *names = false;
        return None;
    };
    if *names && !raw.is_empty() && !bare_name(&raw) {
        *names = false;
    }
    local_file_path(raw)
}

fn bare_name(name: &str) -> bool {
    !name.contains('\\') && name.encode_utf16().count() <= 255 && valid_part(name)
}

// Never join labels with a guessed directory, canonicalize, or probe a
// provider-supplied path. Only the drive root is queried to reject mappings.
pub(super) fn local_file_path(path: String) -> Option<String> {
    if path.encode_utf16().count() > 32_767 {
        return None;
    }
    let bytes = path.as_bytes();
    if bytes.len() < 4 || !bytes[0].is_ascii_alphabetic() || &bytes[1..3] != b":\\" {
        return None;
    }
    let rest = path.strip_suffix('\\').unwrap_or(&path);
    if !rest[3..].split('\\').all(valid_part) {
        return None;
    }
    let root = [bytes[0] as u16, b':' as u16, b'\\' as u16, 0];
    matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 6).then_some(path)
}

fn valid_part(part: &str) -> bool {
    if part.is_empty()
        || part.ends_with([' ', '.'])
        || part.contains([':', '/', '*', '?', '"', '<', '>', '|'])
        || part.chars().any(char::is_control)
    {
        return false;
    }
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !stem
        .strip_prefix("LPT")
        .or_else(|| stem.strip_prefix("COM"))
        .is_some_and(|s| {
            matches!(
                s,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}
