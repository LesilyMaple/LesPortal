mod delete;
mod drop_dialog;
mod scenes;

use super::wheel_board::{BoardEvent, SlotInfo, describe_slots, render_scene_board};
use super::*;
use crate::catalog::wheel::{DESKTOP_SCENE, TASKBAR_SCENE, WheelLayout, WheelScene};
use crate::library::WheelCommand;
use crate::main_style;
use gpui_kit::{
    ClickEvent, Div, Pixels, ScrollHandle, assets::IconName, component::input::InputEvent, relative,
};
use lesportal_ui::{design, zh};

const SCENE_LIST_SHARE: f32 = 0.28;

#[derive(Clone, Copy, PartialEq)]
struct PreviewArea {
    stacked: bool,
    width: Pixels,
    height: Pixels,
    text_scale: f32,
    display_scale: f32,
}

impl PreviewArea {
    fn diameter(self) -> f32 {
        // Short windows scroll vertically, narrow ones scroll horizontally.
        self.width
            .as_f32()
            .min(self.height.as_f32().max(self.minimum()))
    }

    fn minimum(self) -> f32 {
        // Leave room for an icon and one title line on the smallest inner sectors.
        380. * self.text_scale
    }
}

fn wheel_button(
    id: impl Into<gpui_kit::ElementId>,
    label: impl Into<gpui_kit::SharedString>,
    scale: f32,
) -> Button {
    let label = label.into();
    main_style::button(id)
        .h(lesportal_ui::CompactControlSize::new(scale).face_height())
        .px(design::FIELD_GAP)
        .accessibility_label(label.clone())
        .child(
            div()
                .min_w_0()
                .truncate()
                .map(|text| design::auxiliary(text, scale))
                .child(label),
        )
}

// Only catalogue data is reusable. Focus, hover, selection, geometry and the
// layout attached to a drag still come from the current render.
struct ScenePreview {
    scope: String,
    slots: Vec<SlotInfo>,
    no_candidates: bool,
}

pub(super) struct Overview {
    preview: Option<ScenePreview>,
    filter: Entity<InputState>,
    scroll: Entity<ScrollHandle>,
    measured_diameter: Option<(PreviewArea, f32)>,
    saving: bool,
    select_after_publish: Option<(i64, String)>,
}

impl Overview {
    pub(super) fn new(window: &mut Window, cx: &mut Context<LibraryWindow>) -> Self {
        let filter =
            cx.new(|cx| InputState::new(window, cx).placeholder(zh!("host.wheelScene.search")));
        cx.subscribe_in(
            &filter,
            window,
            |view, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    view.select_visible_scene(cx);
                    ScrollContainer::cancel(window, cx);
                    cx.notify();
                }
            },
        )
        .detach();
        Self {
            preview: None,
            filter,
            scroll: cx.new(|_| ScrollHandle::new()),
            measured_diameter: None,
            saving: false,
            select_after_publish: None,
        }
    }

    pub(super) fn sync_preview(&mut self, previous: &LibraryState, next: &LibraryState) {
        if self.preview.is_some()
            && (!Arc::ptr_eq(&previous.icons, &next.icons) || next.wheel_entries_changed(previous))
        {
            self.preview = None;
        }
    }

    fn preview(&mut self, state: &LibraryState, scope: &str) -> &ScenePreview {
        if self.preview.as_ref().is_some_and(|p| p.scope != scope) {
            self.preview = None;
        }
        self.preview.get_or_insert_with(|| {
            let slots = describe_slots(state, &state.wheel, scope);
            let no_candidates = !state.packages.is_empty()
                && slots.iter().all(|s| !s.bound || s.unavailable.is_some())
                && !state.has_entry_for(lesportal_protocol::ActionEntrypoint::Wheel);
            ScenePreview {
                scope: scope.to_owned(),
                slots,
                no_candidates,
            }
        })
    }

    fn query(&self, cx: &gpui_kit::App) -> String {
        self.filter.read(cx).value().trim().to_lowercase()
    }

    fn visible_scenes<'a>(
        &self,
        layout: &'a WheelLayout,
        cx: &gpui_kit::App,
    ) -> Vec<&'a WheelScene> {
        let query = self.query(cx);
        layout
            .scenes
            .iter()
            .filter(|scene| scenes::matches(scene, &query))
            .collect()
    }
}

impl LibraryWindow {
    fn select_visible_scene(&mut self, cx: &gpui_kit::App) {
        let scenes = self.wheel_overview.visible_scenes(&self.state.wheel, cx);
        let index = scenes.iter().position(|s| s.id == self.preview_scope);
        if let Some(index) = index {
            self.wheel_overview.scroll.read(cx).scroll_to_item(index);
        } else {
            self.preview_scope = scenes.first().map(|s| s.id.clone()).unwrap_or_default();
            self.wheel_overview.scroll.read(cx).scroll_to_item(0);
        }
    }

