mod picker;

use super::wheel_board::{entry_title, position, unavailable_title};
use super::*;
use crate::catalog::wheel::{
    WheelAppearance, WheelBinding, WheelIcon, WheelLayout, WheelSlot, WheelSlotChange,
};
use crate::library::{PanelEntry, WheelCommand, WheelSlotEdit};
use crate::{main_style, wheel_icons};
use gpui_kit::{
    App, Div, EntityInputHandler, FocusHandle, Focusable, InputPreference, ScrollStrategy,
    UniformListScrollHandle,
    component::{WindowExt, input::InputEvent},
    px,
};
use lesportal_protocol::ActionEntrypoint;
use lesportal_ui::{IconPicker, design, zh};

pub(super) struct SlotEditor {
    commands: CommandSender,
    owner: gpui_kit::WeakEntity<LibraryWindow>,
    state: Arc<LibraryState>,
    base: Arc<WheelLayout>,
    scope: String,
    slot: u8,
    return_focus: FocusHandle,
    binding: Option<WheelBinding>,
    appearance: WheelAppearance,
    title: Entity<InputState>,
    manual_title: bool,
    validated: bool,
    picking_action: bool,
    icon_picker: Option<Entity<IconPicker>>,
    filter: Entity<InputState>,
    candidates: Vec<PanelEntry>,
    search_keys: Vec<picker::SearchKey>,
    matches: Vec<usize>,
    cursor: Option<usize>,
    choices_scroll: UniformListScrollHandle,
    saving: bool,
    saved_revision: Option<i64>,
    closed: bool,
    error: Option<String>,
    favorite_error: Option<String>,
    _keys: gpui_kit::Subscription,
}

impl LibraryWindow {
    pub(super) fn open_slot_editor(
        &mut self,
        scope: String,
        slot: u8,
        return_focus: FocusHandle,
        at: gpui_kit::Point<gpui_kit::Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.state.writable
            || self.state.activity.closing
            || slot >= 24
            || self.state.wheel.scene(&scope).is_none()
            || w.has_active_dialog(cx)
        {
            return;
        }
        let owner = cx.weak_entity();
        let form = cx.new(|cx| SlotEditor::new(self, owner, scope, slot, return_focus, w, cx));
        self.slot_editor = Some(form.downgrade());
        modal::open_editor(
            form,
            zh!("wheel.slot.edit"),
            px(520.),
            at,
            SlotEditor::footer,
            w,
            cx,
        );
    }

    pub(super) fn sync_slot_editor(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.slot_editor.as_ref().and_then(|f| f.upgrade()) else {
            self.slot_editor = None;
            return;
        };
        form.update(cx, |v, cx| {
            if v.closed {
                return;
            }
            let catalogue_changed = self.state.panel_index_changed(&v.state);
            // A missing action may still have a title in the retained archive.
            // It is never a selectable candidate, and manual edits take priority.
            let sync_title = !v.manual_title
                && v.binding.is_some()
                && (catalogue_changed || self.state.retained_titles_changed(&v.state));
            v.state = self.state.clone();
            if self.state.activity.closing
                || v.saved_revision
                    .is_some_and(|r| self.state.wheel.revision >= r)
            {
                v.close(w, cx);
                return;
            }
            if catalogue_changed {
                v.refresh_choices(cx);
            }
            if sync_title {
                let value = v.automatic_title();
                if v.title.read(cx).value().as_str() != value {
                    v.title
                        .update(cx, |input, cx| input.set_value(value, w, cx));
                }
            }
            cx.notify();
        });
    }
}

impl modal::Editor for SlotEditor {
    fn dirty(&self, cx: &App) -> bool {
        // IME preedit changes the visible text before InputEvent::Change
        // marks an automatic title as manually edited.
        let input = self.title.read(cx);
        if input.is_composing() {
            return true;
        }
        let (binding, _, appearance) = self.base.effective_with_appearance(&self.scope, self.slot);
        let default = WheelAppearance::default();
        let saved = appearance.unwrap_or(&default);
        let title = input.value();
        self.binding.as_ref() != binding
            || self.manual_title.then_some(title.as_str()) != saved.title.as_deref()
            || self.appearance.icon != saved.icon
            || self.appearance.style != saved.style
            || self.icon_changes(cx)
    }

    fn saving(&self) -> bool {
        self.saving
    }

