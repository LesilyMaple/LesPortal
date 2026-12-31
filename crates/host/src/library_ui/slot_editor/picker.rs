use super::*;
use gpui_kit::{relative, uniform_list};
use lesportal_ui::{IconAppearance, IconChoice, IconEvent, IconSurface, IconView};

pub(super) struct SearchKey {
    labels: palette::SearchLabels,
    config: Option<Box<str>>,
}

impl SlotEditor {
    pub(super) fn toggle_actions(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.picking_action = !self.picking_action;
        if self.picking_action {
            if self.candidates.is_empty() {
                self.candidates = self.state.entries_for(ActionEntrypoint::Wheel);
            }
            self.filter
                .update(cx, |input, cx| input.set_value("", w, cx));
            self.filter_choices(cx);
            self.filter.read(cx).focus_handle(cx).focus(w, cx);
        }
        cx.notify();
    }

    pub(super) fn filter_choices(&mut self, cx: &App) {
        self.rebuild_matches(cx);
        self.cursor = (!self.matches.is_empty()).then_some(0);
        self.choices_scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    pub(super) fn refresh_choices(&mut self, cx: &App) {
        self.search_keys.clear();
        if !self.picking_action {
            // Opening the picker always resets its search and selection.
            self.candidates.clear();
            self.matches.clear();
            self.cursor = None;
            return;
        }
        // Only an explicit new search selects the first result. A catalogue
        // refresh must not retarget Enter to the new occupant of the same row.
        let selected = self
            .cursor
            .and_then(|row| self.matches.get(row))
            .map(|&i| self.candidates[i].wheel_binding());
        self.candidates = self.state.entries_for(ActionEntrypoint::Wheel);
        self.rebuild_matches(cx);
        let next = selected.and_then(|binding| {
            self.matches
                .iter()
                .position(|&i| self.candidates[i].matches_wheel_binding(&binding))
        });
        if let Some(row) = next.filter(|_| next != self.cursor) {
            self.choices_scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        }
        self.cursor = next;
    }

    fn rebuild_matches(&mut self, cx: &App) {
        let query = std::borrow::Cow::<str>::from(self.filter.read(cx).text())
            .trim()
            .to_lowercase();
        self.matches.clear();
        if query.is_empty() {
            self.matches.extend(0..self.candidates.len());
            return;
        }
        if self.search_keys.is_empty() {
            self.search_keys.extend(self.candidates.iter().map(|entry| {
                SearchKey {
                    labels: palette::SearchLabels::new(entry),
                    config: entry
                        .target
                        .config
                        .as_deref()
                        .and_then(palette::folded_label),
                }
            }));
        }
        self.matches.extend(
            self.candidates
                .iter()
                .zip(&self.search_keys)
                .enumerate()
                .filter_map(|(i, (entry, key))| {
                    let config = key.config.as_deref().or(entry.target.config.as_deref());
                    key.labels
                        .fields(entry)
                        .into_iter()
                        .chain(config)
                        .any(|field| field.contains(&query))
                        .then_some(i)
                }),
        );
    }

    pub(super) fn picker_key(&mut self, key: &str, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let next = match key {
            "up" => self.cursor.unwrap_or(0).saturating_sub(1),
            "down" => self.cursor.map_or(0, |row| row + 1),
            "enter" => {
                if let Some(&i) = self.cursor.and_then(|row| self.matches.get(row)) {
                    self.choose(i, w, cx);
                }
                return true;
            }
            _ => return false,
        };
        let Some(last) = self.matches.len().checked_sub(1) else {
            return true;
        };
        let row = next.min(last);
        self.cursor = Some(row);
        self.choices_scroll
            .scroll_to_item(row, ScrollStrategy::Nearest);
        cx.notify();
        true
    }

    fn choose(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        if self.closed || self.busy() || !self.picking_action {
            return;
        }
        let Some(entry) = self.candidates.get(index) else {
            return;
        };
        self.binding = Some(entry.wheel_binding());
        if self.manual_title {
            // The text may have been restored before reselecting the action.
            self.sync_title_mode(cx);
        } else {
            self.title
                .update(cx, |input, cx| input.set_value(entry.title.clone(), w, cx));
        }
        self.picking_action = false;
        self.error = None;
        self.title.read(cx).focus_handle(cx).focus(w, cx);
        cx.notify();
    }

    fn inherited_preview(&self, unavailable: bool) -> IconAppearance {
        let Some(binding) = &self.binding else {
            return IconAppearance {
                choice: IconChoice::Builtin("square-terminal".into()),
                ..Default::default()
            };
        };
        icons::with_placeholder(
            wheel_icons::inherited(&self.state, &binding.target, unavailable),
            &binding.target,
        )
    }

    fn begin_icons(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || self.closed || self.icon_picker.is_some() {
            return;
        }
        let unavailable = self
            .binding
            .as_ref()
            .is_some_and(|b| self.state.wheel_target(b).is_err());
        let current = self.appearance.manual_icon();
        let default = self.inherited_preview(unavailable);
        let form = cx.weak_entity();
        let Ok(picker) = self.owner.update(cx, |owner, cx| {
            let (picker, shown) =
                owner.new_icon_picker(current, default, zh!("host.icons.followAction"), w, cx);
            owner.track_icon_favorites(
                &picker,
                shown,
                form,
                |v, reason| {
                    if !v.closed && v.icon_picker.is_some() {
                        v.favorite_error = reason;
                    }
                },
                cx,
            );
            picker
        }) else {
            return;
        };
        cx.observe(&picker, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(&picker, w, |v, picker, event: &IconEvent, w, cx| {
            if v.closed || v.icon_picker.as_ref() != Some(picker) {
                return;
            }
            match event {
                IconEvent::Apply(_) => {
                    let selected = picker.read(cx).appearance();
                    // Unknown stored glyphs use the default preview. Applying
                    // only a color (or no edit) must not erase their saved ID.
                    if selected.choice != v.appearance.manual_icon().choice {
                        v.appearance.icon = WheelIcon::from_choice(&selected.choice);
                    }
                    v.appearance.style = selected.style;
                    v.hide_icon_picker(w, cx);
                }
                IconEvent::Cancel => v.hide_icon_picker(w, cx),
                IconEvent::History(_) => {} // The main window owns these writes.
                IconEvent::Failed(step, code) => crate::platform_log::record(step, None, *code),
            }
        })
        .detach();
        self.error = None;
        self.picking_action = false;
        picker.update(cx, |v, cx| {
            v.delegate_escape_to_dialog();
            v.focus(w, cx);
        });
        self.icon_picker = Some(picker);
        cx.notify();
    }

    pub(super) fn hide_icon_picker(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.icon_picker = None;
        self.favorite_error = None;
        self.title.read(cx).focus_handle(cx).focus(w, cx);
        cx.notify();
    }

    pub(super) fn icon_controls(
        &self,
        unavailable: bool,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let local = self.appearance.manual_icon();
        let resolved = local.resolved(&self.inherited_preview(unavailable));
        let preview = IconView::styled(&resolved, IconSurface::Wheel, cx);
        design::form_row()
            .justify_start()
            .child(
                div()
                    .flex_none()
                    .size(design::WHEEL_PREVIEW_SIZE)
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(main_style::CONTROL_RADIUS)
                    .border(design::HAIRLINE.pixels())
                    .border_color(cx.theme().border)
                    .bg(cx.theme().muted)
                    .child(preview),
            )
            .child(
                design::actions()
                    .child(
                        main_style::button("wheel-slot-select-icon")
                            .outline()
                            .label(zh!("host.icons.pick"))
                            .disabled(self.busy())
                            .on_click(cx.listener(|v, _, w, cx| v.begin_icons(w, cx))),
                    )
                    .child(design::muted(
                        if !local.is_default() {
                            zh!("host.icons.slotOnly")
                        } else {
                            zh!("host.icons.followAction")
                        },
                        scale,
                        cx,
                    )),
            )
    }

    pub(super) fn picker_pane(&self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let scale = lesportal_ui::system_text_scale();
        let pane = design::list_surface(w, cx).child(
            main_style::input(&self.filter)
                .cleanable(true)
                .aria_label(zh!("wheel.targetFilter")),
        );
        if self.matches.is_empty() {
            return pane.child(
                design::muted(
                    if self.candidates.is_empty() {
                        zh!("wheel.overview.noCandidates")
                    } else {
                        zh!("wheel.noMatches")
                    },
                    scale,
                    cx,
                )
                .p(design::FIELD_GAP),
            );
        }
        let count = self.matches.len();
        let list = uniform_list(
            "wheel-slot-action-options",
            count,
            cx.processor(move |v, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|row| v.action_row(row, scale, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .h(design::ROW_MIN_HEIGHT * scale * count.min(4) as f32);
        pane.child(
            div()
                .id("wheel-slot-action-list")
                .min_w_0()
                .role(gpui_kit::Role::ListBox)
                .aria_label(zh!("wheel.slot.action"))
                .child(ScrollContainer::uniform_list(list, &self.choices_scroll).with_scrollbar()),
        )
    }

    fn action_row(&self, row: usize, scale: f32, cx: &mut Context<Self>) -> design::ListRow {
        let i = self.matches[row];
        let entry = &self.candidates[i];
        let name = entry_title(
            &entry.action_title,
            entry.target.config.as_ref().map(|_| entry.title.as_str()),
        );
        let binding = entry.wheel_binding();
        let plugin = &entry.plugin_name;
        let current = self.binding.as_ref() == Some(&binding);
        let mut description = format!("{name} · {plugin}");
        if current {
            description.push_str(" · ");
            description.push_str(zh!("wheel.edit.currentBinding"));
        }
        // Kit wraps the item's children in a block. Keep the entire row in one flex container.
        let content = design::action_summary(
            palette::action_tile(&self.state, &entry.target, cx),
            name,
            plugin.clone(),
            scale,
            cx,
        )
        .when(current, |row| {
            row.child(
                Label::new(zh!("wheel.edit.currentBinding"))
                    .flex_shrink_0()
                    .max_w(relative(0.38))
                    .truncate()
                    .map(|text| design::caption(text, scale))
                    .text_color(cx.theme().muted_foreground),
            )
        });
        design::list_row(
            // GPUI keeps a pending press by element ID across repaints.
            format!("wheel-slot-candidate-{binding:?}"),
            self.cursor == Some(row),
            false,
            cx,
        )
        .candidate(scale)
        .role(gpui_kit::Role::ListBoxOption)
        .aria_selected(self.cursor == Some(row))
        .accessibility_label(description.clone())
        .tooltip(move |window, cx| design::tooltip(description.clone(), window, cx))
        .child(content)
        .on_click(cx.listener(move |v, _, w, cx| {
            // A filter or directory refresh can run before a queued click.
            // The row is a hint, never an identity or permission to select a hidden item.
            let same = |i: &usize| v.candidates[*i].matches_wheel_binding(&binding);
            if let Some(i) = v
                .matches
                .get(row)
                .copied()
                .filter(same)
                .or_else(|| v.matches.iter().copied().find(same))
            {
                v.choose(i, w, cx);
            }
        }))
    }
}