    pub(super) fn sync_scene_selection(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self
            .wheel_overview
            .select_after_publish
            .as_ref()
            .is_some_and(|(revision, _)| self.state.wheel.revision >= *revision)
        {
            let (_, selected) = self.wheel_overview.select_after_publish.take().unwrap();
            self.wheel_overview.saving = false;
            self.preview_scope = selected;
            self.wheel_overview
                .filter
                .update(cx, |s, cx| s.set_value("", w, cx));
            self.select_visible_scene(cx);
            self.finish_scene_form(None, w, cx);
        }
        if self.state.wheel.scene(&self.preview_scope).is_none() {
            self.select_visible_scene(cx);
        }
    }

    pub(super) fn persist_scene_layout(
        &mut self,
        draft: WheelLayout,
        selected: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.wheel_overview.saving {
            return;
        }
        let (reply, rx) = async_channel::bounded(1);
        if self
            .commands
            .send(Command::Wheel(WheelCommand::Save { draft, reply }))
            .is_err()
        {
            crate::platform_log::record("wheel_scene_submit", None, None);
            self.finish_scene_form(Some(zh!("wheel.ended").to_owned()), w, cx);
            cx.notify();
            return;
        }
        self.wheel_overview.saving = true;
        cx.notify();
        cx.spawn_in(w, async move |view, cx| {
            let result = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(zh!("wheel.ended").into()));
            let _ = cx.update(|w, app| {
                let _ = view.update(app, |v, cx| {
                    match result {
                        Ok(revision) => {
                            v.local_error = None;
                            v.wheel_overview.select_after_publish = Some((revision, selected));
                            v.sync_scene_selection(w, cx);
                        }
                        Err(error) => {
                            v.wheel_overview.saving = false;
                            let reason = crate::library::public_error("wheel_command", &error);
                            v.finish_scene_form(Some(reason), w, cx);
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn delete_selected_scene(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.state.writable || self.state.activity.closing || self.wheel_overview.saving {
            return;
        }
        let mut draft = (*self.state.wheel).clone();
        match draft.remove_scene(&self.preview_scope) {
            Ok(()) => self.persist_scene_layout(draft, String::new(), w, cx),
            Err(error) => {
                crate::platform_log::record("wheel_scene_remove", None, None);
                self.local_error = Some(crate::library::public_error("wheel_command", &error));
                cx.notify();
            }
        }
    }

    /// A search from the previous visit must not hide the scene we are opening.
    pub(super) fn locate_catalog_slot(
        &mut self,
        scope: String,
        slot: u8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preview_scope = scope;
        self.preview_slot = slot.min(23);
        self.wheel_overview.filter.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.select_visible_scene(cx);
    }

    fn preview_area(&self, w: &Window, cx: &gpui_kit::App) -> PreviewArea {
        // Match the shell's fixed page and inset card before the first prepaint.
        let size = w.viewport_size();
        let padding = main_style::PAGE_PADDING * 2.;
        let width = size.width - shell::sidebar_layout(w).1 - padding;
        let inset = (design::LIST_INSET.pixels() + design::HAIRLINE.pixels()) * 2.;
        let scale = self.manager.text_scale;
        let mut height = size.height
            - padding
            - inset
            - (design::CARD_TITLE_LINE_HEIGHT + design::AUXILIARY_LINE_HEIGHT * 2.) * scale
            - design::FIELD_GAP.pixels() * 2.;
        if let Some(error) = &self.local_error {
            let error_height = design::wrapped_text_height(
                &error.clone().into(),
                (width * scale.recip()).max(design::HAIRLINE.pixels()),
                design::TYPE_AUXILIARY,
                w.text_system(),
                cx,
            );
            height -= error_height * scale + design::CARD_GAP.pixels();
        }
        let width = width - inset;
        let stacked = width < gpui_kit::px(620.) * scale;
        let side = if stacked {
            design::SCROLL_GUTTER.pixels()
        } else {
            width * SCENE_LIST_SHARE + design::ROW_GAP.pixels()
        };
        PreviewArea {
            stacked,
            width: width - side - design::SCROLL_GUTTER.pixels(),
            height,
            text_scale: scale,
            display_scale: w.scale_factor(),
        }
    }

    pub(super) fn wheel_preview(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let area = self.preview_area(w, cx);
        let scale = area.text_scale;
        let min_diameter = area.minimum();
        let diameter = self
            .wheel_overview
            .measured_diameter
            .filter(|(previous, _)| *previous == area)
            .map_or_else(|| area.diameter(), |(_, measured)| measured);
        let mut pane = design::field().min_h_0();
        let mut footer = None;
        let mut right = div()
            .id("wheel-scene-board-scroll")
            .size_full()
            .pr(design::SCROLL_GUTTER);
        let scenes = self.wheel_overview.visible_scenes(&self.state.wheel, cx);
        if let Some(scene) = scenes.iter().find(|scene| scene.id == self.preview_scope) {
            pane = pane.child(self.scene_header(scene, cx));
            let preview = self.wheel_overview.preview(&self.state, &scene.id);
            let owner = cx.weak_entity();
            let scope = scene.id.clone();
            let (board, summary) = render_scene_board(
                &preview.slots,
                scene,
                self.state.wheel.clone(),
                self.preview_slot,
                self.state.writable && !self.state.activity.closing,
                diameter.max(min_diameter),
                scale,
                self.surfaces.list,
                w,
                cx,
                move |event, w, app| {
                    let _ = owner.update(app, |v, cx| {
                        if v.preview_scope != scope || v.state.activity.closing || !v.state.writable
                        {
                            return;
                        }
                        match event {
                            BoardEvent::Select(slot, focus, at) => {
                                v.preview_slot = slot;
                                v.open_slot_editor(scope.clone(), slot, focus, at, w, cx);
                            }
                            BoardEvent::Drop {
                                base,
                                scope,
                                from,
                                to,
                                at,
                            } => {
                                v.preview_slot = to;
                                drop_dialog::open(v, base, scope, from, to, at, w, cx);
                            }
                        }
                        cx.notify();
                    });
                },
            );
            footer = Some(summary);
            right = if diameter < min_diameter {
                right.child(
                    ScrollContainer::horizontal(
                        div()
                            .id("wheel-scene-board-horizontal")
                            .w_full()
                            .min_w_0()
                            .flex()
                            .pb(design::SCROLL_GUTTER)
                            .child(board),
                    )
                    .with_scrollbar(),
                )
            } else {
                right.child(div().w_full().flex().justify_center().child(board))
            };
            if self.state.packages.is_empty() {
                right = right.child(
                    design::actions()
                        .py(design::ROW_PADDING_Y)
                        .child(design::muted(zh!("wheel.overview.emptyLibrary"), scale, cx))
                        .child(
                            wheel_button("wheel-settings-import", zh!("host.shell.manage"), scale)
                                .outline()
                                .disabled(
                                    !self.state.writable || self.pending.is_some() || self.picking,
                                )
                                .on_click(
                                    cx.listener(|v, _, _, cx| v.navigate(ShellPage::Manage, cx)),
                                ),
                        ),
                );
            } else if preview.no_candidates {
                right = right.child(design::muted(zh!("wheel.overview.noCandidates"), scale, cx));
            }
        } else {
            right = right.child(self.empty_scenes(cx));
        }
        let owner = cx.weak_entity();
        let viewport = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(ScrollContainer::vertical(right).with_scrollbar())
            .on_children_prepainted(move |bounds, _, app| {
                if let Some(bounds) = bounds.first() {
                    let measured = PreviewArea {
                        width: bounds.size.width - design::SCROLL_GUTTER.pixels(),
                        height: bounds.size.height,
                        ..area
                    };
                    let actual = measured.diameter();
                    if actual > 0. && (actual - diameter).abs() > 0.5 {
                        let owner = owner.clone();
                        app.defer(move |app| {
                            let _ = owner.update(app, |view, cx| {
                                view.wheel_overview.measured_diameter = Some((area, actual));
                                cx.notify();
                            });
                        });
                    }
                }
            });
        let card = self
            .surfaces
            .card(cx)
            .map(design::inset_list)
            .flex_1()
            .min_h_0()
            .w_full();
        let list = self.scene_list(scenes, area.stacked, cx);
        let pane = pane.child(viewport).children(footer);
        if area.stacked {
            // At the minimum window size keep both the scene picker and the
            // editor reachable. Only the disk itself needs horizontal scrolling.
            let header = (design::CARD_TITLE_LINE_HEIGHT + design::AUXILIARY_LINE_HEIGHT * 2.)
                * scale
                + design::FIELD_GAP.pixels() * 2.;
            let height =
                gpui_kit::px(diameter.max(min_diameter)) + header + design::SCROLL_GUTTER.pixels();
            let content = design::group()
                .id("wheel-stacked")
                .size_full()
                .pr(design::SCROLL_GUTTER)
                .child(list)
                .child(pane.w_full().h(height).flex_shrink_0());
            return card.child(ScrollContainer::vertical(content).with_scrollbar());
        }
        card.flex_row().child(list).child(pane.h_full().flex_1())
    }
}
