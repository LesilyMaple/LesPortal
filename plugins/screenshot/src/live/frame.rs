//! Non-interactive capture outline. An owned HWND per visible edge keeps the
//! backing buffers two pixels wide, even for selections spanning several screens.
use crate::{geometry::Area, native};
use gpui_kit::Hsla;
use std::{ptr::null_mut, sync::OnceLock};
use windows_sys::Win32::{
    Foundation::{ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, WPARAM},
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::*,
};

const CLASS: windows_sys::core::PCWSTR = windows_sys::w!("LesPortal.Screenshot.CaptureEdge");

fn colorref(color: Hsla) -> u32 {
    let color = color.to_rgb();
    u32::from_le_bytes([color.r, color.g, color.b, 0.].map(|v| (v * 255.).round() as u8))
}

fn for_each_edge(owner: HWND, mut visit: impl FnMut(HWND)) {
    unsafe {
        let mut edge = null_mut();
        loop {
            edge = FindWindowExW(null_mut(), edge, CLASS, null_mut());
            if edge.is_null() {
                break;
            }
            if GetWindow(edge, GW_OWNER) == owner {
                visit(edge);
            }
        }
    }
}

pub(super) fn set_color(owner: HWND, color: Hsla) {
    let brush = colorref(color);
    for_each_edge(owner, |edge| unsafe {
        SetWindowLongPtrW(edge, GWLP_USERDATA, brush as isize);
        InvalidateRect(edge, null_mut(), 0);
    });
}

/// The recorder has stopped. Keep its error window, with the outline hidden.
pub(super) fn hide(owner: HWND) {
    for_each_edge(owner, |edge| unsafe {
        ShowWindow(edge, SW_HIDE);
    });
}

unsafe extern "system" fn edge_proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        WM_ERASEBKGND => 1,
        WM_PAINT => unsafe {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            SetDCBrushColor(dc, GetWindowLongPtrW(hwnd, GWLP_USERDATA) as u32);
            FillRect(dc, &paint.rcPaint, GetStockObject(DC_BRUSH));
            EndPaint(hwnd, &paint);
            0
        },
        _ => unsafe { DefWindowProcW(hwnd, message, w, l) },
    }
}

pub(super) fn show(
    owner: HWND,
    region: Area,
    monitors: &[Area],
    color: Hsla,
) -> Result<(), String> {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    let instance = unsafe { GetModuleHandleW(null_mut()) };
    if !REGISTERED.get_or_init(|| unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(edge_proc),
            hInstance: instance,
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&class) != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS
    }) {
        return Err("无法创建采集边框".into());
    }
    let brush = colorref(color);
    let n = 2;
    let edges = [
        Area::new(region.x - n, region.y - n, region.w + 2 * n, n),
        Area::new(region.x - n, region.bottom(), region.w + 2 * n, n),
        Area::new(region.x - n, region.y, n, region.h),
        Area::new(region.right(), region.y, n, region.h),
    ];
    for edge in edges
        .into_iter()
        .flat_map(|edge| monitors.iter().filter_map(move |m| edge.intersect(*m)))
    {
        // Windows destroys the owned popup with its control bar, including a
        // partially created outline when the next edge fails to open.
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE
                    | WS_EX_LAYERED,
                CLASS,
                null_mut(),
                WS_POPUP,
                edge.x,
                edge.y,
                edge.w,
                edge.h,
                owner,
                null_mut(),
                instance,
                null_mut(),
            );
            if hwnd.is_null() {
                return Err("无法创建采集边框".into());
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, brush as isize);
            if SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA) == 0 {
                return Err("无法显示采集边框".into());
            }
            native::protect(hwnd);
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            UpdateWindow(hwnd);
        }
    }
    Ok(())
}
