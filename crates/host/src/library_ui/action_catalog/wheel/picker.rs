use super::*;
use gpui_kit::component::menu::DropdownMenu;
use lesportal_ui::{IconSurface, IconView};
use wheel_board::{DIRECTIONS, RINGS};

impl WheelForm {
    pub(super) fn change(
        &mut self,
        page: Page,
        scope: String,
        ring: u8,
        slot: Option<u8>,
        cx: &mut Context<Self>,
    ) {
        if self.saving || modal::closing(cx.entity_id(), cx) {
            return;
        }
        self.page = page;
        self.scope = scope;
        self.ring = ring;
        self.slot = slot;
        self.error = None;
        cx.notify();
    }

    fn controls(&self, locked: bool, cx: &Context<Self>) -> Div {
        let owner = cx.weak_entity();
        let names = self
            .base
            .scenes
            .iter()
            .map(|s| (s.id.clone(), scene_label(&self.base, &s.id)))
            .collect::<Vec<_>>();
        let scope = self.scope.clone();
        let title = scene_label(&self.base, &scope);
        let scene = main_style::button("slot-scope")
            .outline()
            .max_w_full()
            .accessibility_label(format!("{} · {title}", zh!("wheel.catalog.scope")))
            .tooltip(title.clone())
            .child(div().min_w_0().truncate().child(title))
            .dropdown_caret(true)
            .disabled(locked)
            .dropdown_menu(move |mut menu, _, _| {
                for (id, name) in &names {
                    let weak = owner.clone();
                    let next = id.clone();
                    menu = menu.item(
                        design::menu_item(name.clone())
                            .checked(*id == scope)
                            .on_click(move |_, _, app| {
                                let _ = weak.update(app, |f, cx| {
                                    if next != f.scope {
                                        f.change(Page::Place, next.clone(), f.ring, None, cx)
                                    }
                                });
                            }),
                    );
                }
                menu
            });
        let owner = cx.weak_entity();
        let current = self.ring;
        let ring = main_style::button("slot-ring")
            .outline()
            .dropdown_caret(true)
            .label(RINGS[current as usize])
            .accessibility_label(format!(
                "{} · {}",
                zh!("wheel.catalog.ring"),
                RINGS[current as usize]
            ))
            .disabled(locked)
            .dropdown_menu(move |mut menu, _, _| {
                for (i, name) in RINGS.into_iter().enumerate() {
                    let weak = owner.clone();
                    menu = menu.item(
                        design::menu_item(name)
                            .checked(i == current as usize)
                            .on_click(move |_, _, app| {
                                let _ = weak.update(app, |f, cx| {
                                    if i != f.ring as usize {
                                        f.change(Page::Place, f.scope.clone(), i as u8, None, cx)
                                    }
                                });
                            }),
                    );
                }
                menu
            });
        design::actions().justify_between().child(scene).child(ring)
    }

    fn locations(&self, scale: f32, locked: bool, cx: &mut Context<Self>) -> Div {
        let mut list = design::field().child(design::muted(
            format!(zh!("wheel.catalog.direct"), self.locations.len()),
            scale,
            cx,
        ));
        for (scope, slot) in &self.locations {
            let scope = scope.clone();
            let n = *slot;
            let label = location(&self.base, &scope, n);
            list = list.child(
                main_style::button(format!("catalog-position-{scope}-{slot}"))
                    .outline()
                    .w_full()
                    .justify_between()
                    .accessibility_label(label.clone())
                    .tooltip(label.clone())
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .child(lesportal_ui::kit_icon(IconName::ChevronRight).size_4())
                    .disabled(locked)
                    .on_click(cx.listener(move |f, _, _, cx| {
                        f.change(Page::Inspect, scope.clone(), n / 8, Some(n), cx);
                    })),
            );
        }
        list.child(design::muted(zh!("wheel.catalog.detail"), scale, cx))
    }

