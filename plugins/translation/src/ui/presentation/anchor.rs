//! Keep a visible translation at the same screen position when earlier replies
//! arrive. GPUI exposes the old row bounds at render and the new ones at prepaint.
use super::*;

pub(in crate::ui) struct ResultRows {
    providers: Vec<Source>,
    fixed: Option<Source>,
    target: Option<Source>,
    requests: [(u64, bool); Source::ALL.len()],
}

pub(super) struct ReadingAnchor {
    pub(super) index: usize,
    offset: Pixels,
    top: Pixels,
}

// An inactive AI section may disappear entirely. Track the header below the
// optional separator, even when a different section becomes the first row.
fn header_top(scroll: &ScrollHandle, index: usize) -> Option<Pixels> {
    let top = scroll.bounds_for_item(index)?.top() - scroll.bounds().top();
    Some(if index == 0 {
        top
    } else {
        top + design::FIELD_GAP.pixels()
    })
}

impl TranslationWindow {
    pub(super) fn reading_anchor(
        &mut self,
        scroll: &ScrollHandle,
        providers: &[Source],
        fixed: Option<Source>,
        w: &Window,
    ) -> Option<ReadingAnchor> {
        let target = self.reading_target;
        let requests = self
            .panels
            .each_ref()
            .map(|panel| (panel.request, matches!(panel.result, ResultView::Loading)));
        let previous = self.result_rows.replace(ResultRows {
            providers: providers.to_vec(),
            fixed,
            target,
            requests,
        })?;
        if previous.fixed != fixed || previous.providers.len() != scroll.children_count() {
            return None;
        }
        if target != previous.target
            && let Some(source) = target
        {
            // Keep a new jump authoritative if AI disappeared in the same frame.
            if previous.providers != providers
                && let Some(index) = providers.iter().position(|&s| s == source)
            {
                scroll.scroll_to_top_of_item(index);
            }
            return None;
        }
        if previous.requests == requests {
            return None;
        }
        let offset = scroll.offset().y;
        let old = &previous.providers;
        let current = navigation::current_index(
            scroll,
            old,
            target,
            self.reading.focus && fixed.is_none(),
            w,
        );
        // No user intent yet: leave the list at its natural start as results arrive.
        let active = self.panel(*old.get(current)?);
        let row = if target.is_none()
            && (offset == Pixels::ZERO || active.collapsed || !active.result.readable())
        {
            old.iter().position(|&s| Some(s) == self.hovered_result)?
        } else {
            current
        };
        let source = *old.get(row)?;
        let index = providers.iter().position(|&s| s == source)?;
        let panel = self.panel(source);
        if panel.collapsed
            || !panel.result.readable()
            || previous.requests[source as usize] != requests[source as usize]
            || (row == index
                && old[..row]
                    .iter()
                    .all(|&s| previous.requests[s as usize] == requests[s as usize]))
        {
            return None;
        }
        let top = header_top(scroll, row)?;
        let viewport = scroll.bounds();
        if top + offset >= viewport.size.height
            || scroll.bounds_for_item(row)?.bottom() + offset <= viewport.top()
        {
            return None;
        }
        Some(ReadingAnchor { index, offset, top })
    }
}

impl ReadingAnchor {
    pub(super) fn restore(self, scroll: &ScrollHandle, w: &mut Window) {
        let Some(top) = header_top(scroll, self.index) else {
            return;
        };
        let min = -scroll.max_offset().y.max(Pixels::ZERO);
        let mut position = scroll.offset();
        // Only layout clamping may have moved us; never undo another scroll or jump.
        if position.y != self.offset.clamp(min, Pixels::ZERO) {
            return;
        }
        let wanted = (self.offset + self.top - top).clamp(min, Pixels::ZERO);
        if w.pixel_snap(position.y) != w.pixel_snap(wanted) {
            position.y = wanted;
            scroll.set_offset(position);
            w.request_animation_frame();
        }
    }
}
