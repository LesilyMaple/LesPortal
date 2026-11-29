use crate::geometry::Area;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{LPARAM, POINT, RECT},
    Graphics::Gdi::{
        DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplayMonitors,
        GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONULL, MONITORINFOEXW, MonitorFromPoint,
    },
    UI::WindowsAndMessaging::EDD_GET_DEVICE_INTERFACE_NAME,
};

#[derive(Clone, PartialEq, Eq)]
struct GdiMonitor {
    handle: usize,
    name: [u16; 32],
    bounds: Area,
    flags: u32,
}

impl GdiMonitor {
    fn read(handle: HMONITOR) -> Option<Self> {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if handle.is_null() || unsafe { GetMonitorInfoW(handle, &mut info.monitorInfo) } == 0 {
            return None;
        }
        let end = info.szDevice.iter().position(|c| *c == 0)?;
        if end == 0 {
            return None;
        }
        info.szDevice[end..].fill(0);
        let r = info.monitorInfo.rcMonitor;
        Some(Self {
            handle: handle as usize,
            name: info.szDevice,
            bounds: Area::new(r.left, r.top, r.right - r.left, r.bottom - r.top),
            flags: info.monitorInfo.dwFlags,
        })
    }

    fn at(bounds: Area) -> Option<Self> {
        let p = POINT {
            x: bounds.x + bounds.w / 2,
            y: bounds.y + bounds.h / 2,
        };
        let h = unsafe { MonitorFromPoint(p, MONITOR_DEFAULTTONULL) };
        Self::read(h).filter(|monitor| monitor.bounds == bounds)
    }

    fn interfaces(&self) -> Vec<Vec<u16>> {
        let mut paths = Vec::new();
        for index in 0.. {
            let mut device = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            if unsafe {
                EnumDisplayDevicesW(
                    self.name.as_ptr(),
                    index,
                    &mut device,
                    EDD_GET_DEVICE_INTERFACE_NAME,
                )
            } == 0
            {
                break;
            }
            if device.StateFlags & DISPLAY_DEVICE_ACTIVE != 0 {
                let len = device
                    .DeviceID
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(device.DeviceID.len());
                if len > 0 {
                    paths.push(device.DeviceID[..len].to_vec());
                }
            }
        }
        paths.sort_unstable();
        paths.dedup();
        paths
    }

    fn topology(&self) -> Option<Vec<Self>> {
        unsafe extern "system" fn add(h: HMONITOR, _: HDC, _: *mut RECT, user: LPARAM) -> i32 {
            unsafe {
                (*(user as *mut Vec<Option<GdiMonitor>>)).push(GdiMonitor::read(h));
            }
            1
        }
        let mut rows: Vec<Option<Self>> = Vec::new();
        if unsafe { EnumDisplayMonitors(null_mut(), null(), Some(add), (&raw mut rows) as isize) }
            == 0
        {
            return None;
        }
        let mut monitors = rows.into_iter().collect::<Option<Vec<_>>>()?;
        if !monitors.contains(self) {
            return None;
        }
        monitors.sort_unstable_by_key(|m| m.handle);
        Some(monitors)
    }
}

#[derive(Clone)]
enum Identity {
    Interfaces(Vec<Vec<u16>>),
    // Remote/virtual drivers may not publish persistent monitor IDs. A device
    // substitution that preserves every observable GDI attribute is indistinguishable.
    Gdi {
        selected: usize,
        desktop: Vec<GdiMonitor>,
    },
}

#[derive(Clone)]
pub struct RecordingDisplay {
    pub bounds: Area,
    identity: Identity,
}

impl RecordingDisplay {
    pub fn snapshot(bounds: Area) -> Option<Self> {
        let monitor = GdiMonitor::at(bounds)?;
        let paths = monitor.interfaces();
        let identity = if paths.is_empty() {
            Identity::Gdi {
                selected: monitor.handle,
                desktop: monitor.topology()?,
            }
        } else {
            Identity::Interfaces(paths)
        };
        Some(Self { bounds, identity })
    }

    pub(super) fn is_current(&self) -> bool {
        let Some(current) = GdiMonitor::at(self.bounds) else {
            return false;
        };
        match &self.identity {
            Identity::Interfaces(paths) => current.interfaces() == *paths,
            Identity::Gdi { selected, desktop } => {
                current.handle == *selected && current.topology().as_ref() == Some(desktop)
            }
        }
    }
}