    fn back(form: &Entity<Self>, w: &mut Window, cx: &mut App) -> bool {
        form.update(cx, |v, cx| {
            if v.icon_picker.is_some() {
                // Esc and backdrop presses must not discard an unapplied icon
                // or color. The picker's Cancel button still leaves this step.
                if v.icon_changes(cx) {
                    return false;
                }
                v.hide_icon_picker(w, cx);
            } else if v.picking_action {
                v.picking_action = false;
                v.title.read(cx).focus_handle(cx).focus(w, cx);
                cx.notify();
            } else {
                return false;
            }
            true
        })
    }

    fn cancel(form: &Entity<Self>, w: &mut Window, cx: &mut App) {
        form.update(cx, |v, cx| {
            if !v.saving && !v.closed {
                v.close(w, cx);
            }
        });
    }
}

impl SlotEditor {
    fn new(
        owner: &LibraryWindow,
        window: gpui_kit::WeakEntity<LibraryWindow>,
        scope: String,
        slot: u8,
        return_focus: FocusHandle,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = owner.state.clone();
        let base = state.wheel.clone();
        let saved = base.effective_slot(&scope, slot);
        let (binding, mut appearance) = saved
            .map(|v| (Some(v.binding), v.appearance))
            .unwrap_or_default();
        let manual_title = appearance.title.is_some();
        let value = appearance
            .title
            .take()
            .unwrap_or_else(|| Self::title_for(&state, binding.as_ref()));
        let title = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder(zh!("wheel.slot.titlePrompt"))
                .default_value(value)
        });
        cx.subscribe_in(&title, w, |v: &mut Self, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                v.sync_title_mode(cx);
                cx.notify();
            }
        })
        .detach();
        let filter = cx.new(|cx| InputState::new(w, cx).placeholder(zh!("wheel.slot.search")));
        cx.subscribe_in(&filter, w, |v: &mut Self, _, event: &InputEvent, w, cx| {
            if matches!(event, InputEvent::Change) {
                v.filter_choices(cx);
                ScrollContainer::cancel(w, cx);
                cx.notify();
            }
        })
        .detach();
        let view = cx.weak_entity();
        let own_window = w.window_handle();
        let keys = cx.intercept_keystrokes(move |event, w, app| {
            if w.window_handle() != own_window
                || event.input_preference == InputPreference::CharacterInput
                || event.keystroke.modifiers != Default::default()
            {
                return;
            }
            let _ = view.update(app, |v: &mut Self, cx| {
                if !v.closed
                    && v.picking_action
                    && !v.busy()
                    && v.filter.read(cx).focus_handle(cx).is_focused(w)
                    && v.filter
                        .update(cx, |input, cx| input.marked_text_range(w, cx).is_none())
                    && v.picker_key(&event.keystroke.key, w, cx)
                {
                    cx.stop_propagation();
                    w.prevent_default();
                }
            });
        });
        Self {
            candidates: Vec::new(),
            search_keys: Vec::new(),
            commands: owner.commands.clone(),
            owner: window,
            state,
            base,
            scope,
            slot,
            return_focus,
            binding,
            appearance,
            title,
            manual_title,
            validated: false,
            picking_action: false,
            icon_picker: None,
            filter,
            matches: Vec::new(),
            cursor: None,
            choices_scroll: UniformListScrollHandle::new(),
            saving: false,
            saved_revision: None,
            closed: false,
            error: None,
            favorite_error: None,
            _keys: keys,
        }
    }

    fn title_for(state: &LibraryState, binding: Option<&WheelBinding>) -> String {
        binding
            .map(|b| {
                state
                    .wheel_target(b)
                    .map(|e| e.title().to_owned())
                    .unwrap_or_else(|_| unavailable_title(state, b))
            })
            .unwrap_or_default()
    }

    fn automatic_title(&self) -> String {
        Self::title_for(&self.state, self.binding.as_ref())
    }

    fn sync_title_mode(&mut self, cx: &App) {
        // Restoring the action name (or an empty unbound slot) also restores
        // automatic naming. A saved custom title stays pinned even if it matches.
        let (_, _, saved) = self.base.effective_with_appearance(&self.scope, self.slot);
        self.manual_title = saved.is_some_and(|a| a.title.is_some())
            || self.title.read(cx).value().as_str() != self.automatic_title();
    }

    fn scope_hint(&self) -> Option<String> {
        if self.scope.is_empty() {
            return self
                .local()
                .map(|_| zh!("host.wheelScene.afterClear").into());
        }
        if self.local().is_none() {
            return Some(zh!("host.wheelScene.saveLocal").into());
        }
        let global = super::wheel_board::describe_slot(&self.state, &self.base, "", self.slot);
        Some(if !global.bound {
            zh!("host.wheelScene.afterRestoreEmpty").into()
        } else if global.unavailable.is_some() {
            format!(zh!("host.wheelScene.afterRestoreUnavailable"), global.title)
        } else {
            format!(zh!("host.wheelScene.afterRestore"), global.title)
        })
    }

    fn local(&self) -> Option<&Option<WheelBinding>> {
        self.base.slots.get(&self.scope)?.get(&self.slot)
    }

    fn icon_changes(&self, cx: &App) -> bool {
        self.icon_picker
            .as_ref()
            .is_some_and(|picker| picker.read(cx).has_changes(&self.appearance.manual_icon()))
    }

    fn busy(&self) -> bool {
        self.saving || !self.state.writable || self.state.activity.closing
    }

    fn close(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.closed = true;
        let focus = self.return_focus.clone();
        modal::close_then(cx.entity_id(), w, cx, move |w, cx| {
            focus.focus(w, cx);
        });
    }

    fn persist(&mut self, clear: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || self.closed || self.icon_picker.is_some() {
            return;
        }
        let changes = if clear {
            if self.local().is_none() {
                return;
            }
            vec![WheelSlotChange {
                slot: self.slot,
                value: None,
            }]
        } else {
            self.validated = true;
            let title = self.title.read(cx).value();
            let Some(binding) = self.binding.clone().filter(|_| !title.trim().is_empty()) else {
                cx.notify();
                return;
            };
            let value = WheelSlot {
                binding,
                appearance: WheelAppearance {
                    title: self.manual_title.then(|| title.to_string()),
                    ..self.appearance.clone()
                },
            };
            if self.base.effective_slot(&self.scope, self.slot).as_ref() == Some(&value) {
                Vec::new()
            } else {
                vec![WheelSlotChange {
                    slot: self.slot,
                    value: Some(value),
                }]
            }
        };
        let (reply, receive) = async_channel::bounded(1);
        let command = WheelCommand::SaveSlots {
            base: self.base.clone(),
            source: self.scope.clone(),
            edit: WheelSlotEdit::Editor(self.slot),
            changes,
            reply,
        };
        if self.commands.send(Command::Wheel(command)).is_err() {
            crate::platform_log::record("wheel_slot_submit", None, None);
            self.error = Some(zh!("wheel.ended").into());
            cx.notify();
            return;
        }
        self.saving = true;
        self.picking_action = false;
        self.error = None;
        cx.notify();
        cx.spawn_in(w, async move |view, cx| {
            let result = receive
                .recv()
                .await
                .unwrap_or_else(|_| Err(zh!("wheel.ended").into()));
            let _ = cx.update(|w, app| {
                let _ = view.update(app, |v, cx| {
                    if v.closed {
                        return;
                    }
                    match result {
                        Ok(r) if v.state.wheel.revision >= r => v.close(w, cx),
                        Ok(r) => v.saved_revision = Some(r),
                        Err(reason) => {
                            v.saving = false;
                            v.error = Some(crate::library::public_error("wheel_command", &reason));
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn footer(form: &Entity<Self>, cx: &App) -> Div {
        let editor = form.read(cx);
        if editor.icon_picker.is_some() {
            return div();
        }
        let (clear, cancel, save) = (form.clone(), form.clone(), form.clone());
        design::actions()
            .w_full()
            .justify_between()
            .child(
                main_style::button("wheel-slot-clear")
                    .ghost()
                    .label(if editor.scope.is_empty() {
                        zh!("host.wheelScene.clearSlot")
                    } else {
                        zh!("host.wheelScene.restore")
                    })
                    .disabled(editor.busy() || editor.local().is_none())
                    .on_click(move |_, w, cx| clear.update(cx, |v, cx| v.persist(true, w, cx))),
            )
            .child(
                design::actions()
                    .child(
                        main_style::button("wheel-slot-cancel")
                            .outline()
                            .label(zh!("library.cancel"))
                            .disabled(editor.saving)
                            .on_click(move |_, w, cx| modal::Editor::cancel(&cancel, w, cx)),
                    )
                    .child(
                        main_style::button("wheel-slot-save")
                            .primary()
                            .label(zh!("host.wheelScene.save"))
                            .disabled(editor.busy())
                            .on_click(move |_, w, cx| {
                                save.update(cx, |v, cx| v.persist(false, w, cx))
                            }),
                    ),
            )
    }
}

impl Render for SlotEditor {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = &self.state;
        let scene = self.base.scene(&self.scope).map_or("", |v| v.name());
        let mut subtitle = format!("{scene} · {}", position(self.slot));
        if !self.scope.is_empty() {
            subtitle.push_str(" · ");
            subtitle.push_str(match self.local() {
                None => zh!("wheel.slot.inherited"),
                Some(None) => zh!("wheel.slot.legacy"),
                Some(Some(_)) => zh!("wheel.slot.local"),
            });
        }
        let (action, unavailable) = match self.binding.as_ref() {
            Some(binding) => match state.wheel_target(binding) {
                Ok(entry) => (
                    format!(
                        "{} · {}",
                        entry_title(entry.action_title(), entry.config_name),
                        entry.plugin_name()
                    ),
                    None,
                ),
                Err(reason) => (unavailable_title(state, binding), Some(reason)),
            },
            None => (zh!("wheel.slot.actionPrompt").into(), None),
        };
        let action_unavailable = unavailable.is_some();
        let required_title = self.validated && self.title.read(cx).value().trim().is_empty();
        let required_action = self.validated && self.binding.is_none();
        let scale = lesportal_ui::system_text_scale();
        let available = (w.viewport_size().height - px(170.)).max(px(100.));
        let form = if let Some(picker) = &self.icon_picker {
            design::field()
                .w_full()
                .flex_grow(1.)
                .flex_shrink_0()
                .child(picker.clone())
        } else {
            design::field()
                .w_full()
                .map(|text| design::body(text, scale))
                .child(design::medium_body(
                    Label::new(subtitle).whitespace_normal(),
                    scale,
                ))
                .when_some(self.scope_hint(), |body, hint| {
                    body.child(design::muted(hint, scale, cx).whitespace_normal())
                })
                .child(
                    Label::new(zh!("wheel.slot.action"))
                        .map(|text| design::body(text, scale))
                        .mt(design::FIELD_GAP),
                )
                .child(
                    main_style::button("wheel-slot-action")
                        .outline()
                        .dropdown_caret(true)
                        .w_full()
                        .accessibility_label(format!("{} · {action}", zh!("wheel.slot.action")))
                        .tooltip(action.clone())
                        .h(lesportal_ui::CompactControlSize::new(scale).face_height())
                        .child(
                            design::auxiliary(div(), scale)
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(action),
                        )
                        .disabled(self.busy())
                        .on_click(cx.listener(|v, _, w, cx| v.toggle_actions(w, cx))),
                )
                .when(required_action, |d| {
                    d.child(design::error(zh!("wheel.slot.actionPrompt"), scale, cx))
                })
                .when_some(unavailable, |d, s| d.child(design::error(s, scale, cx)))
                .when(self.picking_action, |d| d.child(self.picker_pane(w, cx)))
                .child(
                    Label::new(zh!("wheel.slot.title"))
                        .map(|text| design::body(text, scale))
                        .mt(design::FIELD_GAP),
                )
                .child(
                    main_style::input(&self.title)
                        .aria_label(zh!("wheel.slot.title"))
                        .disabled(self.busy()),
                )
                .when(required_title, |d| {
                    d.child(design::error(zh!("wheel.slot.titlePrompt"), scale, cx))
                })
                .child(
                    Label::new(zh!("wheel.slot.icon"))
                        .map(|text| design::body(text, scale))
                        .mt(design::FIELD_GAP),
                )
                .child(self.icon_controls(action_unavailable, scale, cx))
        }
        .when_some(
            self.error.clone().or_else(|| self.favorite_error.clone()),
            |d, reason| d.child(design::error(reason, scale, cx)),
        );
        let viewport = if self.icon_picker.is_some() {
            div()
                .id("wheel-slot-icon-picker")
                .h(available)
                .flex()
                .flex_col()
        } else {
            div().id("wheel-slot-fields").max_h(available)
        };
        ScrollContainer::vertical(viewport.child(form)).with_scrollbar()
    }
}
