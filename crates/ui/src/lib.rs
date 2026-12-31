//! Shared GPUI Kit presentation for the Host and standalone window template.
::core::include!(::core::concat!(::core::env!("OUT_DIR"), "/strings.rs"));

// Host, plugin processes and generated window projects share the same backend.
const _: () = assert!(gpui_kit::GPUI_FAST);

#[cfg(windows)]
pub mod application_icon;
mod compact;
pub mod design;
#[cfg(windows)]
mod foreground;
#[cfg(windows)]
mod icons;
mod input;
#[cfg(windows)]
mod layered_bitmap;
#[cfg(windows)]
pub use icons::{
    IconAppearance, IconCatalog, IconChoice, IconColors, IconEntry, IconEvent, IconHistory,
    IconPaint, IconPicker, IconPreset, IconRgb, IconStyle, IconSurface, IconView, MAX_ICON_BYTES,
    ScriptIcon, ScriptIconChange, ScriptIconSnapshot, ScriptIconUpdate, kit_icon,
};
#[cfg(windows)]
mod material;
mod scroll;
mod surface;
mod titlebar;
#[cfg(windows)]
mod transient_hint;
pub use compact::{
    CompactButtonStyle, CompactControlSize, MAIN_CONTROL_RADIUS, PANEL_CONTROL_RADIUS,
    compact_button, main_window_button,
};
#[cfg(windows)]
pub use foreground::{
    PointerPlacement, foreground_window_handle, pointer_display, pointer_window_options,
    request_window_foreground,
};
pub use input::Input;
#[cfg(windows)]
pub use layered_bitmap::LayeredBitmap;
#[cfg(windows)]
pub use material::{
    CapturePopupMask, HandoffFrame, WheelBackdrop, set_window_temporarily_topmost,
    use_solid_surface, wheel_backdrop_inset,
};
pub use scroll::ScrollContainer;
pub use surface::ReadingSurface;
pub use titlebar::{
    begin_floating_drag, floating_header, open_floating_window, open_window,
    open_window_with_caption, toggle_maximized,
};
#[cfg(windows)]
pub use transient_hint::{HintError, TransientHint};

/// Native Windows build used when selecting supported desktop window behavior.
#[cfg(windows)]
pub fn windows_build_number() -> u32 {
    material::build_number()
}

/// Secondary text on reading surfaces, independent of the Kit rem scale.
pub const SECONDARY_TEXT_SIZE: gpui_kit::Pixels = design::CAPTION;
pub const RESULT_ROW_HEIGHT: gpui_kit::Pixels = design::PANEL_RESULT_HEIGHT.pixels();

/// User-configured text scaling, separate from the monitor's display scale.
pub fn system_text_scale() -> f32 {
    #[cfg(windows)]
    if let Ok(scale) = windows::UI::ViewManagement::UISettings::new()
        .and_then(|settings| settings.TextScaleFactor())
    {
        return design::runtime::observe_system_scale(scale as f32);
    }
    design::runtime::last_system_scale()
}

use gpui_kit::{
    App, Hsla, Window, WindowBackgroundAppearance,
    component::{Theme, ThemeMode, ThemeSet},
};
use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

/// Display a startup diagnostic before there is a GPUI window to host a prompt.
#[cfg(windows)]
pub fn show_startup_error(message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

    let text: Vec<_> = message.encode_utf16().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            windows_sys::w!("LesPortal"),
            MB_OK | MB_ICONERROR,
        )
    };
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Mode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaterialPreference {
    Solid,
    Frosted,
    Gaussian,
}

impl Default for MaterialPreference {
    fn default() -> Self {
        // Preserve the previous appearance of a fresh install or a legacy glass:true file.
        #[cfg(windows)]
        if material::build_number() >= 22000 {
            return Self::Gaussian;
        }
        Self::Frosted
    }
}

/// The rendering state of one window, independent of the saved preference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaterialStatus {
    Solid,
    Frosted,
    Gaussian(u8),
    Preparing,
    TransparencyDisabled,
    FallbackFrosted,
    FallbackSolid,
}

impl MaterialStatus {
    pub fn label(self) -> String {
        match self {
            Self::Gaussian(sigma_dip) => format!(zh!("material.bound"), sigma_dip),
            Self::Frosted | Self::FallbackFrosted => zh!("material.system").to_owned(),
            Self::Preparing => zh!("material.preparing").to_owned(),
            Self::Solid | Self::TransparencyDisabled | Self::FallbackSolid => {
                zh!("material.solid").to_owned()
            }
        }
    }

