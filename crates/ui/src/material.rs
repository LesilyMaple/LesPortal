//! Native desktop material behind the GPUI content HWND. Each renderer owns its own target.
mod accent;
mod corners;
mod effect;
mod frame;
mod scene;
mod wheel;
pub use frame::CapturePopupMask;
pub(crate) use frame::{arm_header_drag, extend_client_frame};
pub(crate) use scene::edge_tint;
pub use wheel::{WheelBackdrop, wheel_backdrop_inset};

use crate::{MaterialPreference, MaterialStatus};
use gpui_kit::{Hsla, Rgba, Window, WindowBackgroundAppearance as Background};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    mem::size_of,
    ptr::{null, null_mut},
    rc::Rc,
    sync::OnceLock,
    time::{Duration, Instant},
};
use windows::{
    System::{DispatcherQueue, DispatcherQueueController},
    UI::Composition::Compositor,
    Win32::System::WinRT::{
        CreateDispatcherQueueController, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT,
        DispatcherQueueOptions,
    },
    core::{Error, Result},
};
use windows_sys::{
    Wdk::System::SystemServices::RtlGetVersion,
    Win32::{
        Foundation::{
            ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT,
            SetLastError, WPARAM,
        },
        Graphics::{
            Dwm::{
                DWMWA_CLOAKED, DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_USE_HOSTBACKDROPBRUSH,
                DwmGetWindowAttribute, DwmSetWindowAttribute,
            },
            Gdi::{
                ClientToScreen, GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST,
                MONITORINFO, MonitorFromWindow, ValidateRect,
            },
        },
        System::{
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            SystemInformation::OSVERSIONINFOW,
        },
        UI::{
            HiDpi::GetDpiForWindow,
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
};

const CLASS: *const u16 = windows_sys::w!("LesPortal.Material.Pane");
const SUBCLASS: usize = 0x4c50_4d54;
const COMPOSITOR_TIMEOUT: Duration = Duration::from_secs(3);
// Standard COM pending result; windows-rs exposes its named constant only with Urlmon enabled.
const E_PENDING: windows::core::HRESULT = windows::core::HRESULT(0x8000_000Au32 as i32);

thread_local! {
    static QUEUE: RefCell<Option<DispatcherQueueController>> = const { RefCell::new(None) };
    // The last HWND can disappear while a commit is in flight. Keep an owner
    // on the dispatcher thread, independently of all per-window targets.
    static COMPOSITOR: RefCell<Option<Compositor>> = const { RefCell::new(None) };
    static WINDOWS: RefCell<HashMap<usize, Rc<Binding>>> = RefCell::new(HashMap::new());
    // Native window callbacks cannot borrow the GPUI context. The shared appearance
    // watcher consumes this on its next tick, even if the Kit view was previously idle.
    static NATIVE_CHANGE: Cell<bool> = const { Cell::new(false) };
}

#[derive(Default)]
struct Binding {
    header_drag: Cell<Option<frame::HeaderDrag>>,
    minimum_client: Cell<Option<gpui_kit::Size<gpui_kit::Pixels>>>,
    corner_radius: Cell<f32>,
    region: Cell<Option<frame::WindowRegion>>,
    corner_colors: Cell<Option<[Rgba; 2]>>,
    corners: RefCell<Option<corners::Corners>>,
    smooth_corners: Cell<bool>,
    corners_failed: Cell<bool>,
    syncing_geometry: Cell<bool>,
    restoring_gaussian: Cell<bool>,
    temporarily_raised: Cell<bool>,
    painted: Cell<bool>,
    handoff: Cell<bool>,
    solid_only: Cell<bool>,
    requested: Cell<Option<MaterialRequest>>,
    current: Cell<Option<Background>>,
    status: Cell<Option<MaterialStatus>>,
    scene_failed: Cell<bool>,
    material: RefCell<Option<Rc<MaterialWindow>>>,
    retiring: Cell<bool>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct MaterialRequest {
    preference: MaterialPreference,
    transparency_allowed: bool,
    dark: bool,
    gaussian_sigma_dip: u8,
}

struct NativeWindow(HWND);

#[derive(Clone, Copy, Eq, PartialEq)]
enum FrameState {
    Restored,
    Maximized,
    Arranged,
    Fullscreen,
}

impl FrameState {
    fn of(hwnd: HWND) -> Self {
        if (unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32 & WS_SYSMENU) == 0 {
            Self::Fullscreen
        } else if unsafe { IsZoomed(hwnd) } != 0 {
            Self::Maximized
        } else if is_arranged(hwnd) {
            Self::Arranged
        } else {
            Self::Restored
        }
    }
}

fn is_arranged(hwnd: HWND) -> bool {
    type IsWindowArranged = unsafe extern "system" fn(HWND) -> i32;
    static API: OnceLock<Option<IsWindowArranged>> = OnceLock::new();
    let api = API.get_or_init(|| unsafe {
        // User32 added this export in Windows 10 1903. Earlier Win10 builds still load the Host.
        let user32 = GetModuleHandleW(windows_sys::w!("user32.dll"));
        GetProcAddress(user32, windows_sys::s!("IsWindowArranged")).map(|proc| {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, IsWindowArranged>(proc)
        })
    });
    api.is_some_and(|query| unsafe { query(hwnd) != 0 })
}

impl Drop for NativeWindow {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.0);
        }
    }
}

