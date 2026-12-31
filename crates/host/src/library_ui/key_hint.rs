//! Present the configured Windows binding using the same syntax as panel navigation.
use gpui_kit::{App, Div, Keystroke, OperatingSystem, component::ActiveTheme, div, prelude::*};

use lesportal_ui::design;

pub(super) fn keycap(chord: &str, cx: &App) -> Div {
    let binding = chord.to_ascii_lowercase().replace('+', "-");
    let cap = div()
        .flex()
        .flex_shrink_0()
        .text_color(cx.theme().muted_foreground);
    match Keystroke::parse_with_os(&binding, OperatingSystem::Windows) {
        Ok(key) => cap.child(design::keycap(key, false, 1., cx)),
        Err(_) => design::key_fallback(cap).child(chord.to_owned()),
    }
}
