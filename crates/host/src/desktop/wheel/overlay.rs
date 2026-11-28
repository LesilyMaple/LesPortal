mod labels;
mod raster;

use super::geometry::Geometry;
use lesportal_ui::{
    Appearance, LayeredBitmap, MaterialStatus, WheelBackdrop, frosted_tint, gaussian_edge_tint, zh,
};
use std::{
    cell::{Cell, RefCell},
    ptr::{null, null_mut},
    rc::Rc,
};
use windows_sys::{
    Win32::{
        Foundation::*, Graphics::Dwm::DwmFlush, System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    w,
};

const MATERIAL_TIMER: usize = 1;
const RESET_MATERIAL: u32 = WM_APP + 75;
const RESUME_PREWARM: u32 = WM_APP + 76;

fn argb(color: gpui_kit::Hsla) -> u32 {
    let c = color.to_rgb();
    u32::from_be_bytes([c.a, c.r, c.g, c.b].map(|v| (v * 255.).round() as u8))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Colors {
    bg: u32,
    fg: u32,
    border: u32,
    muted: u32,
    active: u32,
    active_fg: u32,
    dark: bool,
}
impl Colors {
    pub fn from_theme(t: &gpui_kit::component::Theme) -> Self {
        Self {
            bg: argb(t.background.alpha(1.0)),
            fg: argb(t.foreground),
            border: argb(t.border),
            muted: argb(t.muted_foreground),
            active: argb(t.primary),
            active_fg: argb(t.primary_foreground),
            dark: t.mode.is_dark(),
        }
    }
}

#[derive(Clone)]
pub(super) struct Frame {
    pub gesture_id: usize,
    pub geometry: Geometry,
    pub labels: [String; 24],
    pub source: String,
    pub selected: Option<u8>,
    pub colors: Colors,
    pub appearance: Appearance,
}

impl Frame {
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
struct Surface {
    // With a frame but no background the first frame is still being prepared, hidden.
    frame: Option<Rc<Frame>>,
    background: Option<Background>,
    selection_pending: bool,
    warm: Option<Material>,
    warm_pending: bool,
}

struct Buffers {
    image: LayeredBitmap,
    text_mask: LayeredBitmap,
}

thread_local! {
    static SURFACE: RefCell<Surface> = RefCell::default();
    static BACKDROP: RefCell<WheelBackdrop> = RefCell::default();
    static BUFFERS: Cell<Option<Buffers>> = const { Cell::new(None) };
}

pub(super) fn create() -> Result<HWND, String> {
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

pub(super) fn show(hwnd: HWND, frame: Frame) -> Result<bool, String> {
    if !super::opening_current(frame.gesture_id) {
        return Ok(false);
    }
    if let Some(previous) = SURFACE.with_borrow(|s| s.frame.as_ref().map(|f| f.gesture_id))
        && previous != frame.gesture_id
    {
        hide_gesture(hwnd, previous);
    }
    let frame = Rc::new(frame);
    SURFACE.with_borrow_mut(|s| {
        s.frame = Some(frame.clone());
        s.background = None;
        s.selection_pending = false;
    });
    open_when_ready(hwnd, &frame)
}

fn open_when_ready(hwnd: HWND, frame: &Frame) -> Result<bool, String> {
    if !super::opening_current(frame.gesture_id) {
        hide_gesture(hwnd, frame.gesture_id);
        return Ok(false);
    }
    let (status, pending) = update_material(hwnd, frame.material());
    if pending {
        // This includes changing a previously committed Gaussian to the new requested sigma.
        return Ok(false);
    }
    let mut background = Background::for_frame(frame, status);
    present(hwnd, frame, background)?;
    if !super::can_present(frame.gesture_id)? {
        hide_gesture(hwnd, frame.gesture_id);
        return Ok(false);
    }
    // Both HWNDs are hidden, at their final size, with the foreground bitmap uploaded.
    if !BACKDROP.with_borrow_mut(|backdrop| backdrop.show_with_foreground(hwnd)) {
        background = Background::for_frame(frame, MaterialStatus::FallbackSolid);
        present(hwnd, frame, background)?;
        if !super::opening_current(frame.gesture_id) {
            hide_gesture(hwnd, frame.gesture_id);
            return Ok(false);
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
    SURFACE.with_borrow_mut(|s| s.background = Some(background));
    confirm_visible(hwnd)?;
    Ok(true)
}

pub(super) fn prewarm(hwnd: HWND, geometry: Geometry, appearance: Appearance, colors: Colors) {
    SURFACE.with_borrow_mut(|s| {
        s.warm = Some(Material {
            geometry,
            appearance,
            dark: colors.dark,
        });
        s.warm_pending = true;
    });
    warm_if_idle(hwnd);
}

fn warm_if_idle(hwnd: HWND) {
    let request = SURFACE.with_borrow(|s| {
        if s.frame.is_none() && s.warm_pending {
            s.warm
        } else {
            None
        }
    });
    if let Some(request) = request {
        let (_, pending) = update_material(hwnd, request);
        SURFACE.with_borrow_mut(|s| s.warm_pending = pending);
    }
}

pub(super) fn set_source(hwnd: HWND, source: String, labels: [String; 24]) -> Result<(), String> {
    let (frame, background) = SURFACE
        .with_borrow_mut(|s| {
            s.selection_pending = false;
            let frame = s.frame.as_mut()?;
            let f = Rc::make_mut(frame);
            f.labels = labels;
            f.source = source;
            f.selected = None;
            Some((frame.clone(), s.background?))
        })
        .ok_or(zh!("wheel.runtime.paint"))?;
    present(hwnd, &frame, background)?;
    confirm_visible(hwnd)
}

fn confirm_visible(hwnd: HWND) -> Result<(), String> {
    if unsafe { IsWindowVisible(hwnd) == 0 || DwmFlush() < 0 } {
        return Err(zh!("wheel.runtime.paint").into());
    }
    Ok(())
}

// The input hook only updates the selection and queues one paint for the latest position.
pub(super) fn select(selected: Option<u8>) -> bool {
    SURFACE.with_borrow_mut(|s| {
        let Some(f) = &mut s.frame else { return false };
        if f.selected == selected {
            return false;
        }
        Rc::make_mut(f).selected = selected;
        !std::mem::replace(&mut s.selection_pending, true)
    })
}

pub(super) fn repaint_selection(hwnd: HWND) -> Result<(), String> {
    let frame = SURFACE.with_borrow_mut(|s| {
        if std::mem::take(&mut s.selection_pending) {
            s.frame.clone().zip(s.background)
        } else {
            None
        }
    });
    if let Some((frame, background)) = frame {
        present(hwnd, &frame, background)?;
    }
    Ok(())
}

pub(super) fn hide_current(hwnd: HWND) {
    if let Some(id) = SURFACE.with_borrow(|s| s.frame.as_ref().map(|f| f.gesture_id)) {
        hide_gesture(hwnd, id);
    }
}

pub(super) fn hide_gesture(hwnd: HWND, id: usize) {
    if SURFACE.with_borrow(|s| s.frame.as_ref().is_none_or(|frame| frame.gesture_id != id)) {
        return;
    }
    let resume = SURFACE.with_borrow_mut(|s| {
        s.frame = None;
        s.background = None;
        s.selection_pending = false;
        s.warm_pending
    });
    unsafe { KillTimer(hwnd, MATERIAL_TIMER) };
    BACKDROP.with_borrow_mut(WheelBackdrop::hide);
    unsafe { ShowWindow(hwnd, SW_HIDE) };
    if resume {
        unsafe { PostMessageW(hwnd, RESUME_PREWARM, 0, 0) };
    }
}

fn update_material(hwnd: HWND, material: Material) -> (MaterialStatus, bool) {
    let g = material.geometry;
    let (status, pending) = BACKDROP.with_borrow_mut(|backdrop| {
        backdrop.update(
            hwnd,
            origin(g),
            g.radius,
            g.dpi,
            material.appearance,
            material.dark,
        )
    });
    // Drive compositor setup from the window message loop, even with a stationary pointer.
    // Each tick checks the commit once; pointer hooks stay free to select or cancel.
    if pending {
        if unsafe { SetTimer(hwnd, MATERIAL_TIMER, 16, None) } == 0 {
            drop(BACKDROP.take());
            return (MaterialStatus::FallbackSolid, false);
        }
    } else {
        unsafe { KillTimer(hwnd, MATERIAL_TIMER) };
    }
    (status, pending)
}

fn refresh_material(hwnd: HWND) {
    let (frame, opening) = SURFACE.with_borrow(|s| (s.frame.clone(), s.background.is_none()));
    let Some(frame) = frame else {
        warm_if_idle(hwnd);
        return;
    };
    if opening {
        match open_when_ready(hwnd, &frame) {
            Ok(false) => {}
            result => {
                super::finish_open(frame.gesture_id, hwnd, frame.geometry, result.map(|_| ()))
            }
        }
        return;
    }
    let (status, _) = update_material(hwnd, frame.material());
    let background = Background::for_frame(&frame, status);
    // Native calls during setup can dispatch input. Paint the latest selection and
    // only while this foreground still belongs to the original gesture.
    let repaint = SURFACE.with_borrow_mut(|surface| {
        let current = surface.frame.as_ref()?;
        if current.gesture_id == frame.gesture_id
            && surface.background.replace(background) != Some(background)
        {
            Some(current.clone())
        } else {
            None
        }
    });
    if let Some(current) = repaint
        && let Err(reason) = present(hwnd, &current, background)
    {
        super::cancel_paint(current.gesture_id, hwnd, reason);
    }
}

fn present(hwnd: HWND, f: &Frame, background: Background) -> Result<(), String> {
    let g = f.geometry;
    let side = 2 * g.radius + 1;
    let mut buffers = match BUFFERS.take() {
        Some(buffers) if buffers.image.side() == side => buffers,
        _ => Buffers {
            image: LayeredBitmap::new(side).map_err(|_| zh!("wheel.runtime.paint"))?,
            text_mask: LayeredBitmap::new(side).map_err(|_| zh!("wheel.runtime.paint"))?,
        },
    };
    let pixels = buffers.image.pixels_mut();
    raster::paint(pixels, f, background);
    if !labels::paint(pixels, &mut buffers.text_mask, f) {
        return Err(zh!("wheel.runtime.paint").into());
    }
    let result = buffers.image.upload(hwnd, origin(g));
    BUFFERS.set(Some(buffers));
    result.map_err(|_| zh!("wheel.runtime.paint").into())
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER if w == MATERIAL_TIMER => {
            refresh_material(hwnd);
            0
        }
        WM_DWMCOMPOSITIONCHANGED | WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            // Native operations may synchronously send messages while the backdrop is borrowed.
            unsafe { PostMessageW(hwnd, RESET_MATERIAL, 0, 0) };
            unsafe { DefWindowProcW(hwnd, msg, w, l) }
        }
        RESET_MATERIAL => {
            drop(BACKDROP.take());
            SURFACE.with_borrow_mut(|s| s.warm_pending = s.warm.is_some());
            refresh_material(hwnd);
            0
        }
        RESUME_PREWARM => {
            warm_if_idle(hwnd);
            0
        }
        WM_NCDESTROY => {
            drop(BACKDROP.take());
            unsafe { DefWindowProcW(hwnd, msg, w, l) }
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}
