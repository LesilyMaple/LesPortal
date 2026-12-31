use gpui_kit::{App, Bounds, Pixels, Window, WindowBounds, WindowOptions, px, size};
use lesportal_ui::design;
pub(super) use lesportal_ui::foreground_window_handle as hwnd;
use windows_sys::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime},
    UI::WindowsAndMessaging::GetForegroundWindow,
};

pub(super) fn preview_width(screen: Pixels) -> Pixels {
    (screen * 0.27).clamp(px(268.), px(376.))
}

/// The popup host reports its work area in coordinates relative to the panel.
pub(super) fn preview_area(window: &Window, cx: &App) -> Bounds<Pixels> {
    let bounds = window.bounds();
    let work = window.display(cx).map_or(bounds, |d| d.visible_bounds());
    Bounds::new(work.origin - bounds.origin, work.size)
}

pub(super) struct PreviewSpace {
    pub right: bool,
    pub left: bool,
    pub base: Pixels,
    pub max_width: Pixels,
}

impl PreviewSpace {
    pub(super) fn new(work: Bounds<Pixels>, panel_width: Pixels) -> Self {
        let base = preview_width(work.size.width);
        let gap = design::PREVIEW_GAP.pixels();
        let right = work.right() - panel_width - gap;
        let left = -work.left() - gap;
        // Keep the same side for text and photos while scanning the list.
        let space = if right >= base { right } else { left };
        if space >= base {
            Self {
                right: right >= base,
                left: right < base,
                base,
                max_width: (space - design::CARD_PADDING.pixels()).max(base),
            }
        } else {
            let width = (panel_width.min(work.size.width) - design::LIST_INSET * 2.).max(px(1.));
            Self {
                right: false,
                left: false,
                base: px(376.).min(width),
                max_width: width,
            }
        }
    }
}

/// Keep the list's panorama sizing independent of the enlarged hover preview.
/// A popup moving between screens must not reflow the records under the mouse.
pub(super) fn row_preview_width(window: &Window, cx: &App) -> Pixels {
    let space = PreviewSpace::new(preview_area(window, cx), window.viewport_size().width);
    let padding = design::LIST_INSET * 2. + design::HAIRLINE * 2.;
    (space.max_width.min(px(520.)) - padding).max(px(1.))
}

pub(super) fn history_options(cx: &App) -> WindowOptions {
    let mut options = lesportal_ui::pointer_window_options(
        size(px(768.), px(624.)),
        lesportal_ui::PointerPlacement::UpperSixth,
        cx,
    );
    // Leave room up front so a hover never moves the history under the pointer.
    if let Some(WindowBounds::Windowed(bounds)) = &mut options.window_bounds
        && let Some(display) = options.display_id.and_then(|id| cx.find_display(id))
    {
        let work = display.visible_bounds();
        let margin = design::CARD_PADDING.pixels();
        let room = |available: Pixels| (available - margin * 2.).max(px(0.));
        bounds.size.width = bounds.size.width.min(room(work.size.width).max(px(380.)));
        bounds.size.height = bounds.size.height.min(room(work.size.height).max(px(300.)));
        let right =
            work.right() - margin - design::PREVIEW_GAP.pixels() - preview_width(work.size.width);
        let beside = right - work.left() - margin;
        // Prefer a readable panel with a preview above/below to squeezing
        // the content and timestamp into a narrow strip on small displays.
        if beside >= px(600.) {
            bounds.size.width = bounds.size.width.min(beside);
            bounds.origin.x = bounds.origin.x.min(right - bounds.size.width);
        } else {
            bounds.origin.x = work.left() + (work.size.width - bounds.size.width) / 2.;
        }
        let free = work.size.height - bounds.size.height;
        bounds.origin.y = work.top() + (work.size.height / 6.).min((free - margin).max(free / 2.));
    }
    options
}

pub(super) fn is_foreground(window: &Window) -> bool {
    let handle = hwnd(window);
    handle != 0 && unsafe { GetForegroundWindow() } as usize as u64 == handle
}

fn local_stamp(ms: i64) -> Option<SYSTEMTIME> {
    let ticks = u64::try_from(ms)
        .ok()
        .and_then(|n| n.checked_mul(10_000))
        .and_then(|n| n.checked_add(116_444_736_000_000_000))?;
    let time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        if FileTimeToSystemTime(&time, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0
        {
            return None;
        }
    }
    Some(local)
}

fn full_time(local: SYSTEMTIME) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute
    )
}

pub(super) fn local_time(ms: i64) -> String {
    local_stamp(ms)
        .map(full_time)
        .unwrap_or_else(|| "未知".into())
}

fn calendar_day(local: SYSTEMTIME) -> Option<u64> {
    let midnight = SYSTEMTIME {
        wYear: local.wYear,
        wMonth: local.wMonth,
        wDay: local.wDay,
        ..Default::default()
    };
    let mut file = FILETIME::default();
    // Convert the civil date alone so a DST change does not alter the day difference.
    if unsafe { SystemTimeToFileTime(&midnight, &mut file) } == 0 {
        return None;
    }
    let ticks = (u64::from(file.dwHighDateTime) << 32) | u64::from(file.dwLowDateTime);
    Some(ticks / 864_000_000_000)
}

pub(super) fn relative_time(ms: i64) -> String {
    let now = crate::data::now_ms();
    let elapsed = now.saturating_sub(ms);
    if (0..60_000).contains(&elapsed) {
        return "刚刚".into();
    }
    if (60_000..3_600_000).contains(&elapsed) {
        return format!("{} 分钟前", elapsed / 60_000);
    }
    let Some(local) = local_stamp(ms) else {
        return "未知".into();
    };
    let age = local_stamp(now)
        .and_then(calendar_day)
        .and_then(|today| today.checked_sub(calendar_day(local)?));
    match age {
        Some(0) if elapsed >= 0 => format!("{} 小时前", elapsed / 3_600_000),
        Some(1) => format!("昨天 {:02}:{:02}", local.wHour, local.wMinute),
        Some(days @ 2..=6) => format!("{days} 天前"),
        _ => format!("{:04}-{:02}-{:02}", local.wYear, local.wMonth, local.wDay),
    }
}
