//! Native material directly below the wheel's per-pixel layered foreground.
use super::{BackdropHost, NativeWindow, frame::WindowRegion, scene::Scene};
use crate::{Appearance, MaterialPreference, MaterialStatus};
use std::{cell::Cell, ptr::null_mut, time::Instant};
use windows::{
    Win32::System::WinRT::{RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize},
    core::{Error, Result},
};
use windows_future::AsyncStatus;
use windows_sys::Win32::{
    Foundation::{HWND, POINT},
    UI::WindowsAndMessaging::*,
};

thread_local! {
    static APARTMENT: Cell<bool> = const { Cell::new(false) };
}

const PAIR_FLAGS: SET_WINDOW_POS_FLAGS =
    SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER | SWP_NOACTIVATE;
const REVEAL_FLAGS: SET_WINDOW_POS_FLAGS = PAIR_FLAGS | SWP_SHOWWINDOW;
const HIDE_FLAGS: SET_WINDOW_POS_FLAGS = PAIR_FLAGS | SWP_HIDEWINDOW | SWP_NOZORDER;

/// First fully covered pixel of this row, symmetric about the wheel's center pixel.
/// Only these pixels receive a native backdrop. The layered foreground paints the fringe.
pub fn wheel_backdrop_inset(radius: i32, y: i32) -> i32 {
    // Double coordinates so that even the farthest corner of a pixel can be compared exactly.
    let diameter = i64::from(radius) * 2;
    let dy = (i64::from(radius) - i64::from(y)).abs() * 2 + 1;
    if dy >= diameter {
        return radius + 1;
    }
    let dx = (diameter * diameter - dy * dy).isqrt();
    radius - ((dx - 1) / 2) as i32
}

#[derive(Clone, Copy)]
struct Placement {
    foreground: HWND,
    origin: POINT,
    radius: i32,
    dpi: u32,
}

struct Disk {
    window: NativeWindow,
    region: Cell<Option<WindowRegion>>,
    origin: Option<(i32, i32)>,
}

impl Disk {
    fn new(window: NativeWindow, placement: Placement) -> Result<Self> {
        let mut disk = Self {
            window,
            region: Cell::new(None),
            origin: None,
        };
        WheelBackdrop::disable_transitions(disk.window.0);
        disk.place_hidden(placement)?;
        Ok(disk)
    }

    fn place_hidden(&mut self, placement: Placement) -> Result<()> {
        let Placement {
            foreground,
            origin,
            radius,
            ..
        } = placement;
        let hwnd = self.window.0;
        let region = WindowRegion::DiskInterior { radius };
        if self.region.get() == Some(region) && self.origin == Some((origin.x, origin.y)) {
            return Ok(());
        }
        // Establish the final physical size before installing the HRGN. Resizing
        // and revealing together can expose the rectangular backing on its first frame.
        let side = 2 * radius + 1;
        if unsafe {
            SetWindowPos(
                hwnd,
                foreground,
                origin.x,
                origin.y,
                side,
                side,
                SWP_HIDEWINDOW | SWP_NOOWNERZORDER | SWP_NOACTIVATE,
            )
        } == 0
        {
            return Err(Error::from_thread());
        }
        region.apply(hwnd, &self.region)?;
        self.origin = Some((origin.x, origin.y));
        Ok(())
    }

    fn show_if_foreground_visible(&self, foreground: HWND) -> Result<()> {
        let hwnd = self.window.0;
        if unsafe {
            IsWindowVisible(foreground) != 0
                && (IsWindowVisible(hwnd) == 0 || GetWindow(hwnd, GW_HWNDPREV) != foreground)
                && SetWindowPos(hwnd, foreground, 0, 0, 0, 0, REVEAL_FLAGS) == 0
        } {
            return Err(Error::from_thread());
        }
        Ok(())
    }

    fn hide(&mut self) {
        if self.origin.take().is_some() {
            unsafe { ShowWindow(self.window.0, SW_HIDE) };
        }
    }
}

struct Gaussian {
    // Drop the composition target before destroying its window.
    scene: Scene,
    disk: Disk,
    parameters: Option<(i32, u32, bool, u8)>,
    created: Instant,
}

