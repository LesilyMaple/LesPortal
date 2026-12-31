mod cache;
mod labels;
mod motion;
mod prewarm;
mod raster;

use super::{
    geometry::{Geometry, Hover},
    renderer::Opening,
    shell::ShellMonitor,
};
use crate::wheel_icons::NativeIcon;
use lesportal_ui::{
    Appearance, LayeredBitmap, MaterialStatus, WheelBackdrop, frosted_tint, gaussian_edge_tint, zh,
};
use std::{
    collections::BTreeMap,
    ptr::{null, null_mut},
    sync::{Arc, atomic::Ordering::Relaxed},
};
use windows_sys::{
    Win32::{
        Foundation::*, Graphics::Dwm::DwmFlush, System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    w,
};

const MATERIAL_TIMER: usize = 1;
const MARKER_TIMER: usize = 2;
const RESET_MATERIAL: u32 = WM_APP + 75;
pub(super) const CLOSE_RELAY: u32 = WM_APP + 76;

fn argb(color: gpui_kit::Hsla) -> u32 {
    let c = color.to_rgb();
    u32::from_be_bytes([c.a, c.r, c.g, c.b].map(|v| (v * 255.).round() as u8))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Colors {
    bg: u32,
    fg: u32,
    border: u32,
    active: u32,
    empty: u32,
    marker: u32,
    dark: bool,
}
impl Colors {
    pub fn from_theme(t: &gpui_kit::component::Theme) -> Self {
        let wheel = lesportal_ui::design::WheelColors::from_theme(t);
        Self {
            bg: argb(wheel.background.color()),
            fg: argb(t.foreground),
            border: argb(t.border),
            active: argb(wheel.active.color()),
            empty: argb(wheel.empty.color()),
            marker: argb(t.primary),
            dark: t.mode.is_dark(),
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct SlotIcon {
    pub image: Arc<NativeIcon>,
    pub appearance: lesportal_ui::IconAppearance,
}

#[derive(Clone, PartialEq)]
pub(super) struct SlotFace {
    pub title: String,
    pub icon: Option<SlotIcon>,
}

#[derive(Clone)]
pub(super) struct Frame {
    pub generation: u64,
    pub source_id: String,
    pub sample: Option<Arc<super::performance::Sample>>,
    pub gesture_id: usize,
    pub geometry: Geometry,
    pub faces: Arc<[Option<SlotFace>; 24]>,
    pub hover: Hover,
    pub colors: Colors,
    pub appearance: Appearance,
}

impl Frame {
    fn selected_sector(&self) -> Option<(u8, bool)> {
        let slot = self.hover.slot?;
        Some((slot, self.faces[usize::from(slot)].is_some()))
    }

    pub fn update_hover(&mut self, hover: Hover) -> bool {
        let previous = std::mem::replace(&mut self.hover, hover);
        // Empty sectors have only a tint. Radial movement there needs no upload.
        previous.slot != hover.slot
            || (previous.progress != hover.progress
                && matches!(self.selected_sector(), Some((_, true))))
    }

    fn material(&self) -> Material {
        Material {
            geometry: self.geometry,
            appearance: self.appearance,
            dark: self.colors.dark,
        }
    }
}

#[derive(Clone, Copy)]
struct Material {
    geometry: Geometry,
    appearance: Appearance,
    dark: bool,
}

fn origin(g: Geometry) -> POINT {
    POINT {
        x: g.center.0 - g.radius,
        y: g.center.1 - g.radius,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Background {
    interior: u32,
    fringe: u32,
}

impl Background {
    fn for_frame(frame: &Frame, status: MaterialStatus) -> Self {
        let dark = frame.colors.dark;
        let color = match status {
            MaterialStatus::Gaussian(_) => {
                return Self {
                    interior: 0,
                    fringe: argb(gaussian_edge_tint(dark)),
                };
            }
            MaterialStatus::Frosted | MaterialStatus::FallbackFrosted => {
                argb(frosted_tint(dark, frame.appearance.frosted_opacity_percent))
            }
            _ => frame.colors.bg,
        };
        Self {
            interior: color,
            fringe: color,
        }
    }
}
#[derive(Default)]
struct Display {
    backdrop: WheelBackdrop,
    buffers: Option<Buffers>,
    prepared: Option<Background>,
    uploaded: bool,
}

impl Display {
    fn buffers(&mut self, radius: i32) -> Result<&mut Buffers, String> {
        if self.buffers.is_none() {
            let side = 2 * radius + 1;
            self.buffers = Some(Buffers {
                image: LayeredBitmap::new(side).map_err(|_| zh!("wheel.runtime.paint"))?,
                text_mask: LayeredBitmap::new(side).map_err(|_| zh!("wheel.runtime.paint"))?,
            });
        }
        Ok(self.buffers.as_mut().unwrap())
    }
}

struct Buffers {
    image: LayeredBitmap,
    text_mask: LayeredBitmap,
}

fn create_window() -> Result<HWND, String> {
    let name = w!("LesPortal.MouseWheel.M4");
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance,
            lpszClassName: name,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            name,
            w!("LesPortal 鼠标轮盘"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        WheelBackdrop::disable_transitions(hwnd);
        Ok(hwnd)
    }
}

enum Reset {
    Material,
    Settings,
}

struct Shown {
    display: (i32, u32),
    background: Background,
    reset: Option<Reset>,
}

pub(super) struct Canvas {
    hwnd: HWND,
    probe: HWND,
    displays: BTreeMap<(i32, u32), Display>,
    cache: cache::Cache,
    marker: motion::MarkerMotion,
    shown: Option<Shown>,
    warm: prewarm::Warmup,
}

impl Canvas {
    pub fn create() -> Result<Self, String> {
        let hwnd = create_window()?;
        let probe = super::dpi_probe();
        if probe.is_null() {
            unsafe {
                DestroyWindow(hwnd);
            }
            return Err(zh!("wheel.runtime.probe").into());
        }
        Ok(Self {
            hwnd,
            probe,
            displays: BTreeMap::new(),
            cache: cache::Cache::default(),
            marker: motion::MarkerMotion::default(),
            shown: None,
            warm: prewarm::Warmup::default(),
        })
    }

    pub(super) fn handle(&self) -> HWND {
        self.hwnd
    }

    pub fn visible(&self) -> bool {
        self.shown.is_some()
    }

    pub fn open(
        &mut self,
        opening: &mut Opening,
        shell: &ShellMonitor,
    ) -> Result<Option<bool>, String> {
        let hwnd = self.hwnd;
        let frame = &mut opening.frame;
        if let Some(s) = &frame.sample
            && !s.pending.load(Relaxed)
        {
            s.mark(&s.render);
        }
        let (status, pending) = self.update_material(frame.material());
        if let Some(s) = &frame.sample {
            if pending {
                s.pending.store(true, Relaxed);
            } else {
                s.mark(&s.material);
            }
        }
        if pending {
            return Ok(None);
        }
        let mut background = Background::for_frame(frame, status);
        frame.hover = opening.pointer.latest();
        self.present(frame, background)?;
        if !opening.pointer.current()
            || !shell.request(opening.tray_point).allowed()
            || !opening.target.valid()
            || opening.target.blacklisted()
        {
            return Ok(Some(false));
        }
        if let Some(s) = &frame.sample {
            s.mark(&s.checked);
        }
        if !opening.pointer.current() {
            return Ok(Some(false));
        }
        // Never reuse a canvas whose activation style could not be restored.
        if !self.set_no_activate(true) {
            return Err(zh!("wheel.runtime.show").into());
        }
        // Both windows are still hidden. Only a matching live request may reveal them.
        if frame.update_hover(opening.pointer.latest()) {
            self.present(frame, background)?;
            if !opening.pointer.current() {
                return Ok(Some(false));
            }
        }
        let key = (frame.geometry.radius, frame.geometry.dpi);
        if !self
            .displays
            .get_mut(&key)
            .unwrap()
            .backdrop
            .show_with_foreground(hwnd)
        {
            background = Background::for_frame(frame, MaterialStatus::FallbackSolid);
            self.present(frame, background)?;
            if !opening.pointer.current() {
                return Ok(Some(false));
            }
            if unsafe {
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                )
            } == 0
            {
                return Err(zh!("wheel.runtime.show").into());
            }
        }
        self.shown = Some(Shown {
            display: key,
            background,
            reset: None,
        });
        if let Some(s) = &frame.sample {
            s.mark(&s.shown);
        }
        confirm_visible(hwnd)?;
        if let Some(s) = &frame.sample {
            s.mark(&s.flushed);
        }
        frame.sample = None;
        Ok(Some(opening.pointer.current()))
    }

    pub fn switch(&mut self, frame: &Frame) -> Result<(), String> {
        self.marker.reset(self.hwnd);
        self.repaint(frame)?;
        confirm_visible(self.hwnd)
    }

    pub fn repaint(&mut self, frame: &Frame) -> Result<(), String> {
        let shown = self.shown.as_ref().ok_or(zh!("wheel.runtime.paint"))?;
        self.present(frame, shown.background)
    }

    // Dragging never enables activation. The hook checks the actual hit before
    // releasing a native UP, even if a style update failed or ran late.
    pub fn accept_release(&self, enabled: bool) {
        unsafe {
            let style = GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32;
            if enabled == (style & WS_EX_TRANSPARENT != 0) {
                SetWindowLongW(self.hwnd, GWL_EXSTYLE, (style ^ WS_EX_TRANSPARENT) as i32);
            }
        }
    }

    // Changing the activation style must not itself activate, move or raise the
    // canvas. Keep WM_MOUSEACTIVATE disabled even during the explicit claim.
    pub(super) fn set_no_activate(&self, enabled: bool) -> bool {
        unsafe {
            let style = GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32;
            if style == 0 || (!enabled && style & WS_EX_TRANSPARENT == 0) {
                return false;
            }
            if (style & WS_EX_NOACTIVATE != 0) == enabled {
                return true;
            }
            let updated = style ^ WS_EX_NOACTIVATE;
            SetWindowLongW(self.hwnd, GWL_EXSTYLE, updated as i32) != 0
                && SetWindowPos(
                    self.hwnd,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                ) != 0
                && GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32 == updated
        }
    }

    pub fn hide(&mut self) {
        self.accept_release(false);
        unsafe { SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0) };
        self.marker.reset(self.hwnd);
        let shown = self.shown.take();
        if let Some(display) = shown
            .as_ref()
            .and_then(|s| self.displays.get_mut(&s.display))
        {
            display.backdrop.hide_with_foreground(self.hwnd);
        } else {
            // A cancelled opening may still be preparing a hidden disk.
            unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        }
        if let Some(reset) = shown.and_then(|s| s.reset) {
            self.reset_material(reset);
            return;
        }
        unsafe { KillTimer(self.hwnd, MATERIAL_TIMER) };
        for d in self.displays.values_mut() {
            d.backdrop.hide();
        }
        self.resume();
    }

    fn reset_material(&mut self, reset: Reset) {
        // Discard any wakeup for a previous prewarm job. The next pending
        // material will arm its own timer.
        unsafe { KillTimer(self.hwnd, MATERIAL_TIMER) };
        self.displays.clear();
        if matches!(reset, Reset::Settings) {
            self.cache = cache::Cache::default();
        }
        self.reset_jobs();
    }

    fn update_material(&mut self, material: Material) -> (MaterialStatus, bool) {
        let g = material.geometry;
        let display = self.displays.entry((g.radius, g.dpi)).or_default();
        let (status, pending) = display.backdrop.update(
            self.hwnd,
            origin(g),
            g.radius,
            g.dpi,
            material.appearance,
            material.dark,
        );
        if pending {
            if unsafe { SetTimer(self.hwnd, MATERIAL_TIMER, 16, None) } == 0 {
                display.backdrop = WheelBackdrop::default();
                return (MaterialStatus::FallbackSolid, false);
            }
        } else {
            unsafe { KillTimer(self.hwnd, MATERIAL_TIMER) };
        }
        (status, pending)
    }

    pub fn marker_message(&self, msg: &MSG) -> bool {
        msg.hwnd == self.hwnd
            && msg.message == WM_TIMER
            && msg.wParam == MARKER_TIMER
            && self.marker.running()
    }

    pub fn refresh_message(&mut self, msg: &MSG) -> bool {
        if msg.hwnd != self.hwnd {
            return false;
        }
        match msg.message {
            WM_TIMER if msg.wParam == MATERIAL_TIMER => true,
            RESET_MATERIAL => {
                let reset = if msg.wParam == WM_SETTINGCHANGE as usize {
                    self.marker.update_preference();
                    Reset::Settings
                } else {
                    Reset::Material
                };
                // Preserve the displayed disk and its matching foreground
                // throughout this gesture. Rebuild only while hidden.
                if let Some(shown) = &mut self.shown {
                    if !matches!(shown.reset, Some(Reset::Settings)) {
                        shown.reset = Some(reset);
                    }
                } else {
                    self.reset_material(reset);
                }
                true
            }
            _ => false,
        }
    }

    fn present(&mut self, f: &Frame, background: Background) -> Result<(), String> {
        // A final hidden refresh must not overwrite cold buffer/cache measurements.
        let sample = f
            .sample
            .as_deref()
            .filter(|s| s.uploaded.load(Relaxed) == 0);
        let g = f.geometry;
        let display = self.displays.entry((g.radius, g.dpi)).or_default();
        if let Some(s) = sample {
            s.reused.store(display.buffers.is_some(), Relaxed);
            s.cached.store(self.cache.contains(f, background), Relaxed);
        }
        let buffers = display.buffers(g.radius)?;
        self.cache.prepare(f, background, &mut buffers.text_mask)?;
        if !self.cache.copy(f, background, buffers.image.pixels_mut()) {
            return Err(zh!("wheel.runtime.paint").into());
        }
        if let Some((slot, progress)) = self.marker.sample(self.hwnd, f) {
            raster::paint_marker(buffers.image.pixels_mut(), f, slot, progress);
        }
        if let Some(s) = sample {
            s.mark(&s.drawn);
        }
        let result = buffers.image.upload(self.hwnd, origin(g));
        if let Some(s) = sample {
            s.mark(&s.uploaded);
        }
        display.uploaded |= result.is_ok();
        result.map_err(|error| {
            crate::platform_log::record("wheel_bitmap_upload", None, Some(error.code().0));
            zh!("wheel.runtime.paint").into()
        })
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        if self.visible() {
            self.hide();
        }
        self.displays.clear();
        unsafe {
            DestroyWindow(self.probe);
            DestroyWindow(self.hwnd);
        }
    }
}

fn confirm_visible(hwnd: HWND) -> Result<(), String> {
    if unsafe { IsWindowVisible(hwnd) == 0 || DwmFlush() < 0 } {
        return Err(zh!("wheel.runtime.paint").into());
    }
    Ok(())
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_DWMCOMPOSITIONCHANGED | WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            // Defer until the outer loop. Native calls may send these messages synchronously.
            unsafe { PostMessageW(hwnd, RESET_MATERIAL, msg as usize, 0) };
            unsafe { DefWindowProcW(hwnd, msg, w, l) }
        }
        // Alt+F4 during the relay cancels only this gesture. The renderer
        // owns the reusable HWND and destroys it on thread shutdown.
        WM_CLOSE => {
            let id = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as usize;
            if id != 0 {
                unsafe { PostMessageW(hwnd, CLOSE_RELAY, id, 0) };
            }
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_NCHITTEST
            if unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 } & WS_EX_TRANSPARENT == 0 =>
        {
            HTCLIENT as LRESULT
        }
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        WM_RBUTTONUP | WM_CONTEXTMENU => 0,
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}
