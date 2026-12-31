use super::*;
use crate::main_style;
use gpui_kit::Div;
use lesportal_ui::{design, system_text_scale, zh};
use std::ops::Range;

pub(super) fn named_config_page(
    requested: usize,
    total: usize,
    buttons: [&'static str; 2],
    set_page: fn(&mut LibraryWindow, usize),
    cx: &mut Context<LibraryWindow>,
) -> (Range<usize>, Option<Div>) {
    const PAGE_SIZE: usize = 25;
    let pages = total.div_ceil(PAGE_SIZE);
    let current = requested.min(pages.saturating_sub(1));
    let start = current * PAGE_SIZE;
    let end = (start + PAGE_SIZE).min(total);
    if pages <= 1 {
        return (start..end, None);
    }

    let scale = system_text_scale();
    let mut navigation = design::actions().child(design::muted(
        format!(
            zh!("library.configPage"),
            first = start + 1,
            last = end,
            total = total,
        ),
        scale,
        cx,
    ));
    for (id, label, page) in [
        (
            buttons[0],
            zh!("library.pagePrevious"),
            current.checked_sub(1),
        ),
        (
            buttons[1],
            zh!("library.pageNext"),
            (current + 1 < pages).then_some(current + 1),
        ),
    ] {
        navigation = navigation.child(
            main_style::button(id)
                .outline()
                .label(label)
                .disabled(page.is_none())
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some(page) = page {
                        set_page(view, page);
                        cx.notify();
                    }
                })),
        );
    }
    (start..end, Some(navigation))
}
