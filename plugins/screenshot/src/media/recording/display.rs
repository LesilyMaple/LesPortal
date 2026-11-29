use crate::geometry::Area;
use windows_sys::Win32::{
    Foundation::POINT,
    Graphics::Gdi::{
        DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICEW, EnumDisplayDevicesW, GetMonitorInfoW,
        MONITOR_DEFAULTTONULL, MONITORINFOEXW, MonitorFromPoint,
    },
    UI::WindowsAndMessaging::EDD_GET_DEVICE_INTERFACE_NAME,
};

/// The desktop rectangle and monitor interfaces that supplied the frozen image.
/// GDI display names and DXGI output indices can be reassigned on a hot-plug.
#[derive(Clone, PartialEq, Eq)]
pub struct RecordingDisplay {
    pub bounds: Area,
    devices: Vec<Vec<u16>>,
}

impl RecordingDisplay {
    pub fn snapshot(bounds: Area) -> Option<Self> {
        let point = POINT {
            x: bounds.x + bounds.w / 2,
            y: bounds.y + bounds.h / 2,
        };
        let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONULL) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if monitor.is_null() || unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) } == 0 {
            return None;
        }
        let r = info.monitorInfo.rcMonitor;
        if bounds != Area::new(r.left, r.top, r.right - r.left, r.bottom - r.top) {
            return None;
        }
        let mut devices = Vec::new();
        for index in 0.. {
            let mut device = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            if unsafe {
                EnumDisplayDevicesW(
                    info.szDevice.as_ptr(),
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
                if len == 0 {
                    return None;
                }
                devices.push(device.DeviceID[..len].to_vec());
            }
        }
        devices.sort_unstable();
        (!devices.is_empty()).then_some(Self { bounds, devices })
    }
}