    pub fn reason(self) -> Option<&'static str> {
        match self {
            Self::TransparencyDisabled => Some(zh!("material.transparencyDisabled")),
            Self::FallbackFrosted => Some(zh!("material.gaussianUnavailable")),
            Self::FallbackSolid => Some(zh!("material.effectUnavailable")),
            _ => None,
        }
    }
}

pub fn window_material_status(window: &Window) -> MaterialStatus {
    #[cfg(windows)]
    {
        material::status(window)
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        MaterialStatus::Solid
    }
}

/// Tint already composited over the native backdrop, if one is applied to this window.
pub fn window_backdrop_tint(window: &Window, cx: &App) -> Option<Hsla> {
    #[cfg(windows)]
    {
        let dark = Theme::global(cx).mode.is_dark();
        match material::applied_background(window)? {
            WindowBackgroundAppearance::Transparent => Some(gaussian_edge_tint(dark)),
            WindowBackgroundAppearance::Blurred => Some(frosted_tint(
                dark,
                Appearance::current().frosted_opacity_percent,
            )),
            _ => None,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (window, cx);
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Appearance {
    pub mode: Mode,
    pub material: MaterialPreference,
    pub gaussian_sigma_dip: u8,
    pub frosted_opacity_percent: u8,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            mode: Mode::System,
            material: MaterialPreference::default(),
            gaussian_sigma_dip: Self::DEFAULT_GAUSSIAN_SIGMA_DIP,
            frosted_opacity_percent: Self::DEFAULT_FROSTED_OPACITY_PERCENT,
        }
    }
}

thread_local! {
    static CURRENT: Cell<Appearance> = Cell::new(Appearance::default());
    static TRANSPARENCY: Cell<Option<bool>> = const { Cell::new(None) };
    static LOCAL_REVISION: Cell<u64> = const { Cell::new(0) };
    static GLASS: Cell<bool> = const { Cell::new(false) };
}

impl Appearance {
    pub const MIN_GAUSSIAN_SIGMA_DIP: u8 = design::window_tokens::MIN_GAUSSIAN_SIGMA_DIP;
    pub const DEFAULT_GAUSSIAN_SIGMA_DIP: u8 = design::window_tokens::DEFAULT_GAUSSIAN_SIGMA_DIP;
    pub const MAX_GAUSSIAN_SIGMA_DIP: u8 = design::window_tokens::MAX_GAUSSIAN_SIGMA_DIP;

    pub const MIN_FROSTED_OPACITY_PERCENT: u8 = design::window_tokens::MIN_FROSTED_OPACITY_PERCENT;
    pub const DEFAULT_FROSTED_OPACITY_PERCENT: u8 =
        design::window_tokens::DEFAULT_FROSTED_OPACITY_PERCENT;
    pub const MAX_FROSTED_OPACITY_PERCENT: u8 = design::window_tokens::MAX_FROSTED_OPACITY_PERCENT;

    pub fn current() -> Self {
        CURRENT.get()
    }

    pub fn read(path: &Path) -> Option<Self> {
        Self::decode(&fs::read(path).ok()?)
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
        let mode = match value["mode"].as_str()? {
            "system" => Mode::System,
            "light" => Mode::Light,
            "dark" => Mode::Dark,
            _ => return None,
        };
        let material = match value["material"].as_str() {
            Some("solid") => MaterialPreference::Solid,
            Some("frosted") => MaterialPreference::Frosted,
            Some("gaussian") => MaterialPreference::Gaussian,
            _ => match value["glass"].as_bool()? {
                true => MaterialPreference::default(),
                false => MaterialPreference::Solid,
            },
        };
        let setting = |key: &str, min: u8, max: u8, default: u8| {
            value[key]
                .as_i64()
                .map_or(default, |n| n.clamp(min.into(), max.into()) as u8)
        };
        Some(Self {
            mode,
            material,
            gaussian_sigma_dip: setting(
                "gaussian_sigma_dip",
                Self::MIN_GAUSSIAN_SIGMA_DIP,
                Self::MAX_GAUSSIAN_SIGMA_DIP,
                Self::DEFAULT_GAUSSIAN_SIGMA_DIP,
            ),
            frosted_opacity_percent: setting(
                "frosted_opacity_percent",
                Self::MIN_FROSTED_OPACITY_PERCENT,
                Self::MAX_FROSTED_OPACITY_PERCENT,
                Self::DEFAULT_FROSTED_OPACITY_PERCENT,
            ),
        })
    }

    pub fn json(self) -> serde_json::Value {
        let mode = match self.mode {
            Mode::System => "system",
            Mode::Light => "light",
            Mode::Dark => "dark",
        };
        let material = match self.material {
            MaterialPreference::Solid => "solid",
            MaterialPreference::Frosted => "frosted",
            MaterialPreference::Gaussian => "gaussian",
        };
        // Plugins built against earlier SDK versions still consume the boolean.
        serde_json::json!({
            "mode": mode, "material": material, "glass": self.material != MaterialPreference::Solid,
            "gaussian_sigma_dip": self.gaussian_sigma_dip,
            "frosted_opacity_percent": self.frosted_opacity_percent,
        })
    }

    pub fn apply(self, cx: &mut App) {
        LOCAL_REVISION.set(LOCAL_REVISION.get().wrapping_add(1));
        self.apply_resolved(
            cx,
            TRANSPARENCY
                .get()
                .unwrap_or_else(system_allows_transparency),
        );
    }

    fn apply_resolved(self, cx: &mut App, transparency: bool) {
        TRANSPARENCY.set(Some(transparency));
        let mode = match self.mode {
            Mode::System => ThemeMode::from(cx.window_appearance()),
            Mode::Light => ThemeMode::Light,
            Mode::Dark => ThemeMode::Dark,
        };
        let glass = self.material != MaterialPreference::Solid && transparency;
        let previous = CURRENT.replace(self);
        let material_changed = GLASS.replace(glass) != glass;
        // Kit paints its own root behind every view. The view itself supplies
        // the final client surface, including an opaque fallback per HWND.
        let alpha = if glass { 0.0 } else { 1.0 };
        let theme_changed = previous.mode != self.mode
            || material_changed
            || Theme::global(cx).mode != mode
            || Theme::global(cx).background.a != alpha;
        if theme_changed {
            Theme::change(mode, None, cx);
        }
        // Native overlays observe the Kit theme on the app thread, including changes
        // to material strength while the main window is hidden.
        if theme_changed || previous != self {
            Theme::update(cx, |t| t.colors.background.a = alpha);
        }
    }
}

pub fn window_background() -> WindowBackgroundAppearance {
    // Start solid until the native layer for this particular HWND is ready.
    WindowBackgroundAppearance::Opaque
}

#[cfg(windows)]
pub use design::window_tokens::frosted_tint;

#[cfg(windows)]
pub fn gaussian_edge_tint(dark: bool) -> Hsla {
    material::edge_tint(dark).into()
}

/// Configure the native backdrop and return the outermost GPUI surface color.
/// [`window_backdrop_tint`] lets content painted above it account for the applied tint.
pub fn window_surface(window: &mut Window, cx: &App) -> Hsla {
    let theme = Theme::global(cx);
    let solid = theme.background.alpha(1.0);
    #[cfg(windows)]
    {
        let dark = theme.mode.is_dark();
        let prefs = Appearance::current();
        match material::configure(
            window,
            prefs.material,
            GLASS.get(),
            dark,
            prefs.gaussian_sigma_dip,
        ) {
            // The sibling compositor has already drawn the luminosity and tint layers.
            WindowBackgroundAppearance::Transparent => solid.alpha(0.0),
            WindowBackgroundAppearance::Blurred => {
                frosted_tint(dark, prefs.frosted_opacity_percent)
            }
            _ => solid,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        solid
    }
}

/// Plugins read only the shared appearance document. No user input or task data is exchanged here.
pub fn watch_appearance(path: Option<PathBuf>, cx: &mut App) {
    when_appearance_ready(path, cx, |_| {});
}

/// Initialize new windows with their saved theme, then follow external changes.
pub fn when_appearance_ready(
    path: Option<PathBuf>,
    cx: &mut App,
    ready: impl FnOnce(&mut App) + 'static,
) {
    design::runtime::check_contract();
    #[cfg(windows)]
    cx.on_app_quit(|_| async { material::retire_window_surfaces() })
        .detach();
    let set: ThemeSet =
        serde_json::from_str(include_str!("../resources/lesportal-pane-theme.json"))
            .expect("embedded LesPortal theme must be valid");
    Theme::update(cx, |theme| {
        for config in set.themes {
            if config.mode.is_dark() {
                theme.dark_theme = Rc::new(config);
            } else {
                theme.light_theme = Rc::new(config);
            }
        }
    });
    Theme::change(Theme::global(cx).mode, None, cx);
    let mut ready = Some(ready);
    cx.spawn(async move |cx| {
        let mut previous = None;
        loop {
            let revision = LOCAL_REVISION.get();
            let path = path.clone();
            let (stamp, appearance, transparency) = cx
                .background_executor()
                .spawn(async move {
                    let (stamp, appearance) = read_changed(path.as_deref(), previous);
                    (stamp, appearance, system_allows_transparency())
                })
                .await;
            cx.update(|cx| {
                // A local commit may have won while this background read was in flight.
                let appearance = if LOCAL_REVISION.get() == revision {
                    previous = stamp;
                    appearance
                } else {
                    previous = None;
                    None
                };
                appearance
                    .unwrap_or_else(Appearance::current)
                    .apply_resolved(cx, transparency);
                if let Some(ready) = ready.take() {
                    ready(cx);
                }
                #[cfg(windows)]
                if material::take_native_change() {
                    cx.refresh_windows();
                }
            });
            cx.background_executor().timer(Duration::from_secs(1)).await;
        }
    })
    .detach();
}

type FileStamp = (std::time::SystemTime, Option<std::time::SystemTime>, u64);

fn read_changed(
    path: Option<&Path>,
    previous: Option<FileStamp>,
) -> (Option<FileStamp>, Option<Appearance>) {
    let Some(path) = path else {
        return (None, None);
    };
    let stamp = file_stamp(path);
    let Some((modified, _, _)) = stamp else {
        return (None, None);
    };
    // Portable volumes may round timestamps to whole seconds. Two equal-size
    // replacements in the same tick must still converge to the last setting.
    let recent_coarse_write = modified
        .duration_since(std::time::UNIX_EPOCH)
        .is_ok_and(|t| t.subsec_nanos() % 10_000_000 == 0)
        && modified
            .elapsed()
            .is_ok_and(|age| age <= Duration::from_secs(3));
    if stamp == previous && !recent_coarse_write {
        return (stamp, None);
    }
    // Retry temporary sharing violations or an atomic replacement during the read.
    // A stable but invalid document is retried when it is next edited.
    match fs::read(path) {
        Ok(bytes) if file_stamp(path) == stamp => (stamp, Appearance::decode(&bytes)),
        _ => (previous, None),
    }
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = fs::metadata(path).ok()?;
    Some((
        metadata.modified().ok()?,
        metadata.created().ok(),
        metadata.len(),
    ))
}

#[cfg(windows)]
fn system_allows_transparency() -> bool {
    use windows_sys::Win32::{
        Foundation::ERROR_SUCCESS,
        Graphics::Dwm::DwmIsCompositionEnabled,
        System::{
            Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        },
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            WindowsAndMessaging::{
                GetSystemMetrics, SM_REMOTESESSION, SPI_GETHIGHCONTRAST, SystemParametersInfoW,
            },
        },
    };
    unsafe {
        let mut composition = 0;
        let mut power = SYSTEM_POWER_STATUS::default();
        let mut contrast = HIGHCONTRASTW {
            cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        if GetSystemMetrics(SM_REMOTESESSION) != 0
            || (GetSystemPowerStatus(&mut power) != 0 && power.SystemStatusFlag == 1)
            || DwmIsCompositionEnabled(&mut composition) < 0
            || composition == 0
            || SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                contrast.cbSize,
                (&raw mut contrast).cast(),
                0,
            ) == 0
            || contrast.dwFlags & HCF_HIGHCONTRASTON != 0
        {
            return false;
        }
        let mut enabled = 0u32;
        let mut size = 4;
        RegGetValueW(
            HKEY_CURRENT_USER,
            windows_sys::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            windows_sys::w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut enabled).cast(),
            &mut size,
        ) == ERROR_SUCCESS
            && enabled != 0
    }
}
#[cfg(not(windows))]
fn system_allows_transparency() -> bool {
    false
}
