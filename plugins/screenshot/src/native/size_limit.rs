use gpui_kit::Window;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        HiDpi::GetDpiForWindow,
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{MINMAXINFO, WM_GETMINMAXINFO, WM_NCDESTROY},
    },
};

pub fn limit_window_height(window: &Window, max_dip: u32) -> Result<(), String> {
    // GPUI provides the minimum window size. WPF's resizable QR card also has a maximum height.
    let hwnd = super::hwnd(window);
    if hwnd.is_null()
        || unsafe { SetWindowSubclass(hwnd, Some(limit_height), 1, max_dip as usize) } == 0
    {
        return Err("无法设置二维码窗口的最大高度".into());
    }
    Ok(())
}

unsafe extern "system" fn limit_height(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    max_dip: usize,
) -> LRESULT {
    unsafe {
        if msg == WM_NCDESTROY {
            RemoveWindowSubclass(hwnd, Some(limit_height), id);
        }
        let result = DefSubclassProc(hwnd, msg, wparam, lparam);
        if msg == WM_GETMINMAXINFO && lparam != 0 {
            let info = &mut *(lparam as *mut MINMAXINFO);
            let dpi = GetDpiForWindow(hwnd);
            let height = ((max_dip as u32 * if dpi == 0 { 96 } else { dpi } + 48) / 96) as i32;
            let limit = |y: i32| if y > 0 { y.min(height) } else { height };
            info.ptMaxTrackSize.y = limit(info.ptMaxTrackSize.y);
            info.ptMaxSize.y = limit(info.ptMaxSize.y);
        }
        result
    }
}