    fn dial(&self, w: &Window, locked: bool, cx: &mut Context<Self>) -> Div {
        let view = self.owner.read(cx);
        let scale = view.manager.text_scale;
        let state = view.state.clone();
        let inspect = self.page == Page::Inspect;
        // Clockwise from north, matching the gesture hit test. Size the
        // circle for two-character directions, not the full action titles.
        let diameter = (w.viewport_size().width.as_f32() - 110.).clamp(220., 300. * scale);
        let width = (68. * scale).min(diameter * 0.31);
        let height = lesportal_ui::CompactControlSize::new(scale)
            .face_height()
            .as_f32();
        let radius = (diameter - width.max(height)) * 0.5;
        let mut disk = div()
            .relative()
            .flex_none()
            .size(px(diameter))
            .flex()
            .items_center()
            .justify_center()
            .child(design::section_title(RINGS[self.ring as usize], scale));
        let mut full = true;
        for (i, dir) in DIRECTIONS.into_iter().enumerate() {
            let slot = self.ring * 8 + i as u8;
            let info = wheel_board::describe_slot(&state, &self.base, &self.scope, slot);
            full &= info.bound;
            let active = Some(slot) == self.slot;
            let desc = if info.bound {
                format!(
                    "{dir} · {} · {} · {}",
                    zh!("wheel.catalog.disabled"),
                    info.title,
                    info.origin
                )
            } else {
                format!("{dir} · {}", info.title)
            };
            let angle = i as f32 * std::f32::consts::FRAC_PI_4;
            let mut key = main_style::button(("slot-direction", i))
                .toggled(active)
                .w_full()
                .px_0()
                .tooltip(desc.clone())
                .accessibility_label(desc)
                .disabled(locked || inspect || info.bound);
            key = if let Some(icon) = &info.icon {
                key.child(IconView::styled(icon, IconSurface::Wheel, cx))
            } else {
                key.label(dir)
            };
            let button = if active { key.primary() } else { key.outline() };
            disk = disk.child(
                div()
                    .absolute()
                    .w(px(width))
                    .left(px((diameter - width) * 0.5 + radius * angle.sin()))
                    .top(px((diameter - height) * 0.5 - radius * angle.cos()))
                    .child(button.on_click(cx.listener(move |f, _, _, cx| {
                        if f.page != Page::Place || slot / 8 != f.ring || f.saving {
                            return;
                        }
                        if f.base.effective(&f.scope, slot).0.is_some() {
                            f.error = Some(zh!("wheel.catalog.occupied").into());
                            cx.notify();
                        } else {
                            let new = (f.slot != Some(slot)).then_some(slot);
                            f.change(Page::Place, f.scope.clone(), f.ring, new, cx);
                        }
                    }))),
            );
        }
        let hint = match self.slot {
            Some(n) => location(&self.base, &self.scope, n),
            None if full => zh!("wheel.catalog.full").into(),
            _ => zh!("wheel.catalog.click").into(),
        };
        design::field()
            .items_center()
            .child(disk)
            .child(design::muted(hint, scale, cx))
            .when(inspect && !self.scope.is_empty(), |d| {
                d.child(design::muted(zh!("wheel.catalog.inherit"), scale, cx))
            })
    }
}

impl Render for WheelForm {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.owner.read(cx);
        let scale = view.manager.text_scale;
        let stale = !self.current(view);
        let unavailable = self.page != Page::Inspect && self.binding(view).is_none();
        let locked = stale || self.saving;
        let mut body = design::group();
        if self.page != Page::Locations && !self.locations.is_empty() {
            body = body.child(
                div().flex().child(
                    main_style::back_button("wheel-locations-back", zh!("wheel.catalog.back"))
                        .disabled(self.saving)
                        .on_click(cx.listener(|f, _, _, cx| {
                            f.change(Page::Locations, String::new(), 0, None, cx)
                        })),
                ),
            );
        }
        body = body.child(
            design::inline_row()
                .flex_wrap()
                .child(palette::action_tile(&view.state, &self.target, cx))
                .child(
                    design::section_title(self.title.clone(), scale)
                        .min_w_0()
                        .max_w_full()
                        .whitespace_normal(),
                )
                .when(self.page == Page::Place, |d| {
                    d.child(design::muted(zh!("wheel.catalog.choosing"), scale, cx))
                }),
        );
        if self.page == Page::Locations {
            body = body.child(self.locations(scale, locked, cx));
        } else {
            if self.page == Page::Place {
                body = body.child(self.controls(locked || unavailable, cx));
            }
            body = body.child(self.dial(w, locked || unavailable, cx));
        }
        let reason = if stale {
            Some(zh!("wheel.catalog.stale"))
        } else if unavailable {
            Some(zh!("wheel.catalog.unavailable"))
        } else {
            self.error.as_deref()
        };
        body.when(!modal::closing(cx.entity_id(), cx), |d| {
            d.children(design::save_feedback(self.saving, reason, scale, cx))
        })
    }
}