struct MaterialWindow {
    // Release the composition target before destroying its HWND.
    scene: scene::Scene,
    visual: NativeWindow,
    corner_radius: f32,
    region: Cell<Option<frame::WindowRegion>>,
    ready: Cell<bool>,
    visible: Cell<bool>,
    wait_since: Cell<Option<Instant>>,
    updating: Cell<bool>,
    last_geometry: Cell<Option<(i32, i32, i32, i32, u32, FrameState, bool)>>,
}

pub(crate) fn build_number() -> u32 {
    static BUILD: OnceLock<u32> = OnceLock::new();
    *BUILD.get_or_init(|| {
        let mut version = OSVERSIONINFOW {
            dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        if unsafe { RtlGetVersion(&mut version) } >= 0 {
            version.dwBuildNumber
        } else {
            0
        }
    })
}

fn dcomp_available() -> bool {
    !matches!(
        std::env::var("GPUI_DISABLE_DIRECT_COMPOSITION").as_deref(),
        Ok("true" | "1")
    )
}

fn ensure_dispatcher() -> Result<()> {
    if DispatcherQueue::GetForCurrentThread().is_ok() {
        return Ok(());
    }
    let options = DispatcherQueueOptions {
        dwSize: size_of::<DispatcherQueueOptions>() as u32,
        threadType: DQTYPE_THREAD_CURRENT,
        apartmentType: DQTAT_COM_NONE,
    };
    let controller = unsafe { CreateDispatcherQueueController(options)? };
    QUEUE.with(|slot| *slot.borrow_mut() = Some(controller));
    Ok(())
}

unsafe extern "system" fn visual_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => HTTRANSPARENT as isize,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        WM_ERASEBKGND => 1,
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

fn register_class() -> Result<()> {
    static REGISTERED: OnceLock<()> = OnceLock::new();
    if REGISTERED.get().is_some() {
        return Ok(());
    }
    let class = WNDCLASSW {
        lpfnWndProc: Some(visual_proc),
        hInstance: unsafe { GetModuleHandleW(null()) },
        lpszClassName: CLASS,
        ..Default::default()
    };
    if unsafe { RegisterClassW(&class) } == 0
        && unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS
    {
        return Err(Error::from_thread());
    }
    let _ = REGISTERED.set(());
    Ok(())
}

#[derive(Clone, Copy)]
enum BackdropHost {
    Window,
    Wheel,
}

impl NativeWindow {
    fn new(host: BackdropHost, extra_styles: u32) -> Result<Self> {
        register_class()?;
        let (style, z_order) = match host {
            BackdropHost::Window => (WS_POPUP, 0),
            // Both wheel backplates are visual-only, including the non-layered Win10 target.
            BackdropHost::Wheel => (WS_POPUP | WS_DISABLED, WS_EX_TOPMOST),
        };
        let styles = WS_EX_NOREDIRECTIONBITMAP
            | WS_EX_TRANSPARENT
            | WS_EX_TOOLWINDOW
            | WS_EX_NOACTIVATE
            | extra_styles
            | z_order;
        let hwnd = unsafe {
            CreateWindowExW(
                styles,
                CLASS,
                null(),
                style,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            )
        };
        if hwnd.is_null() {
            return Err(Error::from_thread());
        }
        Ok(Self(hwnd))
    }

    fn new_gaussian(host: BackdropHost, build: u32) -> Result<Self> {
        ensure_dispatcher()?;
        // Win10's host-backdrop accent needs a plain no-redirection target.
        Self::new(host, if build >= 22000 { WS_EX_LAYERED } else { 0 })
    }
}

fn thread_compositor() -> Result<Compositor> {
    if let Some(owner) = COMPOSITOR.with_borrow(Clone::clone) {
        return Ok(owner);
    }
    // WinRT can reenter this thread. Do not borrow the slot while creating
    // the compositor or replace an owner installed by a nested call.
    let owner = Compositor::new()?;
    if let Some(existing) = COMPOSITOR.with_borrow(Clone::clone) {
        return Ok(existing);
    }
    COMPOSITOR.set(Some(owner.clone()));
    Ok(owner)
}

// GPUI may still have native destruction messages queued after clearing its
// windows. Detach targets now, keeping the thread owner through the final
// callbacks. Never pump a nested GPUI loop or shut down a borrowed dispatcher.
pub(crate) fn retire_window_surfaces() {
    let bindings = WINDOWS.with_borrow(|windows| windows.values().cloned().collect::<Vec<_>>());
    for binding in bindings {
        binding.release_surface();
    }
}

fn gaussian_scene(hwnd: HWND, dark: bool, build: u32) -> Result<scene::Scene> {
    if build >= 22000 {
        if unsafe { SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA) } == 0 {
            return Err(Error::from_thread());
        }
        let enabled: i32 = 1;
        let result = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH as u32,
                (&raw const enabled).cast(),
                size_of::<i32>() as u32,
            )
        };
        windows::core::HRESULT(result).ok()?;
    } else {
        accent::enable_host_backdrop(hwnd)?;
    }
    let compositor = thread_compositor()?;
    scene::Scene::new(windows::Win32::Foundation::HWND(hwnd), dark, compositor)
}

