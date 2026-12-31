//! Only the rendering loop's idle branch advances these jobs, one state at a time.
use super::{Background, Canvas, Frame, Geometry, Material};
use crate::desktop::wheel::{Inputs, Source, geometry::Point, target};
use std::{
    collections::VecDeque,
    ptr::{null, null_mut},
    sync::Arc,
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT},
    Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR},
    UI::WindowsAndMessaging::GetPhysicalCursorPos,
};

fn displays(probe: HWND) -> Vec<Geometry> {
    unsafe extern "system" fn add(_: HMONITOR, _: HDC, rect: *mut RECT, data: LPARAM) -> i32 {
        let points = unsafe { &mut *(data as *mut Vec<Point>) };
        if let Some(r) = unsafe { rect.as_ref() } {
            points.push(Point(r.left.midpoint(r.right), r.top.midpoint(r.bottom)));
        }
        1
    }

    let mut points = Vec::new();
    let mut pointer = POINT::default();
    unsafe {
        if GetPhysicalCursorPos(&mut pointer) != 0 {
            points.push(Point(pointer.x, pointer.y));
        }
        EnumDisplayMonitors(null_mut(), null(), Some(add), (&raw mut points) as isize);
    }
    let mut specs: Vec<Geometry> = Vec::new();
    for point in points {
        if let Some((g, _)) = target::screen(point, None, probe)
            && !specs.iter().any(|s| s.radius == g.radius && s.dpi == g.dpi)
        {
            specs.push(g);
        }
    }
    specs
}

struct Job {
    geometry: Geometry,
    source: Arc<Source>,
    selected: Option<u8>,
}

#[derive(Default)]
pub(super) struct Warmup {
    inputs: Option<Arc<Inputs>>,
    rebuild: bool,
    waiting: bool,
    jobs: VecDeque<Job>,
}

impl Canvas {
    pub fn schedule(&mut self, inputs: Arc<Inputs>) {
        self.warm.inputs = Some(inputs);
        self.reset_jobs();
    }

    pub(super) fn reset_jobs(&mut self) {
        self.warm.rebuild = self.warm.inputs.is_some();
        self.resume();
    }

    pub fn resume(&mut self) {
        self.warm.waiting = false;
    }

    pub fn has_work(&self) -> bool {
        self.warm.rebuild || (!self.warm.waiting && !self.warm.jobs.is_empty())
    }

    fn rebuild(&mut self, inputs: &Inputs) {
        let specs = displays(self.probe);
        if specs.is_empty() {
            crate::platform_log::record("wheel_prewarm_displays", None, None);
        }
        self.cache.retain_sources(inputs);
        self.displays
            .retain(|key, _| specs.iter().any(|g| *key == (g.radius, g.dpi)));
        for display in self.displays.values_mut() {
            display.prepared = None;
        }
        self.warm.jobs.clear();
        // All neutral frames first. The global source sorts first and the cursor's
        // display heads the list. Sweep each source exactly once even under eviction.
        for neutral in [true, false] {
            for &geometry in &specs {
                for source in inputs.sources.values() {
                    self.warm.jobs.push_back(Job {
                        geometry,
                        source: source.clone(),
                        selected: if neutral { None } else { Some(0) },
                    });
                }
            }
        }
    }

    pub fn warm_one(&mut self) {
        let Some(inputs) = self.warm.inputs.clone() else {
            return;
        };
        if std::mem::take(&mut self.warm.rebuild) {
            self.rebuild(&inputs);
            return;
        }
        let Some(mut job) = self.warm.jobs.pop_front() else {
            return;
        };
        let mut frame = job.source.frame(&inputs, job.geometry);
        frame.hover.slot = job.selected;
        let Some(bg) = self.prepare_material(&frame) else {
            // Resume on the material timer, or after a gesture that used that timer.
            self.warm.waiting = true;
            self.warm.jobs.push_front(job);
            return;
        };
        if let Err(step) = self.prepare_pixels(&frame, bg) {
            crate::platform_log::record(step, None, None);
            return;
        }
        if let Some(slot @ 0..=22) = job.selected {
            job.selected = Some(slot + 1);
            self.warm.jobs.push_front(job);
        }
    }

    fn prepare_material(&mut self, frame: &Frame) -> Option<Background> {
        let material: Material = frame.material();
        let key = (frame.geometry.radius, frame.geometry.dpi);
        if let Some(bg) = self.displays.get(&key).and_then(|d| d.prepared) {
            return Some(bg);
        }
        let (status, pending) = self.update_material(material);
        if pending {
            return None;
        }
        let bg = Background::for_frame(frame, status);
        self.displays.get_mut(&key).unwrap().prepared = Some(bg);
        Some(bg)
    }

    fn prepare_pixels(&mut self, frame: &Frame, bg: Background) -> Result<(), &'static str> {
        let g = frame.geometry;
        let display = self.displays.entry((g.radius, g.dpi)).or_default();
        let buffers = display
            .buffers(g.radius)
            .map_err(|_| "wheel_prewarm_buffers")?;
        self.cache
            .prepare(frame, bg, &mut buffers.text_mask)
            .map_err(|_| "wheel_prewarm_draw")?;
        // Prime the layered window once per physical size without ever making it visible.
        if !display.uploaded && frame.hover.slot.is_none() {
            let buffers = display.buffers.as_mut().unwrap();
            if !self.cache.copy(frame, bg, buffers.image.pixels_mut()) {
                return Err("wheel_prewarm_copy");
            }
            buffers
                .image
                .upload(self.hwnd, super::origin(g))
                .map_err(|_| "wheel_prewarm_upload")?;
            display.uploaded = true;
        }
        Ok(())
    }
}
