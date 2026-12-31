//! Window-local paging. Never infer a mark's membership from a partial list.
use super::*;
use lesportal_ui::ScrollContainer;
use std::collections::HashSet;

pub(super) const INITIAL_CAPACITY: usize = crate::data::search::PAGE * 6;

pub(super) struct Paging {
    pub load: Load,
    pub terms: Arc<Terms>,
    pub revision: Option<u64>,
    pub latest: u64,
    pub older: bool,
    pub newer: bool,
    pub outside: HashSet<i64>,
    // One keyboard move at a boundary, never a deferred paste.
    pub movement: Option<i64>,
    wrapping: bool,
    capacity: usize,
}

impl Paging {
    pub fn new(text: &str) -> Self {
        Self {
            load: Load::Head,
            terms: Arc::new(Terms::new(text)),
            revision: None,
            latest: 0,
            older: false,
            newer: false,
            outside: HashSet::new(),
            movement: None,
            wrapping: false,
            capacity: INITIAL_CAPACITY,
        }
    }
}

impl HistoryWindow {
    // Rebuild one window around the current viewport after a mutation.
    // Never splice keys from two revisions or replay every earlier page.
    pub(super) fn refresh(&mut self, cx: &App) {
        self.paging.movement = None;
        self.paging.wrapping = false;
        let index = self.layout.anchor(self.scroll.read(cx)).0;
        let anchor = match self.page {
            Page::Details(id, _) => self.rows.iter().find(|r| r.id == id),
            _ if self.paging.newer || index >= 16 => self.rows.get(index),
            _ => None,
        };
        self.paging.load = anchor.map_or(Load::Head, |r| Load::Around(r.key()));
        self.search(false);
    }

    pub(super) fn fetch_near(&mut self, range: &std::ops::Range<usize>) {
        if !matches!(self.list, ListRead::Ready) || self.rows.is_empty() || self.closing {
            return;
        }
        // Leave space on both sides even for an unusually tall viewport.
        self.paging.capacity = self.paging.capacity.max(range.len() * 3);
        if self.paging.older && range.end + 4 >= self.rows.len() {
            self.paging.load = Load::After(self.rows.last().unwrap().key());
        } else if self.paging.newer && range.start <= 4 {
            self.paging.load = Load::Before(self.rows[0].key());
        } else {
            return;
        }
        self.search(false);
    }

    fn select_index(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(self.rows[index].id);
        ScrollContainer::cancel(w, cx);
        self.layout.reveal(index);
    }

    pub(super) fn navigate(&mut self, up: bool, w: &mut Window, cx: &mut Context<Self>) {
        let n = self.rows.len();
        let selected = self.rows.iter().position(|r| Some(r.id) == self.selected);
        self.paging.movement = None;
        let Some(i) = selected else {
            self.select_index(if up { n - 1 } else { 0 }, w, cx);
            return;
        };
        let load = if up && i == 0 && self.paging.newer {
            Load::Before(self.rows[i].key())
        } else if !up && i + 1 == n && self.paging.older {
            Load::After(self.rows[i].key())
        } else if up && i == 0 && self.paging.older {
            Load::Tail
        } else if !up && i + 1 == n && self.paging.newer {
            Load::Head
        } else {
            self.select_index(if up { (i + n - 1) % n } else { (i + 1) % n }, w, cx);
            return;
        };
        if matches!(self.list, ListRead::Failed(_) | ListRead::Disconnected) {
            return;
        }
        if matches!(self.list, ListRead::Loading(_)) && self.paging.load != load {
            return;
        }
        self.paging.movement = Some(self.rows[i].id);
        self.paging.wrapping = matches!(load, Load::Head | Load::Tail);
        if matches!(self.list, ListRead::Ready) {
            self.paging.load = load;
            self.search(false);
        }
    }

