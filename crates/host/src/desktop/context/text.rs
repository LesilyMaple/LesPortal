//! Resolve text through the focused element, its document or a verified
//! drag. Only TextPattern.GetSelection ever supplies a range for GetText.
use super::*;
use windows::Win32::{
    Foundation::POINT,
    System::{Ole::*, Variant::VT_R8},
};

// Absence of a provider is different from a reported caret or empty range.
// Only Missing may use narrowly scoped alternate evidence.
enum Lookup<T> {
    Selected(T),
    Empty,
    Missing,
}
impl<T> Lookup<T> {
    fn require(self) -> Result<T, String> {
        match self {
            Self::Selected(value) => Ok(value),
            Self::Empty => Err(lesportal_ui::zh!("context.noSelection").into()),
            Self::Missing => Err(lesportal_ui::zh!("context.inaccessible").into()),
        }
    }
}

// Null COM interfaces and unsupported operations are common. Other failures
// (including denial, timeout and stale objects) must never authorize a copy.
fn optional<T>(result: windows::core::Result<T>) -> windows::core::Result<Option<T>> {
    use windows::Win32::Foundation::{E_FAIL, E_NOINTERFACE, E_NOTIMPL};
    match result {
        Ok(value) => Ok(Some(value)),
        Err(err)
            if err.code() == windows::core::Error::empty().code()
                || err.code().0 as u32 == UIA_E_NOTSUPPORTED
                || [E_FAIL, E_NOINTERFACE, E_NOTIMPL].contains(&err.code()) =>
        {
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

impl SelectionRead<'_> {
    fn optional_text<T>(
        &self,
        read: impl FnOnce() -> windows::core::Result<T>,
    ) -> Result<Option<T>, String> {
        self.call(lesportal_ui::zh!("context.inaccessible"), || {
            optional(read())
        })
    }
    pub(super) fn focused_text(
        &self,
        stamp: Stamp,
        permit: SelectionPermit,
        authority: &SelectionAuthority,
    ) -> ReadResult {
        if !stamp.current() {
            return Err(lesportal_ui::zh!("context.changedBefore").into());
        }
        let focused = self.call(lesportal_ui::zh!("context.noFocus"), || unsafe {
            self.api.GetFocusedElement()
        })?;
        let anchor = self.find_text(focused.clone(), stamp, true)?;
        if !stamp.current() {
            return Err(lesportal_ui::zh!("context.changedBefore").into());
        }
        if matches!(anchor, Lookup::Missing)
            && copy::enabled()
            && let Some(value) = self.copy_missing(stamp, &focused, authority, &permit)
        {
            return Ok(Some(value));
        }
        self.read_text(
            &anchor.require()?,
            || stamp.current(),
            true,
            permit,
            Some(authority),
        )
    }

    // A native EDIT supplies its own offsets. Other missing providers require
    // both a direct text action and a recent real drag on visible text.
    fn copy_missing(
        &self,
        stamp: Stamp,
        focused: &IUIAutomationElement,
        authority: &SelectionAuthority,
        permit: &SelectionPermit,
    ) -> Option<String> {
        let native = stamp.copy_range()?;
        let failed = lesportal_ui::zh!("context.inaccessible");
        let at_drag = || {
            let point = stamp.selection_point()?;
            self.call(failed, || unsafe { self.api.ElementFromPoint(point) })
                .ok()
        };
        let hit = if native.is_none() {
            if !matches!(
                authority.trigger,
                SelectionTrigger::Wheel(_) | SelectionTrigger::Hotkey(..)
            ) {
                return None;
            }
            Some(at_drag()?)
        } else {
            None
        };
        let same = |a: &IUIAutomationElement, b: &IUIAutomationElement| {
            self.call(failed, || unsafe { self.api.CompareElements(a, b) })
                .is_ok_and(|ok| ok.as_bool())
        };
        let verified = || -> Option<()> {
            let now = self
                .call(failed, || unsafe { self.api.GetFocusedElement() })
                .ok()?;
            if !same(focused, &now) {
                return None;
            }
            self.check_element(&now, stamp).ok()?;
            if let Some(hit) = &hit {
                if !same(hit, &at_drag()?) {
                    return None;
                }
                self.check_element(hit, stamp).ok()?;
                for e in [&now, hit] {
                    let role = self
                        .call(failed, || unsafe { e.CurrentControlType() })
                        .ok()?;
                    if ![UIA_DocumentControlTypeId, UIA_TextControlTypeId].contains(&role)
                        || self
                            .call(failed, || unsafe { e.CurrentIsOffscreen() })
                            .ok()?
                            .as_bool()
                    {
                        return None;
                    }
                }
            } else if self
                .call(failed, || unsafe { now.CurrentNativeWindowHandle() })
                .ok()?
                .0
                != stamp.copy_focus()?
            {
                return None;
            }
            // An interface becoming available, even with a caret, invalidates
            // the original evidence. Re-evaluate without reading any body.
            matches!(self.find_text(now, stamp, true).ok()?, Lookup::Missing).then_some(())
        };
        copy::text(authority, stamp, self.deadline, || {
            permit.ready_now() && verified().is_some()
        })
    }

    pub(super) fn anchor(&self, stamp: Stamp, allow_related: bool) -> Result<Anchor, String> {
        if !stamp.current() {
            return Err(lesportal_ui::zh!("context.changedBefore").into());
        }
        let api = self.api;
        let element = self.call(lesportal_ui::zh!("context.noFocus"), || unsafe {
            api.GetFocusedElement()
        })?;
        let anchor = self.find_text(element, stamp, allow_related)?.require()?;
        if !stamp.current() {
            return Err(lesportal_ui::zh!("context.changedBefore").into());
        }
        Ok(anchor)
    }

    pub(super) fn native_anchor(&self, watch: &TrayWatch) -> Result<Anchor, String> {
        let changed = lesportal_ui::zh!("context.changedBefore");
        if !watch.current() {
            return Err(changed.into());
        }
        let hwnd = windows::Win32::Foundation::HWND(watch.focus() as *mut _);
        let element = self.call(changed, || unsafe { self.api.ElementFromHandle(hwnd) })?;
        if self.call(changed, || unsafe { element.CurrentNativeWindowHandle() })? != hwnd {
            return Err(changed.into());
        }
        self.anchor_element(element, watch.stamp)
    }

    pub(super) fn anchor_element(
        &self,
        element: IUIAutomationElement,
        stamp: Stamp,
    ) -> Result<Anchor, String> {
        self.find_text(element, stamp, false)?.require()
    }

    // Only a missing provider or an empty non-editor selection is eligible
    // for another lookup. Protection, stale focus and multi-range errors stop.
    fn find_text(
        &self,
        element: IUIAutomationElement,
        stamp: Stamp,
        allow_related: bool,
    ) -> Result<Lookup<Anchor>, String> {
        stamp.ensure_readable()?;
        let unavailable = lesportal_ui::zh!("context.inaccessible");
        let mut outcome = Lookup::Missing;
        let mut node = element.clone();
        let mut walker: Option<IUIAutomationTreeWalker> = None;
        for depth in 0..=12 {
            self.check_element(&node, stamp)?;
            let kind = self.call(unavailable, || unsafe { node.CurrentControlType() })?;
            let editor = kind == UIA_EditControlTypeId || kind == UIA_ComboBoxControlTypeId;
            let document = kind == UIA_DocumentControlTypeId;
            if (depth == 0 || editor || document)
                && let Some(pattern) = self.optional_text(|| unsafe {
                    node.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                })?
            {
                match self.selected_range(&pattern)? {
                    Lookup::Selected(range) => {
                        return Ok(Lookup::Selected(Anchor {
                            stamp,
                            element,
                            hit: None,
                            document: (depth != 0).then_some(node),
                            pattern,
                            range,
                        }));
                    }
                    Lookup::Empty => outcome = Lookup::Empty,
                    Lookup::Missing => (),
                }
            }
            if editor {
                return Ok(outcome);
            }
            if document || kind == UIA_WindowControlTypeId || depth == 12 {
                break;
            }
            let tree = match &walker {
                Some(tree) => tree,
                None => walker
                    .insert(self.call(unavailable, || unsafe { self.api.ControlViewWalker() })?),
            };
            let parent = self.optional_text(|| unsafe { tree.GetParentElement(&node) })?;
            let Some(parent) = parent else {
                break;
            };
            node = parent;
        }
        if allow_related {
            self.related_text(element, stamp, outcome)
        } else {
            Ok(outcome)
        }
    }

    pub(super) fn text(
        &self,
        anchor: &Anchor,
        current: impl Fn() -> bool,
        require_foreground_focus: bool,
        permit: SelectionPermit,
    ) -> ReadResult {
        self.read_text(anchor, current, require_foreground_focus, permit, None)
    }

    fn read_text(
        &self,
        anchor: &Anchor,
        current: impl Fn() -> bool,
        require_foreground_focus: bool,
        permit: SelectionPermit,
        authority: Option<&SelectionAuthority>,
    ) -> ReadResult {
        let changed = lesportal_ui::zh!("context.changedDuring");
        let check_protection = || {
            for element in std::iter::once(&anchor.element)
                .chain(&anchor.document)
                .chain(&anchor.hit)
            {
                if self
                    .call(changed, || unsafe { element.CurrentIsPassword() })?
                    .as_bool()
                {
                    return Err(lesportal_ui::zh!("context.protected").to_owned());
                }
            }
            Ok(())
        };
        let check = || -> Result<(), String> {
            if !current() {
                return Err(changed.into());
            }
            if require_foreground_focus {
                let focused = self.call(changed, || unsafe { self.api.GetFocusedElement() })?;
                if !self
                    .call(changed, || unsafe {
                        self.api.CompareElements(&anchor.element, &focused)
                    })?
                    .as_bool()
                {
                    return Err(changed.into());
                }
            }
            if let Some(hit) = &anchor.hit {
                let point = anchor.stamp.selection_point().ok_or(changed)?;
                let now = self.call(changed, || unsafe { self.api.ElementFromPoint(point) })?;
                if !self
                    .call(changed, || unsafe { self.api.CompareElements(hit, &now) })?
                    .as_bool()
                {
                    return Err(changed.into());
                }
                if !self.selection_covers(&anchor.range, point)? {
                    return Err(changed.into());
                }
                let owner = self.call(changed, || unsafe { anchor.range.GetEnclosingElement() })?;
                self.check_element(&owner, anchor.stamp)?;
            }
            check_protection()?;
            let Lookup::Selected(selected) = self.selected_range(&anchor.pattern)? else {
                return Err(changed.into());
            };
            if !self
                .call(changed, || unsafe { anchor.range.Compare(&selected) })?
                .as_bool()
                || !current()
            {
                return Err(changed.into());
            }
            Ok(())
        };
        let value = loop {
            if !permit.wait_ready(self.deadline)? {
                return Ok(None);
            }
            check()?;
            check_protection()?;
            let value = self.with_timeout(|| {
                read_body(
                    anchor.stamp,
                    &current,
                    || permit.ready_now(),
                    self.deadline,
                    || {
                        // The extra UTF-16 unit distinguishes a complete result from truncation.
                        #[cfg(test)]
                        tests::note_get_text();
                        optional(unsafe { anchor.range.GetText(4097) })
                    },
                )
            })?;
            if let Some(value) = value {
                break value;
            }
            // A manager mutation overlapped source verification. Recheck both
            // sources after the new policy settles within the original budget.
        };
        if value.as_ref().is_none_or(|body| body.is_empty())
            && let Some(authority) = authority.filter(|_| copy::enabled())
            && let Some(text) = copy::text(authority, anchor.stamp, self.deadline, || {
                let provider = anchor.document.as_ref().unwrap_or(&anchor.element);
                permit.ready_now()
                    && check().is_ok()
                    && self
                        .call(changed, || unsafe { provider.CurrentControlType() })
                        .is_ok_and(|kind| {
                            [
                                UIA_EditControlTypeId,
                                UIA_DocumentControlTypeId,
                                UIA_TextControlTypeId,
                                UIA_ComboBoxControlTypeId,
                            ]
                            .contains(&kind)
                        })
                    && self
                        .call(changed, || unsafe { provider.CurrentIsEnabled() })
                        .is_ok_and(|v| v.as_bool())
            })
        {
            return Ok(Some(text));
        }
        let value = value.ok_or(lesportal_ui::zh!("context.readFailed"))?;
        if value.len() > 4096 {
            return Err(lesportal_ui::zh!("context.tooLong").into());
        }
        if value.is_empty() {
            return Err(lesportal_ui::zh!("context.empty").into());
        }
        check()?;
        if !permit.wait_ready(self.deadline)? {
            return Ok(None);
        }
        if !current() || Instant::now() >= self.deadline {
            return Err(changed.into());
        }
        anchor.stamp.ensure_readable()?;
        Ok(Some(value.to_string()))
    }

    // An absent range or a caret may fall through to another provider.
    // Disjoint selections must never be reduced to their first segment.
    fn selected_range(
        &self,
        pattern: &IUIAutomationTextPattern,
    ) -> Result<Lookup<IUIAutomationTextRange>, String> {
        let Some(ranges) = self.optional_text(|| unsafe { pattern.GetSelection() })? else {
            return Ok(Lookup::Missing);
        };
        match self.call(lesportal_ui::zh!("context.oneRange"), || unsafe {
            ranges.Length()
        })? {
            0 => return Ok(Lookup::Empty),
            1 => (),
            _ => return Err(lesportal_ui::zh!("context.oneRange").into()),
        }
        let failed = lesportal_ui::zh!("context.rangeFailed");
        let range = self.call(failed, || unsafe { ranges.GetElement(0) })?;
        let span = self.call(failed, || unsafe {
            range.CompareEndpoints(
                TextPatternRangeEndpoint_Start,
                &range,
                TextPatternRangeEndpoint_End,
            )
        })?;
        Ok(if span < 0 {
            Lookup::Selected(range)
        } else {
            Lookup::Empty
        })
    }

    fn related_text(
        &self,
        focused: IUIAutomationElement,
        stamp: Stamp,
        mut original: Lookup<Anchor>,
    ) -> Result<Lookup<Anchor>, String> {
        let unavailable = lesportal_ui::zh!("context.inaccessible");
        if let Some(anchor) = self.text_child(&focused, stamp, &mut original)? {
            return Ok(Lookup::Selected(anchor));
        }
        let Some(point) = stamp.selection_point() else {
            return Ok(original);
        };
        let hit = self
            .call(unavailable, || unsafe { self.api.ElementFromPoint(point) })
            .inspect_err(|_| {
                crate::platform_log::record("selection_text_hit_failed", None, None)
            })?;
        self.check_element(&hit, stamp)?;
        let mut anchor = match self.text_child(&hit, stamp, &mut original)? {
            Some(anchor) => anchor,
            None => match self.find_text(hit, stamp, false) {
                Ok(Lookup::Selected(anchor)) => anchor,
                other => {
                    crate::platform_log::record("selection_text_range_failed", None, None);
                    return match other? {
                        Lookup::Missing => Ok(original),
                        outcome => Ok(outcome),
                    };
                }
            },
        };
        // The hit is a hint, never the source of any text. Check the visible
        // selection against the drag before and after GetText (see text()).
        anchor.hit = Some(std::mem::replace(&mut anchor.element, focused));
        Ok(Lookup::Selected(anchor))
    }

    fn text_child(
        &self,
        element: &IUIAutomationElement,
        stamp: Stamp,
        outcome: &mut Lookup<Anchor>,
    ) -> Result<Option<Anchor>, String> {
        let unavailable = lesportal_ui::zh!("context.inaccessible");
        let Some(child) = self.optional_text(|| unsafe {
            element.GetCurrentPatternAs::<IUIAutomationTextChildPattern>(UIA_TextChildPatternId)
        })?
        else {
            return Ok(None);
        };
        let Some(container) = self.optional_text(|| unsafe { child.TextContainer() })? else {
            return Ok(None);
        };
        self.check_element(&container, stamp)?;
        let Some(pattern) = self.optional_text(|| unsafe {
            container.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
        })?
        else {
            return Ok(None);
        };
        let range = match self.selected_range(&pattern)? {
            Lookup::Missing => return Ok(None),
            Lookup::Empty => {
                *outcome = Lookup::Empty;
                return Ok(None);
            }
            Lookup::Selected(range) => range,
        };
        *outcome = Lookup::Empty;
        // Never substitute the entire heading, or a selection elsewhere in
        // the document. A focused child must overlap the selected range.
        let Ok(span) = self.call(unavailable, || unsafe { child.TextRange() }) else {
            return Ok(None);
        };
        let start = TextPatternRangeEndpoint_Start;
        let end = TextPatternRangeEndpoint_End;
        if self.call(unavailable, || unsafe {
            range.CompareEndpoints(start, &span, end)
        })? >= 0
            || self.call(unavailable, || unsafe {
                range.CompareEndpoints(end, &span, start)
            })? <= 0
        {
            return Ok(None);
        }
        Ok(Some(Anchor {
            stamp,
            element: element.clone(),
            hit: None,
            document: Some(container),
            pattern,
            range,
        }))
    }

    pub(super) fn selection_covers(
        &self,
        range: &IUIAutomationTextRange,
        point: POINT,
    ) -> Result<bool, String> {
        // Wrap the owned array inside the timed call so a late return frees it too.
        let rects = self.call(lesportal_ui::zh!("context.inaccessible"), || unsafe {
            range.GetBoundingRectangles().map(Rectangles)
        })?;
        let covers = rects.contains(point);
        if !covers {
            crate::platform_log::record("selection_text_outside_range", None, None);
        }
        Ok(covers)
    }
}

struct Rectangles(*mut SAFEARRAY);

impl Drop for Rectangles {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = SafeArrayDestroy(self.0);
            }
        }
    }
}