impl MaterialWindow {
    fn new(dark: bool, build: u32, corner_radius: f32) -> Result<Self> {
        let visual = NativeWindow::new_gaussian(BackdropHost::Window, build)?;
        let scene = gaussian_scene(visual.0, dark, build)?;
        let material = Self {
            scene,
            visual,
            corner_radius,
            region: Cell::default(),
            ready: Cell::new(false),
            visible: Cell::new(false),
            wait_since: Cell::new(None),
            updating: Cell::new(false),
            last_geometry: Cell::new(None),
        };
        // A factory may still be compiling shaders. Keep its HWND hidden until the foreground
        // root can switch to transparent in the same GPUI frame.
        Ok(material)
    }

    fn presentation(
        &self,
        host: HWND,
        window: &mut Window,
        sigma_dip: u8,
    ) -> Result<MaterialStatus> {
        if !self.ready.get() {
            if !self.scene.ready()? {
                return self.wait_for_compositor(window);
            }
            self.ready.set(true);
            self.wait_since.set(None);
        }
        if !self.visible.get() {
            self.sync(host)?;
        }
        if !self.visible.get() {
            self.wait_since.set(None);
            return Ok(MaterialStatus::Preparing);
        }
        if !self.scene.commit_sigma(sigma_dip)? {
            window.request_animation_frame();
            return Ok(MaterialStatus::Preparing);
        }
        Ok(MaterialStatus::Gaussian(sigma_dip))
    }

    fn wait_for_compositor(&self, window: &mut Window) -> Result<MaterialStatus> {
        let start = self.wait_since.get().unwrap_or_else(Instant::now);
        self.wait_since.set(Some(start));
        if start.elapsed() > COMPOSITOR_TIMEOUT {
            return Err(E_PENDING.into());
        }
        window.request_animation_frame();
        Ok(MaterialStatus::Preparing)
    }

    fn sync(&self, host: HWND) -> Result<()> {
        if self.updating.replace(true) {
            return Ok(());
        }
        let result = self.sync_inner(host);
        if result.is_err() {
            // A failed reorder can leave this transparent sibling above another app.
            // Hide it before the caller releases the surface and switches material.
            unsafe { ShowWindow(self.visual.0, SW_HIDE) };
            self.visible.set(false);
        }
        self.updating.set(false);
        result
    }