impl Gaussian {
    fn new(dark: bool, build: u32, placement: Placement) -> Result<Self> {
        if !APARTMENT.get() {
            // The wheel has its own Win32 message loop, separate from GPUI's COM apartment.
            unsafe { RoInitialize(RO_INIT_SINGLETHREADED)? };
            APARTMENT.set(true);
        }
        let window = NativeWindow::new_gaussian(BackdropHost::Wheel, build)?;
        let disk = Disk::new(window, placement)?;
        let scene = super::gaussian_scene(disk.window.0, dark, build)?;
        // The foreground already owns the coverage-sampled outer stroke.
        scene.hide_edges()?;
        Ok(Self {
            scene,
            disk,
            parameters: None,
            created: Instant::now(),
        })
    }

    fn show(&mut self, p: Placement, dark: bool, sigma: u8) -> Result<bool> {
        self.disk.place_hidden(p)?;
        let parameters = (p.radius, p.dpi, dark, sigma);
        if self.parameters != Some(parameters) {
            // A commit for the previous monitor, tint or strength cannot be
            // used to reveal this disk, even if the numeric sigma is unchanged.
            self.scene.require_new_commit();
            if unsafe { IsWindowVisible(self.disk.window.0) } != 0 {
                unsafe { ShowWindow(self.disk.window.0, SW_HIDE) };
            }
            let scale = p.dpi as f32 / 96.;
            let dip = (2 * p.radius + 1) as f32 / scale;
            self.scene.resize(dip, dip, scale, dip * 0.5)?;
            self.scene.set_dark(dark)?;
            self.parameters = Some(parameters);
        }
        if !self.scene.ready()? {
            if self.created.elapsed() > super::COMPOSITOR_TIMEOUT {
                return Err(super::E_PENDING.into());
            }
            return Ok(false);
        }
        let committed = self.scene.commit_sigma(sigma)?;
        if committed {
            self.disk.show_if_foreground_visible(p.foreground)?;
        }
        Ok(committed)
    }
}

impl Drop for Gaussian {
    fn drop(&mut self) {
        self.disk.hide();
    }
}

/// Retain one instance on the wheel window's thread across gestures.
#[derive(Default)]
pub struct WheelBackdrop {
    gaussian: Option<Gaussian>,
    frosted: Option<Disk>,
    request: Option<(MaterialPreference, bool, u8)>,
    gaussian_failed: bool,
    frosted_failed: bool,
}

impl WheelBackdrop {
    /// Use the same immediate show/hide behavior for both halves of the wheel.
    pub fn disable_transitions(hwnd: HWND) {
        let _ = super::set_transitions_disabled(hwnd, true);
    }

    /// Returns the visible material and whether an asynchronous Gaussian commit needs another tick.
    /// The foreground can still be hidden. Its origin, radius and DPI refer to the gesture monitor.
    pub fn update(
        &mut self,
        foreground: HWND,
        origin: POINT,
        radius: i32,
        dpi: u32,
        appearance: Appearance,
        dark: bool,
    ) -> (MaterialStatus, bool) {
        let preference = appearance.material;
        let sigma = appearance.gaussian_sigma_dip;
        let build = super::build_number();
        let solid = if preference == MaterialPreference::Solid {
            Some(MaterialStatus::Solid)
        } else if !crate::system_allows_transparency() {
            Some(MaterialStatus::TransparencyDisabled)
        } else if build < 17763
            || !super::dcomp_available()
            || dpi == 0
            || !(1..=i32::MAX / 2).contains(&radius)
        {
            Some(MaterialStatus::FallbackSolid)
        } else {
            None
        };
        if let Some(status) = solid {
            *self = Self::default();
            return (status, false);
        }
        let p = Placement {
            foreground,
            origin,
            radius,
            dpi,
        };
        if self.request.replace((preference, dark, sigma)) != Some((preference, dark, sigma)) {
            self.gaussian_failed = false;
            self.frosted_failed = false;
        }
        if preference == MaterialPreference::Gaussian && !self.gaussian_failed {
            let result = (|| -> Result<(Option<u8>, bool)> {
                let g = match &mut self.gaussian {
                    Some(g) => g,
                    None => self.gaussian.insert(Gaussian::new(dark, build, p)?),
                };
                let committed = g.show(p, dark, sigma)?;
                Ok((g.scene.confirmed_sigma(), !committed))
            })();
            match result {
                Ok((confirmed, pending)) => {
                    if let Some(f) = &mut self.frosted {
                        f.hide();
                    }
                    // Keep the wheel hidden for a pending commit. An actual
                    // Gaussian failure takes the system blur fallback below.
                    return (
                        confirmed.map_or(MaterialStatus::Preparing, MaterialStatus::Gaussian),
                        pending,
                    );
                }
                Err(error) => {
                    eprintln!("LesPortal 轮盘高斯材质无法启用：{error}");
                    self.gaussian_failed = true;
                    self.gaussian = None;
                }
            }
        } else {
            self.gaussian = None;
        }
        if !self.frosted_failed {
            let result = (|| -> Result<()> {
                let f = match &mut self.frosted {
                    Some(f) => f,
                    None => {
                        let window = NativeWindow::new(BackdropHost::Wheel, 0)?;
                        let disk = Disk::new(window, p)?;
                        super::accent::system_blur(disk.window.0)?;
                        self.frosted.insert(disk)
                    }
                };
                f.place_hidden(p)?;
                f.show_if_foreground_visible(p.foreground)
            })();
            match result {
                Ok(()) => {
                    let status = if preference == MaterialPreference::Frosted {
                        MaterialStatus::Frosted
                    } else {
                        MaterialStatus::FallbackFrosted
                    };
                    return (status, false);
                }
                Err(error) => {
                    eprintln!("LesPortal 轮盘系统磨砂无法启用：{error}");
                    self.frosted = None;
                    self.frosted_failed = true;
                }
            }
        }
        (MaterialStatus::FallbackSolid, false)
    }

