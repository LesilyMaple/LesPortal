use super::*;

impl WheelEditor {
    pub(super) fn positions(&self, slots: &[SlotInfo], scale: f32, cx: &mut Context<Self>) -> Div {
        let mut rows = div().flex().flex_col().min_w_0();
        for slot in slots {
            rows = rows.child(self.position_row(slot, scale, cx));
        }
        let scroll = self.rows_scroll.read(cx).clone();
        let reveal = self.reveal.clone();
        let rows = rows.on_children_prepainted(move |bounds, w, _| {
            let Some(slot) = reveal.take() else { return };
            let Some(row) = bounds.get(usize::from(slot)) else {
                return;
            };
            let visible = scroll.bounds();
            let delta = if row.top() < visible.top() {
                visible.top() - row.top()
            } else if row.bottom() > visible.bottom() {
                visible.bottom() - row.bottom()
            } else {
                return;
            };
            let mut offset = scroll.offset();
            offset.y += delta;
            scroll.set_offset(offset);
            w.refresh();
        });
        let view = div()
            .id("editor-position-viewport")
            .tab_group()
            .role(gpui_kit::Role::ListBox)
            .aria_label(zh!("wheel.edit.positions"))
            .size_full()
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .track_scroll(self.rows_scroll.read(cx))
            .pr(SCROLLBAR_GUTTER)
            .child(rows);
        div().size_full().min_h_0().min_w_0().child(
            ScrollContainer::tracked(
                "editor-position-scroll",
                Axis::Vertical,
                &self.rows_scroll,
                view,
            )
            .with_scrollbar(),
        )
    }