    fn sync_inner(&self, host: HWND) -> Result<()> {
        let hwnd = self.visual.0;
        let mut cloaked = 0u32;
        unsafe {
            DwmGetWindowAttribute(
                host,
                DWMWA_CLOAKED as u32,
                (&raw mut cloaked).cast(),
                size_of::<u32>() as u32,
            );
            if IsWindowVisible(host) == 0 || IsIconic(host) != 0 || cloaked != 0 {
                if IsWindowVisible(hwnd) != 0 {
                    ShowWindow(hwnd, SW_HIDE);
                }
                self.visible.set(false);
                self.wait_since.set(None);
                return Ok(());
            }
        }
        if !self.ready.get() {
            return Ok(());
        }
        let mut rect = RECT::default();
        let mut origin = POINT::default();
        if unsafe { GetClientRect(host, &mut rect) } == 0
            || unsafe { ClientToScreen(host, &mut origin) } == 0
        {
            return Err(Error::from_thread());
        }
        let dpi = unsafe { GetDpiForWindow(host) };
        if dpi == 0 {
            return Err(Error::from_thread());
        }
        let scale = dpi as f32 / 96.;
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let frame = FrameState::of(host);
        let smooth = binding(host).is_some_and(|b| b.smooth_corners.get());
        let geometry = (origin.x, origin.y, width, height, dpi, frame, smooth);
        if width <= 0 || height <= 0 {
            unsafe {
                ShowWindow(hwnd, SW_HIDE);
            }
            self.visible.set(false);
            return Ok(());
        }
        let changed = self.last_geometry.get() != Some(geometry);
        if changed {
            let radius = if frame == FrameState::Restored {
                self.corner_radius
            } else {
                0.0
            };
            self.scene
                .resize(width as f32 / scale, height as f32 / scale, scale, radius)?;
            let region = if frame == FrameState::Maximized {
                work_area_region(host, origin)?
            } else if smooth {
                frame::WindowRegion::interior(width, height, dpi, radius)
            } else {
                frame::WindowRegion::rounded(width, height, dpi, radius)
            };
            region.apply(hwnd, &self.region)?;
        }
        let follows_host = || {
            is_topmost(hwnd) == is_topmost(host) && unsafe { GetWindow(hwnd, GW_HWNDPREV) == host }
        };
        if changed || unsafe { IsWindowVisible(hwnd) } == 0 || !follows_host() {
            // Inserting this unowned sibling behind the content HWND also puts it in
            // the same topmost band, including when a new Gaussian surface becomes ready.
            if unsafe {
                SetWindowPos(
                    hwnd,
                    host,
                    origin.x,
                    origin.y,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
                )
            } == 0
            {
                return Err(Error::from_thread());
            }
            if !follows_host() {
                // Recover once if User32 kept the sibling on the other side of the
                // band boundary. Both moves are nonactivating and sync() guards reentry.
                let band = if is_topmost(host) {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                };
                place_behind(hwnd, band)
                    .and_then(|()| place_behind(hwnd, host))
                    .map_err(|code| {
                        Error::from_hresult(code.map_or(
                            windows::Win32::Foundation::E_FAIL,
                            windows::core::HRESULT::from_win32,
                        ))
                    })?;
                if !follows_host() {
                    return Err(Error::new(
                        windows::Win32::Foundation::E_FAIL,
                        "高斯背板未跟随内容窗口的层级",
                    ));
                }
            }
            self.last_geometry.set(Some(geometry));
        }
        self.visible.set(unsafe { IsWindowVisible(hwnd) } != 0);
        Ok(())
    }
}

fn work_area_region(host: HWND, origin: POINT) -> Result<frame::WindowRegion> {
    let monitor = unsafe { MonitorFromWindow(host, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return Err(Error::from_thread());
    }
    let work = info.rcWork;
    Ok(frame::WindowRegion::WorkArea {
        left: work.left - origin.x,
        top: work.top - origin.y,
        right: work.right - origin.x,
        bottom: work.bottom - origin.y,
    })
}

fn binding(hwnd: HWND) -> Option<Rc<Binding>> {
    WINDOWS.with(|all| all.borrow().get(&(hwnd as usize)).cloned())
}

/// Keep the last presented client frame while another window takes focus.
/// The owner still receives activation, visibility, close and key messages.
#[must_use]
pub struct HandoffFrame {
    hwnd: HWND,
    owner: std::rc::Weak<Binding>,
}

impl HandoffFrame {
    pub fn hold(window: &Window) -> Option<Self> {
        let hwnd = window_hwnd(window)?;
        let owner = binding(hwnd)?;
        if owner.handoff.replace(true) {
            return None;
        }
        owner.header_drag.set(None);
        Some(Self {
            hwnd,
            owner: Rc::downgrade(&owner),
        })
    }
}

impl Drop for HandoffFrame {
    fn drop(&mut self) {
        // A closed window's HWND may already have been reused.
        if let Some(owner) = self.owner.upgrade() {
            owner.handoff.set(false);
            unsafe { InvalidateRect(self.hwnd, null(), 0) };
        }
    }
}

fn is_topmost(hwnd: HWND) -> bool {
    unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0 }
}

fn place_behind(hwnd: HWND, above: HWND) -> std::result::Result<(), Option<u32>> {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
    unsafe {
        SetLastError(0);
        if SetWindowPos(hwnd, above, 0, 0, 0, 0, flags) == 0 {
            let code = GetLastError();
            return Err((code != 0).then_some(code));
        }
    }
    Ok(())
}

