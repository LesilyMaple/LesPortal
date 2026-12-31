//! Prepared foreground pixels owned exclusively by the wheel's rendering thread.
use super::{Background, Colors, Frame, labels, raster};
use lesportal_ui::{LayeredBitmap, zh};
use std::{mem::size_of_val, ops::Range};

const BUDGET: usize = 64 * 1024 * 1024;
const SLOTS: usize = 24;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Spec {
    radius: i32,
    dpi: u32,
    colors: Colors,
    background: Background,
}

impl Spec {
    fn new(f: &Frame, background: Background) -> Self {
        Self {
            radius: f.geometry.radius,
            dpi: f.geometry.dpi,
            colors: f.colors,
            background,
        }
    }
}

// Store the actual premultiplied replacement pixels, including transparent pixels.
// Re-blending glyphs over a different selection can change their antialiased edges.
#[derive(Default)]
struct Patch {
    runs: Box<[Range<u32>]>,
    values: Box<[u32]>,
}

impl Patch {
    fn between(before: &[u32], after: &[u32]) -> Self {
        let mut runs = Vec::new();
        let mut values = Vec::new();
        let mut i = 0;
        while i < after.len() {
            if before[i] == after[i] {
                i += 1;
                continue;
            }
            let start = i;
            i += 1;
            while i < after.len() && before[i] != after[i] {
                i += 1;
            }
            // LayeredBitmap already bounds the entire byte size to a DWORD.
            runs.push(start as u32..i as u32);
            values.extend_from_slice(&after[start..i]);
        }
        Self {
            runs: runs.into_boxed_slice(),
            values: values.into_boxed_slice(),
        }
    }

    fn apply(&self, pixels: &mut [u32]) {
        let mut values = &self.values[..];
        for run in &self.runs {
            let dest = &mut pixels[run.start as usize..run.end as usize];
            let (head, rest) = values.split_at(dest.len());
            dest.copy_from_slice(head);
            values = rest;
        }
    }

    fn bytes(&self) -> usize {
        size_of_val(&*self.runs) + size_of_val(&*self.values)
    }
}

fn state(f: &Frame) -> usize {
    f.hover.slot.map_or(0, |slot| usize::from(slot) + 1)
}

// The eight extensions share one center tint. Their artwork stays slot-specific
// and the directional arc is drawn after copying the cached pixels.
fn highlight_index(f: &Frame) -> Option<usize> {
    let (sector, bound) = f.selected_sector()?;
    Some(usize::from(sector.min(16)) * 2 + usize::from(bound))
}

struct Board {
    generation: u64,
    source: Box<str>,
    common: Patch,
    states: [Option<Patch>; SLOTS + 1],
    bytes: usize,
    last_copy: u64,
}

impl Board {
    fn matches(&self, f: &Frame) -> bool {
        self.generation == f.generation && self.source.as_ref() == f.source_id.as_str()
    }
}

struct Plate {
    spec: Spec,
    neutral: Box<[u32]>,
    sectors: [Option<Patch>; 17 * 2],
    boards: Vec<Board>,
}

impl Plate {
    fn new(f: &Frame, spec: Spec, len: usize) -> Self {
        let mut neutral = vec![0; len].into_boxed_slice();
        let mut frame = f.clone();
        frame.hover = Default::default();
        raster::paint(&mut neutral, &frame, spec.background);
        Self {
            spec,
            neutral,
            sectors: std::array::from_fn(|_| None),
            boards: Vec::new(),
        }
    }

