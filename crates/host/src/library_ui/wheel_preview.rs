use super::wheel_board::{BoardEvent, SlotInfo, describe_slots, render_board};
use super::wheel_editor::{position, scope_name};
use super::*;
use crate::main_style;
use gpui_kit::{
    Axis, Div, FocusHandle, FontWeight, KeyDownEvent, ScrollHandle,
    component::{
        list::ListItem,
        menu::{DropdownMenu, PopupMenuItem},
    },
    px,
};
use lesportal_ui::zh;

const RINGS: [&str; 3] = [
    zh!("wheel.inner"),
    zh!("wheel.outer"),
    zh!("wheel.overview.extension"),
];
const DIRECTIONS: [&str; 8] = [
    zh!("wheel.up"),
    zh!("wheel.upRight"),
    zh!("wheel.right"),
    zh!("wheel.downRight"),
    zh!("wheel.down"),
    zh!("wheel.downLeft"),
    zh!("wheel.left"),
    zh!("wheel.upLeft"),
];

pub(super) fn wheel_button(
    id: impl Into<gpui_kit::ElementId>,
    label: impl Into<gpui_kit::SharedString>,
    scale: f32,
) -> Button {
    let label = label.into();
    main_style::button(id)
        .h(main_style::CONTROL_HEIGHT * scale)
        .accessibility_label(label.clone())
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(main_style::AUXILIARY * scale)
                .child(label),
        )
}

pub(super) struct Overview {
    width: Option<gpui_kit::Pixels>,
    show_list: bool,
    rings: [FocusHandle; 3],
    rows: [FocusHandle; 8],
    scroll: Entity<ScrollHandle>,
}

impl Overview {
    pub(super) fn new(cx: &mut Context<LibraryWindow>) -> Self {
        Self {
            width: None,
            show_list: false,
            rings: std::array::from_fn(|_| cx.focus_handle()),
            rows: std::array::from_fn(|_| cx.focus_handle()),
            scroll: cx.new(|_| ScrollHandle::new()),
        }
    }
}

impl LibraryWindow {
    fn select_preview_slot(&mut self, slot: u8, window: &Window, cx: &mut Context<Self>) {
        self.preview_slot = slot;
        ScrollContainer::cancel(window, cx);
        self.wheel_overview
            .scroll
            .read(cx)
            .scroll_to_item(usize::from(slot % 8));
        cx.notify();
    }

    fn wheel_source_bar(&self, slots: &[SlotInfo], cx: &mut Context<Self>) -> Div {
        let owner = cx.weak_entity();
        let scope = self.preview_scope.clone();
        let scopes: Vec<_> = std::iter::once(String::new())
            .chain(
                self.state
                    .wheel
                    .slots
                    .keys()
                    .filter(|s| !s.is_empty())
                    .cloned(),
            )
            .collect();
        let scale = self.manager.text_scale;
        let muted = cx.theme().muted_foreground;
        let mut counts = vec![format!(
            zh!("wheel.overview.configured"),
            slots.iter().filter(|s| s.binding.is_some()).count()
        )];
        let overrides = slots.iter().filter(|s| s.local).count();
        if !scope.is_empty() && overrides > 0 {
            counts.push(format!(zh!("wheel.overview.overrides"), overrides));
        }
        let unavailable = slots.iter().filter(|s| s.unavailable.is_some()).count();
        if unavailable > 0 {
            counts.push(format!(zh!("wheel.overview.unavailable"), unavailable));
        }
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(Label::new(zh!("wheel.overview.source")).text_size(main_style::BODY * scale))
            .child(
                wheel_button("wheel-overview-scope", scope_name(&scope).to_owned(), scale)
                    .outline()
                    .dropdown_caret(true)
                    .max_w(px(256.))
                    .accessibility_label(format!(
                        "{} · {}",
                        zh!("wheel.overview.source"),
                        scope_name(&scope)
                    ))
                    .dropdown_menu(move |mut menu, _, _| {
                        for key in &scopes {
                            let view = owner.clone();
                            let key = key.clone();
                            menu = menu.item(
                                PopupMenuItem::new(scope_name(&key).to_owned())
                                    .checked(scope == key)
                                    .on_click(move |_, _, app| {
                                        let _ = view.update(app, |v, cx| {
                                            v.preview_scope.clone_from(&key);
                                            cx.notify();
                                        });
                                    }),
                            );
                        }
                        menu
                    }),
            )
            .child(
                Label::new(counts.join(" · "))
                    .text_size(main_style::AUXILIARY * scale)
                    .text_color(muted),
            )
    }