/// Change the temporary stacking of a shared window on its owning UI thread.
/// An existing topmost setting is preserved. This does not give the window keyboard focus.
pub fn set_window_temporarily_topmost(
    hwnd: u64,
    enabled: bool,
) -> std::result::Result<(), Option<u32>> {
    let hwnd = hwnd as HWND;
    // Only shared windows on this thread have a binding. WM_NCDESTROY removes it.
    let Some(binding) = binding(hwnd) else {
        return if !enabled && unsafe { IsWindow(hwnd) } == 0 {
            Ok(())
        } else {
            Err(None)
        };
    };
    if enabled {
        let already_topmost = is_topmost(hwnd);
        place_behind(hwnd, HWND_TOPMOST)?;
        if !is_topmost(hwnd) {
            return Err(None);
        }
        if !already_topmost {
            binding.temporarily_raised.set(true);
        }
    } else if binding.temporarily_raised.get() {
        // HWND_NOTOPMOST alone can put a retained panel above the ordinary window
        // the user just switched to. Leave that window and its backdrop together.
        let foreground = unsafe { GetForegroundWindow() };
        let above = if !foreground.is_null() && foreground != hwnd && !is_topmost(foreground) {
            HWND_BOTTOM
        } else {
            HWND_NOTOPMOST
        };
        place_behind(hwnd, above)?;
        if is_topmost(hwnd) {
            return Err(None);
        }
        binding.temporarily_raised.set(false);
    }
    Ok(())
}

fn ensure_binding(hwnd: HWND) -> Option<Rc<Binding>> {
    if let Some(binding) = binding(hwnd) {
        return Some(binding);
    }
    if unsafe { SetWindowSubclass(hwnd, Some(host_proc), SUBCLASS, 0) } == 0 {
        return None;
    }
    let binding = Rc::new(Binding::default());
    WINDOWS.with_borrow_mut(|all| all.insert(hwnd as usize, binding.clone()));
    Some(binding)
}

fn set_transitions_disabled(hwnd: HWND, disabled: bool) -> Result<()> {
    let value = i32::from(disabled);
    let hr = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED as u32,
            (&raw const value).cast(),
            size_of::<i32>() as u32,
        )
    };
    windows::core::HRESULT(hr).ok()
}

fn resume_transitions_message() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    *MESSAGE.get_or_init(|| unsafe {
        RegisterWindowMessageW(windows_sys::w!("LesPortal.UI.ResumeTransitions"))
    })
}

impl Binding {
    fn begin_restore(&self, hwnd: HWND) {
        if self.restoring_gaussian.get()
            || unsafe { IsIconic(hwnd) == 0 || IsWindowVisible(hwnd) == 0 }
        {
            return;
        }
        // A live sibling, not the saved preference, distinguishes Gaussian
        // from system blur and its single-window fallbacks.
        let Some(surface) = self.material.borrow().clone() else {
            return;
        };
        let resume = resume_transitions_message();
        if resume == 0 || set_transitions_disabled(hwnd, true).is_err() {
            return;
        }
        self.restoring_gaussian.set(true);
        let _ = set_transitions_disabled(surface.visual.0, true);
        // Keep both HWNDs still through the nested size and Z-order messages.
        // A posted reset also covers a cancelled restore without a WM_SIZE.
        if unsafe { PostMessageW(hwnd, resume, 0, 0) } == 0 {
            self.end_restore(hwnd);
        }
    }

    fn end_restore(&self, hwnd: HWND) {
        if self.restoring_gaussian.replace(false) {
            let _ = set_transitions_disabled(hwnd, false);
            let surface = self.material.borrow().clone();
            if let Some(surface) = surface {
                let _ = set_transitions_disabled(surface.visual.0, false);
            }
        }
    }
}

fn corner_update_message() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    *MESSAGE.get_or_init(|| unsafe {
        RegisterWindowMessageW(windows_sys::w!("LesPortal.UI.UpdateCornerColors"))
    })
}

/// The caption is painted over the material. Keep straight alpha here;
/// the layered corner bitmap premultiplies once, after applying arc coverage.
fn over(top: Rgba, base: Rgba) -> Rgba {
    let under = base.a * (1.0 - top.a);
    let a = top.a + under;
    if a == 0.0 {
        return crate::design::TRANSPARENT.into();
    }
    Rgba {
        r: (top.r * top.a + base.r * under) / a,
        g: (top.g * top.a + base.g * under) / a,
        b: (top.b * top.a + base.b * under) / a,
        a,
    }
}

