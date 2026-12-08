use super::wheel_editor::{entry_title, position, scope_name, unavailable_title};
use super::*;
use crate::desktop::{WheelGeometry, WheelPoint};
use crate::main_style;
use gpui_kit::component::{Selectable, Sizable};
use gpui_kit::{Div, px};
use lesportal_ui::zh;

impl LibraryWindow {
    pub(super) fn wheel_preview(&self, cx: &mut Context<Self>) -> Div {
        let mut sources = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(Label::new(zh!("host.shell.wheelSource")));
        for scope in std::iter::once("").chain(
            self.state
                .wheel
                .slots
                .keys()
                .filter(|s| !s.is_empty())
                .map(String::as_str),
        ) {
            let name = scope.to_owned();
            sources = sources.child(
                main_style::button(format!("wheel-source-{scope}"))
                    .outline()
                    .small()
                    .selected(scope == self.preview_scope)
                    .toggled(scope == self.preview_scope)
                    .label(scope_name(scope).to_owned())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.preview_scope.clone_from(&name);
                        cx.notify();
                    })),
            );
        }
        // Logical coordinates; Windows scales the finished view with the rest of the window.
        const HALF: i32 = 148;
        let geometry = WheelGeometry {
            center: WheelPoint(HALF, HALF),
            radius: 114,
            dpi: 96,
            relocated: false,
        };
        let mut diagram = div().relative().size(px((2 * HALF) as f32)).flex_shrink_0();
        for radius in [geometry.radius, geometry.inner(), geometry.middle()] {
            let origin = px((HALF - radius) as f32);
            let fill = if self.surfaces.glass {
                (radius == geometry.radius).then_some(self.surfaces.list)
            } else {
                Some(cx.theme().group_box)
            };
            diagram = diagram.child(
                div()
                    .absolute()
                    .left(origin)
                    .top(origin)
                    .size(px((2 * radius) as f32))
                    .rounded_full()
                    .when_some(fill, |ring, color| ring.bg(color))
                    .border_1()
                    .border_color(cx.theme().border),
            );
        }
        let mut detail = div().flex().flex_col().gap_2().min_w(px(146.)).flex_1();
        for slot in 0..24 {
            let (binding, local) = self.state.wheel.effective(&self.preview_scope, slot);
            let resolved = binding.map(|b| self.state.wheel_entry(b));
            let available = matches!(resolved, Some(Ok(_)));
            let (name, failure) = match (binding, resolved) {
                (_, Some(Ok(entry))) => (entry_title(&entry), None),
                (Some(binding), Some(Err(reason))) => (
                    format!(
                        zh!("wheel.unavailable"),
                        unavailable_title(&self.state, binding)
                    ),
                    Some(reason),
                ),
                _ => (zh!("wheel.empty").to_owned(), None),
            };
            let origin = if self.preview_scope.is_empty() {
                zh!("wheel.scopeGlobal")
            } else if local {
                zh!("wheel.scopeLocal")
            } else {
                zh!("wheel.scopeInherited")
            };
            let selected = slot == self.preview_slot;
            let label = format!("{} · {} · {}", position(slot), name, origin);
            let offset = geometry.slot_offset(slot, 19);
            let marker = Button::new(("wheel-preview", slot as usize))
                .small()
                .outline()
                .size(px(28.))
                .rounded_full()
                .px_0()
                .selected(selected)
                .toggled(selected)
                .when(binding.is_some(), |button| {
                    button.text_color(if available {
                        cx.theme().primary
                    } else {
                        cx.theme().danger
                    })
                })
                .label(if slot < 16 {
                    (slot % 8 + 1).to_string()
                } else {
                    ["↑", "↗", "→", "↘", "↓", "↙", "←", "↖"][(slot % 8) as usize].to_owned()
                })
                .accessibility_label(label.clone())
                .tooltip(label)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.preview_slot = slot;
                    cx.notify();
                }));
            diagram = diagram.child(
                div()
                    .absolute()
                    .left(px((HALF + offset.0 - 14) as f32))
                    .top(px((HALF + offset.1 - 14) as f32))
                    .child(marker),
            );
            if selected {
                detail = detail
                    .child(Label::new(position(slot)).text_size(main_style::CARD_TITLE))
                    .child(Label::new(name))
                    .child(
                        Label::new(origin)
                            .text_size(main_style::AUXILIARY)
                            .text_color(cx.theme().muted_foreground),
                    );
                if let Some(reason) = failure {
                    detail = detail.child(
                        Label::new(reason)
                            .text_size(main_style::AUXILIARY)
                            .text_color(cx.theme().danger),
                    );
                }
            }
        }
        self.surfaces.card(cx)
            .child(sources)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_4()
                    .child(diagram)
                    .child(detail),
            )
            .child(
                Label::new(zh!("host.shell.wheelHelp"))
                    .text_size(main_style::AUXILIARY)
                    .text_color(cx.theme().muted_foreground),
            )
    }
}