impl Rectangles {
    fn contains(&self, point: POINT) -> bool {
        // UIA supplies screen-space (left, top, width, height) per visible line.
        let a = self.0;
        unsafe {
            if a.is_null()
                || SafeArrayGetDim(a) != 1
                || SafeArrayGetVartype(a) != Ok(VT_R8)
                || SafeArrayGetElemsize(a) as usize != size_of::<f64>()
            {
                return false;
            }
            let (Ok(lo), Ok(hi)) = (SafeArrayGetLBound(a, 1), SafeArrayGetUBound(a, 1)) else {
                return false;
            };
            let count = i64::from(hi) - i64::from(lo) + 1;
            if !(4..=4 * 4096).contains(&count) || count % 4 != 0 {
                return false;
            }
            let (x, y) = (f64::from(point.x), f64::from(point.y));
            for first in (lo..=hi).step_by(4) {
                let mut values = [0.0_f64; 4];
                for (i, value) in values.iter_mut().enumerate() {
                    let index = first + i as i32;
                    if SafeArrayGetElement(a, &index, std::ptr::from_mut(value).cast()).is_err()
                        || !value.is_finite()
                    {
                        return false;
                    }
                }
                let [left, top, width, height] = values;
                if left <= x && x < left + width && top <= y && y < top + height {
                    return true;
                }
            }
        }
        false
    }
}