pub(crate) fn update_corner_colors(
    window: &Window,
    surface: Hsla,
    reading: Hsla,
    caption: Hsla,
    dark: bool,
) {
    let Some(hwnd) = window_hwnd(window) else {
        return;
    };
    let Some(binding) = binding(hwnd) else { return };
    let base = if surface.a == 0.0 {
        scene::edge_tint(dark)
    } else {
        surface.into()
    };
    // Include the floating command sheet even at fractional-DPI edge pixels.
    let base = over(reading.into(), base);
    let colors = [over(caption.into(), base), base];
    if binding.corner_colors.replace(Some(colors)) != Some(colors) {
        // Applying a region can reenter GPUI. Do it after this render call returns.
        let message = corner_update_message();
        if message != 0 {
            unsafe { PostMessageW(hwnd, message, 0, 0) };
        }
    }
}

fn sync_corners(hwnd: HWND, binding: &Binding, geometry: Option<(RECT, i32)>) -> bool {
    let mut corners = binding.corners.borrow_mut();
    if let Some(((rect, radius), colors)) = geometry.zip(binding.corner_colors.get())
        && !binding.corners_failed.get()
    {
        let result = match corners.as_mut() {
            Some(panes) => panes.show(rect, radius, colors),
            None => corners::Corners::new(hwnd)
                .and_then(|panes| corners.insert(panes).show(rect, radius, colors)),
        };
        match result {
            Ok(()) => {
                binding.smooth_corners.set(true);
                return true;
            }
            Err(error) => {
                eprintln!("LesPortal 窗口边缘合成失败，已回退到系统区域：{error}");
                binding.corners_failed.set(true);
            }
        }
    }
    if let Some(corners) = corners.as_mut() {
        corners.hide();
    }
    binding.smooth_corners.set(false);
    false
}

unsafe extern "system" fn host_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        unsafe {
            RemoveWindowSubclass(hwnd, Some(host_proc), id);
        }
        let old = WINDOWS.with(|all| all.borrow_mut().remove(&(hwnd as usize)));
        drop(old);
        return unsafe { DefSubclassProc(hwnd, msg, w, l) };
    }
    if msg >= 0xc000 && msg == resume_transitions_message() {
        if let Some(binding) = binding(hwnd) {
            binding.end_restore(hwnd);
        }
        return 0;
    }
    // The shell can restore via a system command or directly via ShowWindow.
    if msg == WM_SYSCOMMAND
        && w & 0xfff0 == SC_RESTORE as usize
        && let Some(binding) = binding(hwnd)
    {
        binding.begin_restore(hwnd);
    }
    // GPUI presents on WM_PAINT. Acknowledge the invalidation without
    // changing WS_VISIBLE, which is needed for foreground handoff.
    if msg == WM_PAINT
        && binding(hwnd).is_some_and(|b| b.handoff.get() && b.painted.get())
        && unsafe { ValidateRect(hwnd, null()) } != 0
    {
        return 0;
    }
    // The previous frame's controls may still be live. Allow button releases
    // through so GPUI can finish any existing mouse capture.
    if matches!(
        msg,
        WM_MOUSEMOVE
            | WM_MOUSEWHEEL
            | WM_MOUSEHWHEEL
            | DM_POINTERHITTEST
            | WM_LBUTTONDOWN
            | WM_RBUTTONDOWN
            | WM_MBUTTONDOWN
            | WM_XBUTTONDOWN
            | WM_NCMOUSEMOVE
            | WM_NCLBUTTONDOWN
            | WM_NCLBUTTONDBLCLK
            | WM_NCRBUTTONDOWN
            | WM_NCMBUTTONDOWN
            | WM_CHAR
            | WM_UNICHAR
            | WM_IME_CHAR
            | WM_IME_STARTCOMPOSITION
            | WM_IME_COMPOSITION
    ) && binding(hwnd).is_some_and(|owner| owner.handoff.get())
    {
        return 0;
    }
    let result = unsafe { DefSubclassProc(hwnd, msg, w, l) };
    if let Some(binding) = binding(hwnd) {
        if msg == WM_QUERYOPEN && result != 0 {
            binding.begin_restore(hwnd);
        }
        if matches!(msg, WM_SIZE | WM_DPICHANGED) {
            // Resizing can replace the renderer's backing surface.
            binding.painted.set(false);
        }
        if msg == WM_DWMCOMPOSITIONCHANGED {
            // DWM can replace the scene as well as the foreground's accent policy.
            binding.requested.set(None);
            binding.current.set(None);
            binding.status.set(Some(MaterialStatus::Preparing));
            binding.release_surface();
            invalidate(hwnd);
        }
        if (matches!(
            msg,
            WM_ACTIVATE
                | WM_SIZE
                | WM_SHOWWINDOW
                | WM_WINDOWPOSCHANGED
                | WM_DPICHANGED
                | WM_STYLECHANGED
                | WM_DISPLAYCHANGE
                | WM_DWMCOMPOSITIONCHANGED
        ) || (msg != 0 && msg == corner_update_message()))
            && !binding.syncing_geometry.replace(true)
        {
            if matches!(msg, WM_DISPLAYCHANGE | WM_DWMCOMPOSITIONCHANGED) {
                binding.corners_failed.set(false);
                let old = binding.corners.borrow_mut().take();
                drop(old);
            }
            if let Err(error) = frame::sync_host_region(hwnd, &binding) {
                eprintln!("LesPortal 窗口圆角无法更新：{error}");
            }
            let surface = binding.material.borrow().clone();
            if let Some(surface) = surface {
                let was_visible = surface.visible.get();
                if let Err(error) = surface.sync(hwnd) {
                    eprintln!("LesPortal 高斯材质无法跟随窗口：{error}");
                    binding.release_surface();
                    binding.scene_failed.set(true);
                    binding.status.set(Some(MaterialStatus::Preparing));
                    invalidate(hwnd);
                } else if surface.visible.get() != was_visible {
                    binding.status.set(Some(MaterialStatus::Preparing));
                    invalidate(hwnd);
                }
            }
            binding.syncing_geometry.set(false);
        }
    }
    result
}