    fn prepare(&mut self, f: &Frame, mask: &mut LayeredBitmap) -> Result<(), String> {
        let mut painted = self.neutral.to_vec();
        let highlight = if let Some(index) = highlight_index(f) {
            let entry = &mut self.sectors[index];
            Some(match entry {
                Some(patch) => {
                    patch.apply(&mut painted);
                    patch
                }
                None => {
                    raster::paint(&mut painted, f, self.spec.background);
                    entry.insert(Patch::between(&self.neutral, &painted))
                }
            })
        } else {
            None
        };
        if !labels::paint(&mut painted, mask, f) {
            return Err(zh!("wheel.runtime.paint").into());
        }
        // labels::paint has flushed GDI. Reuse its now disposable mask for the
        // exact reference image that copy() would reconstruct for this state.
        let reference = mask.pixels_mut();
        reference.copy_from_slice(&self.neutral);
        if let Some(highlight) = highlight {
            highlight.apply(reference);
        }
        if let Some(board) = self.boards.iter_mut().find(|b| b.matches(f)) {
            board.common.apply(reference);
            let delta = Patch::between(reference, &painted);
            board.bytes += delta.bytes();
            board.states[state(f)] = Some(delta);
        } else {
            // The first requested frame (usually neutral) supplies the common
            // artwork. Other states only retain their differences from it.
            let common = Patch::between(reference, &painted);
            let mut board = Board {
                generation: f.generation,
                source: f.source_id.as_str().into(),
                bytes: common.bytes() + f.source_id.len(),
                common,
                states: Default::default(),
                last_copy: 0,
            };
            board.states[state(f)] = Some(Patch::default());
            self.boards.push(board);
        }
        Ok(())
    }

    fn bytes(&self) -> usize {
        size_of_val(&*self.neutral)
            + self
                .sectors
                .iter()
                .flatten()
                .map(Patch::bytes)
                .sum::<usize>()
            + self.boards.capacity() * size_of::<Board>()
            + self.boards.iter().map(|b| b.bytes).sum::<usize>()
    }
}

#[derive(Default)]
pub(super) struct Cache {
    plates: Vec<Plate>,
    last_copy: u64,
}

impl Cache {
    pub(super) fn retain_sources(&mut self, inputs: &super::super::Inputs) {
        for plate in &mut self.plates {
            plate.boards.retain(|b| {
                inputs
                    .sources
                    .get(b.source.as_ref())
                    .is_some_and(|s| s.generation == b.generation)
            });
            plate.boards.shrink_to_fit();
        }
    }

    pub(super) fn contains(&self, f: &Frame, bg: Background) -> bool {
        let spec = Spec::new(f, bg);
        self.plates
            .iter()
            .find(|p| p.spec == spec)
            .and_then(|p| p.boards.iter().find(|b| b.matches(f)))
            .is_some_and(|b| b.states.get(state(f)).is_some_and(Option::is_some))
    }

    pub(super) fn prepare(
        &mut self,
        f: &Frame,
        bg: Background,
        mask: &mut LayeredBitmap,
    ) -> Result<(), String> {
        if self.contains(f, bg) {
            return Ok(());
        }
        let spec = Spec::new(f, bg);
        if state(f) > SLOTS || mask.side() != 2 * spec.radius + 1 {
            return Err(zh!("wheel.runtime.paint").into());
        }
        let plate = match self.plates.iter_mut().find(|p| p.spec == spec) {
            Some(plate) => plate,
            None => {
                let side = mask.side() as usize;
                self.plates.push(Plate::new(f, spec, side * side));
                self.plates.last_mut().unwrap()
            }
        };
        let result = plate.prepare(f, mask);
        self.trim(f, spec);
        result
    }

    pub(super) fn copy(&mut self, f: &Frame, bg: Background, pixels: &mut [u32]) -> bool {
        let spec = Spec::new(f, bg);
        let Some(plate) = self.plates.iter_mut().find(|p| p.spec == spec) else {
            return false;
        };
        let Some(board) = plate.boards.iter_mut().find(|b| b.matches(f)) else {
            return false;
        };
        let Some(Some(delta)) = board.states.get(state(f)) else {
            return false;
        };
        if pixels.len() != plate.neutral.len() {
            return false;
        }
        pixels.copy_from_slice(&plate.neutral);
        if let Some(index) = highlight_index(f) {
            plate.sectors[index].as_ref().unwrap().apply(pixels);
        }
        board.common.apply(pixels);
        delta.apply(pixels);
        if f.gesture_id != 0 {
            self.last_copy += 1;
            board.last_copy = self.last_copy;
        }
        true
    }

