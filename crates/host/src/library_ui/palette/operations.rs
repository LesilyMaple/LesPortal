//! Right-click and the configured menu key share one target.
use super::*;
use gpui_kit::{Div, Pixels, assets::IconName};

impl MenuAction {
    fn icon(self) -> IconName {
        match self {
            Self::Favorite => IconName::Star,
            Self::Parameters => IconName::SlidersHorizontal,
            Self::Rename => IconName::Pencil,
            Self::Bind => IconName::Keyboard,
            Self::Unbind => IconName::KeyboardOff,
        }
    }
}

impl Palette {
    fn menu_top(&self, height: Pixels, bottom: Pixels) -> Pixels {
        let inset = design::LIST_INSET.pixels();
        let row = result_row_height(self.text_scale);
        let handle = &self.scroll.0.borrow().base_handle;
        let viewport = handle.bounds();
        // UniformList applies Nearest during prepaint, after the menu's layout.
        // Use the same visible row edges now, including after a shorter refresh.
        let min_offset = (viewport.size.height - row * self.visible.len() as f32).min(px(0.));
        let offset = handle.offset().y.clamp(min_offset, px(0.));
        let top = offset + row * self.selected_index().unwrap_or_default() as f32;
        let y = viewport.top() + top.clamp(px(0.), (viewport.size.height - row).max(px(0.)));
        let below = y + row;
        let above = y - height;
        let last = (bottom - height).max(inset);
        if below <= last {
            below.max(inset)
        } else if above >= inset {
            above.min(last)
        } else {
            // A tall menu can overlap the row's trailing edge. Keep its title visible.
            last
        }
    }

    pub(super) fn operations(
        &self,
        current: MenuAction,
        error_height: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let items = self.menu_actions();
        let status = self.menu_registration_status(cx);
        let inset = design::LIST_INSET.pixels();
        let viewport = window.viewport_size();
        let bottom = viewport.height - inset - error_height;
        let line = design::CONTROL_HEIGHT
            .pixels()
            .max(design::AUXILIARY_LINE_HEIGHT * self.text_scale + design::ROW_PADDING_Y * 2.);
        let wanted = (line + design::COMPACT_INSET.pixels()) * items.len() as f32
            + inset * 2.
            + if status.is_some() { line } else { px(0.) };
        let height = wanted.min((bottom - inset).max(line));
        let width = (px(224.) * self.text_scale).min(viewport.width - inset * 4.);
        let top = self.menu_top(height, bottom);
        let mut actions = design::panel_menu(cx)
            .id("panel-menu-actions")
            .map(|menu| design::PanelEntrance::Actions.reveal(menu, window, cx))
            .flex_col()
            .flex_nowrap()
            .max_h(height)
            .w_full()
            .when(wanted > height || status.is_some(), |menu| {
                menu.pr(design::SCROLL_GUTTER)
            });
        for (action, label) in items {
            let key = action as usize;
            let button = design::option_button(("palette-operation", key), action == current, cx)
                .w_full()
                .h(line)
                .icon(kit_icon(action.icon()))
                .accessibility_label(label.clone())
                .tooltip(label.clone())
                .child(
                    design::auxiliary(Label::new(label), self.text_scale)
                        .min_w_0()
                        .flex_1()
                        .truncate(),
                )
                .disabled(self.busy())
                .when(matches!(action, MenuAction::Bind), |button| {
                    button.track_focus(&self.shortcut_focus)
                })
                .on_click(cx.listener(move |p, _, w, cx| p.apply_menu(action, w, cx)));
            // Each item is one direct scroll child, even in shortcut recording mode.
            actions = actions.child(
                div()
                    .id(("menu-item", key))
                    .w_full()
                    .flex_shrink_0()
                    .when(
                        matches!(action, MenuAction::Bind) && self.shortcut_recording.is_some(),
                        |target| {
                            target.on_mouse_down_out(
                                cx.listener(|p, _, w, cx| p.cancel_shortcut_recording(w, cx)),
                            )
                        },
                    )
                    .child(button),
            );
        }
        let content = ScrollContainer::tracked_vertical(
            "panel-menu",
            &self.menu_scroll,
            actions.children(status),
            cx,
        )
        .with_subtle_scrollbar();
        // Keep dismissal separate from the list so the same press cannot submit
        // the underlying command. The menu itself stays above this hit surface.
        let dismiss = div()
            .absolute()
            .inset_0()
            .occlude()
            .on_any_mouse_down(cx.listener(|p, _, w, cx| {
                cx.stop_propagation();
                if !p.busy() {
                    p.menu = None;
                    p.shortcut_recording = None;
                    p.restore_focus(w, cx);
                    cx.notify();
                }
            }));
        div().absolute().inset_0().child(dismiss).child(
            div()
                .absolute()
                .top(top)
                .right(design::CARD_PADDING)
                .w(width)
                .occlude()
                .child(content),
        )
    }
}