    pub fn hide(&mut self) {
        if let Some(g) = &mut self.gaussian {
            g.disk.hide();
        }
        if let Some(f) = &mut self.frosted {
            f.hide();
        }
    }

    fn prepared_disk(&mut self) -> Option<&mut Disk> {
        let disk = match &mut self.gaussian {
            Some(g) => {
                g.scene.confirmed_sigma()?;
                &mut g.disk
            }
            None => self.frosted.as_mut()?,
        };
        disk.origin.is_some().then_some(disk)
    }

    /// Reveal the uploaded foreground and its prepared disk in one screen refresh.
    pub fn show_with_foreground(&mut self, foreground: HWND) -> bool {
        let shown = if let Some(disk) = self.prepared_disk() {
            position_pair(foreground, disk.window.0, REVEAL_FLAGS)
        } else {
            unsafe { SetWindowPos(foreground, HWND_TOPMOST, 0, 0, 0, 0, REVEAL_FLAGS) != 0 }
        };
        if !shown {
            self.hide_with_foreground(foreground);
        }
        shown
    }

    /// Retire both halves together, including after a partially failed reveal.
    pub fn hide_with_foreground(&mut self, foreground: HWND) {
        if let Some(disk) = self.prepared_disk()
            && position_pair(foreground, disk.window.0, HIDE_FLAGS)
        {
            disk.origin = None;
            return;
        }
        // A solid wheel has only one HWND. If batching failed, remove the
        // translucent foreground first so its labels cannot outlive the disk.
        unsafe { ShowWindow(foreground, SW_HIDE) };
        self.hide();
    }

    /// Called after the input hooks, foreground window and its backdrop have been released.
    pub fn shutdown_thread() {
        if !APARTMENT.replace(false) {
            return;
        }
        if let Some(controller) = super::QUEUE.take()
            && let Ok(action) = controller.ShutdownQueueAsync()
        {
            // A current-thread dispatcher completes shutdown via its Win32 message queue.
            while action.Status() == Ok(AsyncStatus::Started) {
                unsafe {
                    MsgWaitForMultipleObjectsEx(
                        0,
                        std::ptr::null(),
                        50,
                        QS_ALLINPUT,
                        MWMO_INPUTAVAILABLE,
                    );
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
        // Keep the owner alive through dispatcher shutdown, then release it on
        // its original apartment before uninitializing WinRT.
        drop(super::COMPOSITOR.take());
        unsafe { RoUninitialize() };
    }
}

fn position_pair(foreground: HWND, backdrop: HWND, flags: SET_WINDOW_POS_FLAGS) -> bool {
    // Both popups are unowned, top-level siblings. Reveal places the disk
    // directly behind the foreground. Hiding preserves the existing Z order.
    unsafe {
        let mut batch = BeginDeferWindowPos(2);
        for (window, above) in [(foreground, HWND_TOPMOST), (backdrop, foreground)] {
            if batch.is_null() {
                return false;
            }
            batch = DeferWindowPos(batch, window, above, 0, 0, 0, 0, flags);
        }
        // A failed DeferWindowPos invalidates the batch.
        !batch.is_null() && EndDeferWindowPos(batch) != 0
    }
}