    pub(super) fn accept(&mut self, mut page: Results, w: &mut Window, cx: &mut Context<Self>) {
        let request = self.paging.load;
        let first = self.paging.revision.is_none();
        let movement = self.paging.movement.take().filter(|id| {
            self.selected == Some(*id)
                && matches!(self.page, Page::History)
                && self.query.read(cx).focus_handle(cx).is_focused(w)
        });
        // A delayed wrap must not displace a newer click or reverse move.
        if std::mem::take(&mut self.paging.wrapping) && movement.is_none() {
            if self.paging.revision != Some(page.revision) {
                self.refresh(cx);
            }
            return;
        }
        let (anchor, delta) = self.layout.anchor(self.scroll.read(cx));
        let anchors = [Some(anchor), Some(anchor + 1), anchor.checked_sub(1)]
            .map(|i| i.and_then(|i| self.rows.get(i)).map(|r| r.id));
        let mut previous_len = self.rows.len();
        let incoming = page.rows.len();
        let trim = (previous_len + incoming).saturating_sub(self.paging.capacity);
        self.paging.revision = Some(page.revision);
        match request {
            Load::After(_) => {
                if trim > 0 {
                    // A thumb drag may have returned to the other edge while
                    // this request ran. Never discard the active viewport.
                    if movement.is_none() && (anchor < trim || !matches!(self.page, Page::History))
                    {
                        return;
                    }
                    self.rows.drain(..trim);
                    previous_len -= trim;
                    self.paging.newer = true;
                    self.layout.reindex();
                    self.layout.restore(anchor.saturating_sub(trim), delta);
                }
                self.paging.older = page.older;
                self.rows.append(&mut page.rows);
            }
            Load::Before(_) => {
                if trim > 0 {
                    if movement.is_none()
                        && (anchor + self.paging.capacity / 3 >= previous_len - trim
                            || !matches!(self.page, Page::History))
                    {
                        return;
                    }
                    self.rows.truncate(previous_len - trim);
                    self.paging.older = true;
                }
                self.paging.newer = page.newer;
                page.rows.append(&mut self.rows);
                self.rows = page.rows;
                self.layout.reindex();
                self.layout.restore(anchor + incoming, delta);
            }
            _ => {
                self.paging.newer = page.newer;
                self.paging.older = page.older;
                self.rows = page.rows;
                self.layout.invalidate();
                self.paging.outside = page.outside;
                self.marks.retain(|(id, _)| !page.missing.contains(id));
                self.hover.cancel(cx);
                if first {
                    self.selected = self.rows.first().map(|r| r.id);
                    ScrollContainer::cancel(w, cx);
                    self.scroll.read(cx).set_offset(point(px(0.), px(0.)));
                } else {
                    if !self.rows.iter().any(|r| Some(r.id) == self.selected) {
                        // A removal must never paste a neighbour on the next Enter.
                        self.selected = None;
                    }
                    // A deleted top row may shift the viewport to its neighbour,
                    // but must not transfer the keyboard selection to it.
                    if anchor == 0 && delta == px(0.) && matches!(request, Load::Head) {
                        self.scroll.read(cx).set_offset(point(px(0.), px(0.)));
                    } else if let Some((offset, i)) =
                        anchors.into_iter().enumerate().find_map(|(offset, id)| {
                            self.rows
                                .iter()
                                .position(|r| Some(r.id) == id)
                                .map(|i| (offset, i))
                        })
                    {
                        self.layout
                            .restore(i, if offset == 0 { delta } else { px(0.) });
                    } else if let Some(i) =
                        self.rows.iter().position(|r| Some(r.id) == self.selected)
                    {
                        self.layout.reveal(i);
                    }
                }
            }
        }
        if trim > 0 && !self.rows.iter().any(|r| Some(r.id) == self.selected) {
            self.selected = None;
        }
        if movement.is_some() && incoming > 0 {
            let index = match request {
                Load::After(_) => previous_len,
                Load::Before(_) | Load::Tail => incoming - 1,
                _ => 0,
            };
            self.select_index(index, w, cx);
        }
    }
}