    fn position_row(
        &self,
        info: &SlotInfo,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let slot = info.slot;
        let active = self.selected == slot;
        let theme = cx.theme();
        let heading = format!(
            "{} · {}",
            RINGS[(slot / 8) as usize],
            DIRECTIONS[(slot % 8) as usize]
        );
        let mut cell = div()
            .id(("wheel-position", usize::from(slot)))
            .track_focus(&self.row_focus[usize::from(slot)].clone().tab_stop(active))
            .role(gpui_kit::Role::ListBoxOption)
            .aria_selected(active)
            .aria_label(format!(
                "{} · {} · {} · {}",
                scope_name(&self.scope),
                heading,
                info.title,
                info.origin
            ))
            .flex()
            .items_center()
            .gap_2()
            .min_w_0()
            .min_h(px(48.) * scale)
            .py_1()
            .px_2()
            .rounded_md()
            .border_2()
            .border_color(theme.transparent)
            .focus(|s| s.border_color(theme.ring))
            .cursor_pointer()
            .when(active, |s| s.bg(theme.accent))
            .when(!active, |s| s.hover(|s| s.bg(theme.list_hover)))
            .child(
                div()
                    .w(px(118.) * scale)
                    .text_size(px(14.) * scale)
                    .when(active, |s| s.font_weight(FontWeight::SEMIBOLD))
                    .child(heading),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        Label::new(info.title.clone())
                            .text_size(px(16.) * scale)
                            .when(info.unavailable.is_some(), |s| s.text_color(theme.danger)),
                    )
                    .child(
                        Label::new(info.origin)
                            .text_size(px(14.) * scale)
                            .text_color(theme.muted_foreground),
                    ),
            )
            .when(active, |s| {
                s.child(Label::new("✓").text_color(theme.primary))
            })
            .on_click(cx.listener(move |v, _, w, cx| {
                if !v.busy() {
                    v.locate(v.scope.clone(), slot, w, cx);
                }
            }))
            .on_key_down(cx.listener(move |v, e: &gpui_kit::KeyDownEvent, w, cx| {
                if v.busy() || e.keystroke.modifiers != Default::default() {
                    return;
                }
                match e.keystroke.key.as_str() {
                    "enter" | "space" => v.locate(v.scope.clone(), slot, w, cx),
                    "up" | "down" | "left" | "right" => {
                        let (ring, direction) = (slot / 8, slot % 8);
                        let target = match e.keystroke.key.as_str() {
                            "up" => ring * 8 + (direction + 7) % 8,
                            "down" => ring * 8 + (direction + 1) % 8,
                            "left" => ((ring + 2) % 3) * 8 + direction,
                            _ => ((ring + 1) % 3) * 8 + direction,
                        };
                        v.selected = target;
                        v.reveal.set(Some(target));
                        v.row_focus[usize::from(target)].focus(w, cx);
                        v.choosing = false;
                        v.more = false;
                        v.error = None;
                        cx.notify();
                    }
                    _ => return,
                }
                cx.stop_propagation();
                w.prevent_default();
            }));
        if !self.busy() {
            cell = cell
                .drag_over::<Dragged>(|s, _, _, cx| {
                    s.bg(cx.theme().accent).border_color(cx.theme().primary)
                })
                .on_drop(cx.listener(move |v, d: &Dragged, _, cx| {
                    v.plan_drop(&d.scope, d.from, slot, &d.binding, cx);
                }));
            if let Some(binding) = &info.binding {
                let dragged = Dragged {
                    scope: self.scope.clone(),
                    from: slot,
                    binding: binding.clone(),
                    label: info.title.clone(),
                };
                cell = cell.on_drag(dragged, |d, _, _, cx| cx.new(|_| d.clone()));
            }
        }
        cell
    }

    pub(super) fn plan_drop(
        &mut self,
        scope: &str,
        from: u8,
        to: u8,
        binding: &WheelBinding,
        cx: &mut Context<Self>,
    ) {
        if self.busy() || scope != self.scope {
            return;
        }
        if let Some(plan) = self.draft.plan(scope, from, to, binding) {
            self.choosing = false;
            self.more = false;
            self.error = None;
            self.selected = to;
            self.narrow_detail = true;
            self.drop_plan = Some(plan);
            cx.notify();
        }
    }

    pub(super) fn drop_menu(&self, p: &DropPlan, cx: &mut Context<Self>) -> Div {
        let choices = if p.replaced.is_some() {
            [
                (zh!("wheel.overwrite"), DropChoice::Overwrite),
                (zh!("wheel.swap"), DropChoice::Swap),
            ]
        } else {
            [
                (zh!("wheel.move"), DropChoice::Move),
                (zh!("wheel.copy"), DropChoice::Copy),
            ]
        };
        let from = self.binding_title(&p.binding);
        let to = p
            .replaced
            .as_ref()
            .map(|b| self.binding_title(b))
            .unwrap_or_else(|| zh!("wheel.empty").to_owned());
        let mut menu = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                Label::new(format!(
                    zh!("wheel.dropTitle"),
                    position(p.from),
                    position(p.to)
                ))
                .text_size(px(18.)),
            )
            .child(Label::new(format!("{} → {}", from, to)))
            .child(
                Label::new(if p.replaced.is_some() {
                    zh!("wheel.dropOccupied")
                } else {
                    zh!("wheel.dropEmpty")
                })
                .text_color(cx.theme().muted_foreground),
            );
        for (index, (label, choice)) in choices.into_iter().enumerate() {
            menu = menu.child(
                Button::new(("wheel-drop-choice", index))
                    .outline()
                    .label(label)
                    .on_click(cx.listener(move |v, _, w, cx| {
                        if let Some(plan) = v.drop_plan.take() {
                            v.draft.apply(&plan, choice);
                            v.selected = plan.to;
                        }
                        v.finish_location(w, cx);
                        cx.notify();
                    })),
            );
        }
        menu.child(
            Button::new("wheel-cancel-drop")
                .ghost()
                .label(zh!("wheel.cancelDrop"))
                .on_click(cx.listener(|v, _, w, cx| {
                    v.drop_plan = None;
                    v.finish_location(w, cx);
                    cx.notify();
                })),
        )
    }

    fn binding_title(&self, b: &WheelBinding) -> String {
        self.state
            .wheel_entry(b)
            .map(|e| entry_title(&e))
            .unwrap_or_else(|_| unavailable_title(&self.state, b))
    }
}