    // Only real use advances recency. Idle prepainting must never evict the
    // current board or the frame a caller has just requested for presentation.
    fn trim(&mut self, f: &Frame, spec: Spec) {
        while self.plates.iter().map(Plate::bytes).sum::<usize>() > BUDGET {
            if let Some(i) = self.plates.iter().position(|p| p.boards.is_empty()) {
                self.plates.swap_remove(i);
                continue;
            }
            let mut victim = None;
            for (i, plate) in self.plates.iter().enumerate() {
                for (j, board) in plate.boards.iter().enumerate() {
                    if (plate.spec == spec && board.matches(f))
                        || (board.last_copy != 0 && board.last_copy == self.last_copy)
                    {
                        continue;
                    }
                    let rank = (board.source.is_empty(), board.last_copy, i, j);
                    if victim.is_none_or(|old| rank < old) {
                        victim = Some(rank);
                    }
                }
            }
            let Some((_, _, i, j)) = victim else { break };
            self.plates[i].boards.swap_remove(j);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Geometry, SlotFace, SlotIcon};
    use super::*;
    use crate::{desktop::wheel::geometry::Point, wheel_icons::NativeIcon};
    use std::sync::Arc;

    #[test]
    fn cached_pixels_match_direct_paint_for_every_selection() {
        let geometry = Geometry::place(Point(650, 450), [0, 0, 1440, 900], 120).unwrap();
        let side = 2 * geometry.radius + 1;
        let mut cache = Cache::default();
        let mut mask = LayeredBitmap::new(side).unwrap();
        let mut expected = vec![0; (side * side) as usize];
        let mut actual = expected.clone();
        let bg = Background {
            interior: 0,
            fringe: 0x80334455,
        };
        let mut frame = Frame {
            gesture_id: 1,
            generation: 1,
            source_id: String::new(),
            sample: None,
            geometry,
            hover: Default::default(),
            appearance: Default::default(),
            colors: Colors {
                bg: 0xff000000,
                fg: 0xff334455,
                border: 0x80778899,
                active: 0x332266cc,
                empty: 0x0f000000,
                marker: 0xff2266cc,
                dark: false,
            },
            faces: Arc::new(std::array::from_fn(|i| {
                (i % 2 == 0).then(|| SlotFace {
                    title: format!("测试位置 {i}"),
                    icon: Some(SlotIcon {
                        image: Arc::new(NativeIcon {
                            pixels: image::RgbaImage::from_pixel(
                                8,
                                8,
                                image::Rgba([20, 60, 80, 130]),
                            ),
                            template: i % 4 == 0,
                        }),
                        appearance: Default::default(),
                    }),
                })
            })),
        };
        // A gesture can outrun warmup and create the board in a selected state.
        for initial in [None, Some(19)] {
            frame.generation += 1;
            frame.hover.slot = initial;
            assert!(!cache.contains(&frame, bg));
            cache.prepare(&frame, bg, &mut mask).unwrap();
            for selected in std::iter::once(None).chain((0..24).map(Some)) {
                frame.hover.slot = selected;
                cache.prepare(&frame, bg, &mut mask).unwrap();
                assert!(cache.copy(&frame, bg, &mut actual));
                raster::paint(&mut expected, &frame, bg);
                assert!(labels::paint(&mut expected, &mut mask, &frame));
                assert!(
                    actual == expected,
                    "initial={initial:?} selected={selected:?}"
                );
            }
        }
        frame.source_id = ":desktop".into();
        assert!(!cache.contains(&frame, bg));
        frame.source_id.clear();
        frame.geometry.dpi = 144;
        assert!(!cache.contains(&frame, bg));
    }
}