    fn preview_ring_bar(&self, same_origin: Option<&'static str>, cx: &mut Context<Self>) -> Div {
        let ring = self.preview_slot / 8;
        let scale = self.manager.text_scale;
        let mut bar = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_1()
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, win, cx| {
                if e.keystroke.modifiers != Default::default() {
                    return;
                }
                let ring = v.preview_slot / 8;
                let next = match e.keystroke.key.as_str() {
                    "left" => (ring + 2) % 3,
                    "right" => (ring + 1) % 3,
                    _ => return,
                };
                v.select_preview_slot(next * 8 + v.preview_slot % 8, win, cx);
                v.wheel_overview.rings[usize::from(next)].focus(win, cx);
                win.prevent_default();
                cx.stop_propagation();
            }));
        for (i, name) in RINGS.iter().enumerate() {
            let active = usize::from(ring) == i;
            let next_ring = i as u8;
            bar = bar.child(
                wheel_button(("preview-ring", i), *name, scale)
                    .outline()
                    .selected(active)
                    .toggled(active)
                    .track_focus(&self.wheel_overview.rings[i])
                    .tab_stop(active)
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.select_preview_slot(next_ring * 8 + v.preview_slot % 8, w, cx);
                    })),
            );
        }
        bar.when_some(same_origin, |bar, origin| {
            bar.child(
                Label::new(origin)
                    .text_size(main_style::AUXILIARY * scale)
                    .text_color(cx.theme().muted_foreground),
            )
        })
    }

    fn preview_index(&self, slots: &[SlotInfo], cx: &mut Context<Self>) -> Div {
        let scale = self.manager.text_scale;
        let start = usize::from(self.preview_slot / 8) * 8;
        let ring = &slots[start..start + 8];
        let mut origins = ring
            .iter()
            .filter(|s| s.binding.is_some() || s.local)
            .map(|s| s.local);
        let first = origins.next();
        let mixed = first.is_some_and(|source| origins.any(|local| local != source));
        let common = if self.preview_scope.is_empty() || mixed {
            None
        } else {
            first.map(|local| {
                if local {
                    zh!("wheel.overview.allLocal")
                } else {
                    zh!("wheel.overview.allInherited")
                }
            })
        };
        let mut rows = div()
            .id("preview-direction-rows")
            .role(gpui_kit::Role::ListBox)
            .aria_label(RINGS[usize::from(self.preview_slot / 8)])
            .flex()
            .flex_col()
            .min_w_0()
            .max_h(px(288.) * scale)
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .track_scroll(self.wheel_overview.scroll.read(cx));
        for info in ring {
            let slot = info.slot;
            let index = usize::from(slot % 8);
            let chosen = slot == self.preview_slot;
            let title = if info.unavailable.is_some() { format!(zh!("wheel.unavailable"), info.title) } else { info.title.clone() };
            let mut text = div().min_w_0().flex_1().flex().flex_col().child(
                Label::new(title.clone())
                    .truncate()
                    .text_size(main_style::BODY * scale)
                    .when(chosen, |l| l.font_weight(FontWeight::SEMIBOLD))
                    .when(info.unavailable.is_some(), |l| {
                        l.text_color(cx.theme().danger)
                    }),
            );
            if mixed && (info.binding.is_some() || info.local) {
                text = text.child(
                    Label::new(info.origin)
                        .text_size(main_style::AUXILIARY * scale)
                        .text_color(cx.theme().muted_foreground),
                );
            }
            let row = ListItem::new(("preview-direction", index))
                .min_w_0()
                .w_full()
                .flex_shrink_0()
                .min_h(px(32.) * scale)
                .px_1()
                .py_0()
                .rounded(main_style::CONTROL_RADIUS)
                .border_2()
                .border_color(cx.theme().transparent)
                .track_focus(&self.wheel_overview.rows[index].clone().tab_stop(chosen))
                .focus(|s| s.border_color(cx.theme().ring))
                .role(gpui_kit::Role::ListBoxOption)
                .aria_selected(chosen)
                .selected(chosen)
                .accessibility_label(format!(
                    "{} · {} · {} · {}{}",
                    scope_name(&self.preview_scope),
                    position(slot),
                    title,
                    info.origin,
                    info.unavailable
                        .as_ref()
                        .map_or(String::new(), |reason| format!(" · {reason}"))
                ))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Label::new(DIRECTIONS[index])
                                .w(px(54.) * scale)
                                .flex_shrink_0()
                                .text_size(main_style::AUXILIARY * scale),
                        )
                        .child(text)
                        .when(chosen, |r| {
                            r.child(
                                gpui_kit::component::Icon::default()
                                    .path("icons/check.svg")
                                    .size_4()
                                    .text_color(cx.theme().ring),
                            )
                        }),
                )
                .on_click(cx.listener(move |v, _, w, cx| {
                    v.select_preview_slot(slot, w, cx);
                    v.wheel_overview.rows[index].focus(w, cx);
                }))
                .on_key_down(cx.listener(move |v, e: &KeyDownEvent, w, cx| {
                    if e.keystroke.modifiers != Default::default() {
                        return;
                    }
                    let next = match e.keystroke.key.as_str() {
                        "up" => slot / 8 * 8 + (slot % 8).saturating_sub(1),
                        "down" => slot / 8 * 8 + (slot % 8 + 1).min(7),
                        "enter" | "space" => slot,
                        _ => return,
                    };
                    v.select_preview_slot(next, w, cx);
                    v.wheel_overview.rows[usize::from(next % 8)].focus(w, cx);
                    w.prevent_default();
                    cx.stop_propagation();
                }));
            rows = rows.child(row);
        }
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                Label::new(zh!("wheel.overview.commands"))
                    .text_size(main_style::CARD_TITLE * scale),
            )
            .child(self.preview_ring_bar(common, cx))
            .child(
                ScrollContainer::tracked(
                    "preview-direction-viewport",
                    Axis::Vertical,
                    &self.wheel_overview.scroll,
                    rows.pr(SCROLLBAR_GUTTER),
                )
                .with_scrollbar(),
            )
    }

    fn preview_summary(&self, info: &SlotInfo, cx: &mut Context<Self>) -> Div {
        let scale = self.manager.text_scale;
        let mut body = div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                Label::new(position(info.slot))
                    .text_size(main_style::BODY * scale)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                Label::new(format!("{} · {}", info.title, info.origin))
                    .text_size(main_style::AUXILIARY * scale)
                    .text_color(cx.theme().muted_foreground),
            );
        if let Some(reason) = &info.unavailable {
            body = body.child(
                Label::new(reason.clone())
                    .text_size(main_style::AUXILIARY * scale)
                    .text_color(cx.theme().danger),
            );
        }
        div()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .pt_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(body.flex_1().min_w(px(144.) * scale))
            .child(
                wheel_button("open-wheel-editor", zh!("wheel.overview.edit"), scale)
                    .primary()
                    .disabled(!self.state.writable || self.state.activity.closing)
                    .on_click(cx.listener(|v, _, w, cx| v.open_wheel_editor(w, cx))),
            )
    }

    fn preview_diagram(
        &self,
        slots: &[SlotInfo],
        width: f32,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let owner = cx.weak_entity();
        let scale = self.manager.text_scale;
        let radius = ((width - 88.) / 2.).clamp(48., 145. * scale);
        let diagram = render_board(
            slots,
            &self.preview_scope,
            self.preview_slot,
            radius,
            self.surfaces.list,
            false,
            w,
            cx,
            move |event, w, app| {
                if let BoardEvent::Select(slot) = event {
                    let _ = owner.update(app, |v, cx| v.select_preview_slot(slot, w, cx));
                }
            },
        );
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                Label::new(zh!("wheel.overview.diagram")).text_size(main_style::CARD_TITLE * scale),
            )
            .child(div().w_full().flex().justify_center().child(diagram))
            .child(
                Label::new(zh!("wheel.overview.extensionHelp"))
                    .text_size(main_style::AUXILIARY * scale)
                    .text_color(cx.theme().muted_foreground),
            )
    }

    pub(super) fn wheel_preview(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let slots = describe_slots(&self.state, &self.state.wheel, &self.preview_scope);
        let scale = self.manager.text_scale;
        let win_width = window.viewport_size().width;
        let sidebar = if win_width < px(880.) { 64. } else { 216. };
        let initial_width =
            win_width - px(sidebar) - main_style::PAGE_PADDING * 2. - main_style::CARD_PADDING * 2.;
        let width = self.wheel_overview.width.unwrap_or(initial_width);
        let wide = width >= px(660.) * scale + px(16.);
        let mut content = div().w_full().min_w_0().flex().flex_col().gap_3();
        let info = &slots[usize::from(self.preview_slot)];
        if wide {
            let left_width = (f32::from(width) - 16.) * 0.53;
            content = content.child(
                div()
                    .w_full()
                    .flex()
                    .items_start()
                    .gap_4()
                    .child(
                        self.preview_diagram(&slots, left_width, window, cx)
                            .w(px(left_width)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .pl_3()
                            .border_l_1()
                            .border_color(cx.theme().border)
                            .child(self.preview_index(&slots, cx))
                            .child(self.preview_summary(info, cx)),
                    ),
            );
        } else {
            let mut tabs = div().flex().flex_wrap().gap_1();
            for (show_list, label) in [
                (false, zh!("wheel.overview.wheelView")),
                (true, zh!("wheel.overview.listView")),
            ] {
                let active = self.wheel_overview.show_list == show_list;
                tabs = tabs.child(
                    wheel_button(("wheel-narrow-view", usize::from(show_list)), label, scale)
                        .outline()
                        .selected(active)
                        .toggled(active)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.wheel_overview.show_list = show_list;
                            cx.notify();
                        })),
                );
            }
            content = content
                .child(tabs)
                .child(if self.wheel_overview.show_list {
                    self.preview_index(&slots, cx)
                } else {
                    self.preview_diagram(&slots, f32::from(width), window, cx)
                })
                .child(self.preview_summary(info, cx));
        }
        if self.state.packages.is_empty() {
            content = content
                .child(
                    Label::new(zh!("wheel.overview.emptyLibrary"))
                        .text_size(main_style::AUXILIARY * scale)
                        .text_color(cx.theme().muted_foreground),
                )
                .child(
                    div().child(
                        wheel_button("wheel-settings-import", zh!("wheel.settingsImport"), scale)
                            .outline()
                            .disabled(
                                !self.state.writable || self.pending.is_some() || self.picking,
                            )
                            .on_click(cx.listener(|v, _, win, cx| {
                                v.pick_package_source(None, true, win, cx)
                            })),
                    ),
                );
        } else if slots
            .iter()
            .all(|slot| slot.binding.is_none() || slot.unavailable.is_some())
            && !self
                .state
                .has_entry_for(lesportal_protocol::ActionEntrypoint::Wheel)
        {
            content = content.child(
                Label::new(zh!("wheel.overview.noCandidates"))
                    .text_size(main_style::AUXILIARY * scale)
                    .text_color(cx.theme().muted_foreground),
            );
        }
        let owner = cx.weak_entity();
        let card = self
            .surfaces
            .card(cx)
            .child(content)
            .on_children_prepainted(move |bounds, _, app| {
                if let Some(actual) = bounds.first().map(|b| b.size.width)
                    && (actual - width).abs() >= px(1.)
                {
                    let owner = owner.clone();
                    app.defer(move |app| {
                        let _ = owner.update(app, |v, cx| {
                            v.wheel_overview.width = Some(actual);
                            cx.notify();
                        });
                    });
                }
            });
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.wheel_source_bar(&slots, cx))
            .child(card)
    }
}