fn invalidate(hwnd: HWND) {
    NATIVE_CHANGE.set(true);
    unsafe {
        InvalidateRect(hwnd, null(), 0);
    }
}

pub(crate) fn take_native_change() -> bool {
    NATIVE_CHANGE.replace(false)
}

fn window_hwnd(window: &Window) -> Option<HWND> {
    let RawWindowHandle::Win32(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
    else {
        return None;
    };
    Some(handle.hwnd.get() as HWND)
}

pub(crate) fn uses_rounded_frame(window: &Window) -> bool {
    window_hwnd(window).is_some_and(|hwnd| FrameState::of(hwnd) == FrameState::Restored)
}

pub(crate) fn status(window: &Window) -> MaterialStatus {
    window_hwnd(window)
        .and_then(binding)
        .and_then(|b| b.status.get())
        .unwrap_or(MaterialStatus::FallbackSolid)
}

pub(crate) fn applied_background(window: &Window) -> Option<Background> {
    window_hwnd(window)
        .and_then(binding)
        .and_then(|b| b.current.get())
}

impl Binding {
    fn release_surface(&self) {
        self.retiring.set(false);
        // DestroyWindow can synchronously send further Z-order messages. Release the
        // RefCell borrow before dropping the last reference to the auxiliary HWND.
        let old = self.material.borrow_mut().take();
        drop(old);
    }

    fn retire_after_paint(self: &Rc<Self>, window: &Window) {
        let Some(surface) = self.material.borrow().clone() else {
            return;
        };
        if !surface.visible.get() {
            self.release_surface();
            return;
        }
        // configure runs while building this frame. The previous frame is
        // still transparent until the new opaque or frosted client presents.
        // Keep the backdrop bound so it follows moves, hides and owner teardown.
        if self.retiring.replace(true) {
            return;
        }
        let owner = Rc::downgrade(self);
        let old = Rc::downgrade(&surface);
        window.on_next_frame(move |_, _| {
            let Some(owner) = owner.upgrade() else { return };
            let same = owner
                .material
                .borrow()
                .as_ref()
                .is_some_and(|s| old.ptr_eq(&Rc::downgrade(s)));
            if same && owner.retiring.get() {
                owner.release_surface();
            }
        });
    }

    fn apply(
        &self,
        window: &mut Window,
        hwnd: HWND,
        background: Background,
        status: MaterialStatus,
    ) -> Result<Background> {
        if self.current.get() != Some(background) {
            // GPUI has already changed its clear color if User32 rejects the policy.
            // Mark the cached setting unknown so fallback always restores the proper clear color.
            self.current.set(None);
            window.set_background_appearance(background);
            match background {
                Background::Blurred => accent::system_blur(hwnd)?,
                Background::Transparent => accent::transparent_foreground(hwnd)?,
                _ => {
                    let _ = accent::clear(hwnd);
                }
            }
            self.current.set(Some(background));
        }
        self.status.set(Some(status));
        Ok(background)
    }

    fn solid(
        self: &Rc<Self>,
        window: &mut Window,
        hwnd: HWND,
        status: MaterialStatus,
    ) -> Background {
        if self.current.get() != Some(Background::Opaque) {
            window.set_background_appearance(Background::Opaque);
            let _ = accent::clear(hwnd);
            self.current.set(Some(Background::Opaque));
        }
        self.status.set(Some(status));
        self.retire_after_paint(window);
        Background::Opaque
    }

    fn frosted(
        self: &Rc<Self>,
        window: &mut Window,
        hwnd: HWND,
        status: MaterialStatus,
    ) -> Background {
        match self.apply(window, hwnd, Background::Blurred, status) {
            Ok(bg) => {
                self.retire_after_paint(window);
                bg
            }
            Err(error) => {
                eprintln!("LesPortal 系统磨砂无法启用：{error}");
                self.solid(window, hwnd, MaterialStatus::FallbackSolid)
            }
        }
    }

    fn gaussian(
        &self,
        window: &mut Window,
        hwnd: HWND,
        build: u32,
        request: MaterialRequest,
        dark_changed: bool,
    ) -> Result<Background> {
        let resuming = self.retiring.replace(false);
        let previous = self.material.borrow().clone();
        let surface = if let Some(surface) = previous {
            if dark_changed || resuming {
                surface.scene.set_dark(request.dark)?;
            }
            surface
        } else {
            let surface = Rc::new(MaterialWindow::new(
                request.dark,
                build,
                self.corner_radius.get(),
            )?);
            *self.material.borrow_mut() = Some(surface.clone());
            surface
        };
        let status = surface.presentation(hwnd, window, request.gaussian_sigma_dip)?;
        // Once the material is visible, leave it on screen while its next sigma is committing.
        let background = if surface.visible.get() && surface.scene.confirmed_sigma().is_some() {
            Background::Transparent
        } else {
            Background::Opaque
        };
        self.apply(window, hwnd, background, status)
    }
}

/// Pin this HWND to an opaque frame while retaining the application's
/// theme, scale, system caption and normal material lifetime management.
/// Call from the window builder, before the first frame is composed.
pub fn use_solid_surface(window: &Window) {
    if let Some(owner) = window_hwnd(window).and_then(ensure_binding) {
        owner.solid_only.set(true);
    }
}

pub(crate) fn configure(
    window: &mut Window,
    preference: MaterialPreference,
    transparency_allowed: bool,
    dark: bool,
    gaussian_sigma_dip: u8,
) -> Background {
    let Some(hwnd) = window_hwnd(window) else {
        return Background::Opaque;
    };
    let Some(b) = ensure_binding(hwnd) else {
        window.set_background_appearance(Background::Opaque);
        return Background::Opaque;
    };
    if !b.painted.get() {
        // A fast submission can precede the first GPUI frame. Never hold a
        // blank client area, even if native paint messages arrived during setup.
        let owner = Rc::downgrade(&b);
        window.on_next_frame(move |_, _| {
            if let Some(owner) = owner.upgrade() {
                owner.painted.set(true);
            }
        });
    }
    let preference = if b.solid_only.get() {
        MaterialPreference::Solid
    } else {
        preference
    };
    let request = MaterialRequest {
        preference,
        transparency_allowed,
        dark,
        gaussian_sigma_dip,
    };
    let previous_request = b.requested.replace(Some(request));
    let scene_failed = b.scene_failed.replace(false);
    if previous_request == Some(request) {
        // A native resize can fail between GPUI frames; switch away from that scene once.
        if scene_failed {
            return b.frosted(window, hwnd, MaterialStatus::FallbackFrosted);
        }
        // Ready modes and failures stay stable until a new request or a DWM reset.
        if b.status.get() != Some(MaterialStatus::Preparing)
            && let Some(bg) = b.current.get()
        {
            return bg;
        }
    }
    if preference == MaterialPreference::Solid {
        return b.solid(window, hwnd, MaterialStatus::Solid);
    }
    if !transparency_allowed {
        return b.solid(window, hwnd, MaterialStatus::TransparencyDisabled);
    }
    let build = build_number();
    if build < 17763 || !dcomp_available() {
        return b.solid(window, hwnd, MaterialStatus::FallbackSolid);
    }
    if preference == MaterialPreference::Frosted {
        return b.frosted(window, hwnd, MaterialStatus::Frosted);
    }
    let dark_changed = previous_request.is_none_or(|previous| previous.dark != dark);
    match b.gaussian(window, hwnd, build, request, dark_changed) {
        Ok(bg) => bg,
        Err(error) => {
            eprintln!("LesPortal 高斯材质无法启用：{error}");
            b.frosted(window, hwnd, MaterialStatus::FallbackFrosted)
        }
    }
}
