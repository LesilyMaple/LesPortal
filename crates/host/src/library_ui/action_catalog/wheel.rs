//! Bind the current catalog identity without reopening the full action picker.
mod picker;

use super::super::wheel_board::{self, position};
use super::*;
use crate::catalog::wheel::{WheelBinding, WheelLayout, WheelSlot, WheelSlotChange};
use crate::library::{WheelCommand, WheelSlotEdit};
use gpui_kit::{App, assets::IconName, component::WindowExt};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Locations,
    Inspect,
    Place,
}

struct WheelForm {
    owner: Entity<LibraryWindow>,
    target: TargetId,
    title: String,
    base: Arc<WheelLayout>,
    // Includes the installation and configuration revision. Only the action
    // contract itself belongs in a persisted WheelBinding.
    contract: Option<String>,
    locations: Vec<(String, u8)>,
    page: Page,
    scope: String,
    ring: u8,
    slot: Option<u8>,
    saving: bool,
    saved_revision: Option<i64>,
    error: Option<String>,
}

fn scene_label(layout: &WheelLayout, scope: &str) -> String {
    let Some(scene) = layout.scene(scope) else {
        return zh!("wheel.catalog.unnamed").into();
    };
    if !scene.apps.is_empty()
        && layout
            .scenes
            .iter()
            .any(|s| s.id != scene.id && s.name() == scene.name())
    {
        return format!("{} · {}", scene.name(), scene.apps[0].exe);
    }
    scene.name().to_owned()
}

fn location(layout: &WheelLayout, scope: &str, slot: u8) -> String {
    format!("{} · {}", scene_label(layout, scope), position(slot))
}

impl LibraryWindow {
    pub(super) fn catalog_wheel_hint(&self, row: &Entry) -> String {
        let Some((scope, slot)) = &row.slots.first else {
            return zh!("wheel.unbound").into();
        };
        let first = format!(
            "{} · {} · {}",
            scene_label(&self.state.wheel, scope),
            wheel_board::RINGS[usize::from(*slot / 8)],
            wheel_board::DIRECTIONS[usize::from(*slot % 8)]
        );
        if row.slots.count == 1 {
            first
        } else {
            format!(zh!("wheel.catalog.count"), first, row.slots.count)
        }
    }

    fn catalog_wheel_binding(&self, target: &TargetId) -> Option<(WheelBinding, String)> {
        if self.page != ShellPage::Catalog
            || self.catalog.current.as_ref() != Some(target)
            || self.exit_requested
            || self.target_edits.saving_target(target)
            || self.catalog.selected()?.blocked.is_some()
            || (target.is_script() && target.config.is_none())
        {
            return None;
        }
        let package = self
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == target.plugin)?;
        if self.target_edit_blocked(Some(package)) {
            return None;
        }
        let action = package
            .manifest
            .actions
            .iter()
            .find(|a| a.action_id == target.action)?;
        let binding = WheelBinding {
            target: target.clone(),
            contract: action.contract_version.clone(),
        };
        let entry = self.state.wheel_entry(&binding).ok()?;
        Some((binding, entry.contract))
    }

    pub(super) fn catalog_wheel_button(
        &self,
        row: &Entry,
        can_assign: bool,
        cx: &mut Context<Self>,
    ) -> Button {
        let target = row.target.clone();
        let label = match row.slots.count {
            0 => zh!("wheel.catalog.choose"),
            1 => zh!("wheel.catalog.one"),
            _ => zh!("wheel.catalog.many"),
        };
        main_style::button("catalog-wheel")
            .link()
            .child(label)
            .child(lesportal_ui::kit_icon(IconName::ChevronRight).size_4())
            .accessibility_label(format!("{} · {label}", row.title))
            .disabled(
                row.slots.count == 0
                    && (!can_assign || self.target_edits.saving_target(&row.target)),
            )
            .on_click(cx.listener(move |view, event, w, cx| {
                if w.has_active_dialog(cx)
                    || !w.is_window_active()
                    || view.page != ShellPage::Catalog
                    || view.catalog.current.as_ref() != Some(&target)
                {
                    return;
                }
                let Some(row) = view.catalog.selected() else {
                    return;
                };
                let base = view.state.wheel.clone();
                let mut locations = Vec::new();
                // Explicit entries only. An inherited global binding is not an
                // additional location, but still makes that slot unavailable.
                for scene in &base.scenes {
                    if let Some(slots) = base.slots.get(&scene.id) {
                        for (&slot, b) in slots {
                            if b.as_ref().is_some_and(|b| b.target == target) {
                                locations.push((scene.id.clone(), slot));
                            }
                        }
                    }
                }
                if let Some(first) = &row.slots.first {
                    locations.sort_by_key(|p| p != first);
                }
                let contract = view
                    .catalog_wheel_binding(&target)
                    .map(|(_, contract)| contract);
                let page = if locations.is_empty() {
                    Page::Place
                } else {
                    Page::Locations
                };
                if page == Page::Place && contract.is_none() {
                    return;
                }
                let owner = cx.entity();
                let form = cx.new(|cx: &mut Context<WheelForm>| {
                    cx.observe_in(&owner, w, WheelForm::settle).detach();
                    WheelForm {
                        owner,
                        target: target.clone(),
                        title: row.title.clone(),
                        base,
                        contract,
                        locations,
                        page,
                        scope: String::new(),
                        ring: 0,
                        slot: None,
                        saving: false,
                        saved_revision: None,
                        error: None,
                    }
                });
                modal::open_editor(
                    form,
                    if page == Page::Place {
                        zh!("wheel.catalog.pick")
                    } else {
                        zh!("wheel.catalog.title")
                    },
                    px(500.),
                    modal::origin(event),
                    WheelForm::footer,
                    w,
                    cx,
                );
            }))
    }
}

impl modal::Editor for WheelForm {
    fn dirty(&self, _: &App) -> bool {
        self.page == Page::Place && self.slot.is_some()
    }
    fn saving(&self) -> bool {
        self.saving
    }
}

impl WheelForm {
    fn current(&self, view: &LibraryWindow) -> bool {
        view.page == ShellPage::Catalog
            && view.catalog.current.as_ref() == Some(&self.target)
            && view.state.wheel.revision == self.base.revision
            && !view.exit_requested
            && !view.state.activity.closing
    }

    fn binding(&self, view: &LibraryWindow) -> Option<WheelBinding> {
        let contract = self.contract.as_ref()?;
        let (binding, now) = view.catalog_wheel_binding(&self.target)?;
        (contract == &now).then_some(binding)
    }

    fn can_clear(&self, view: &LibraryWindow) -> bool {
        let pkg = view
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == self.target.plugin);
        !view.target_edit_blocked(pkg)
            && !view.target_edits.saving_target(&self.target)
            && self.slot.is_some_and(|slot| {
                self.locations
                    .iter()
                    .any(|(id, n)| id == &self.scope && *n == slot)
            })
    }

    fn settle(&mut self, owner: Entity<LibraryWindow>, w: &mut Window, cx: &mut Context<Self>) {
        let state = &owner.read(cx).state;
        if state.activity.closing
            || self
                .saved_revision
                .is_some_and(|revision| state.wheel.revision >= revision)
        {
            modal::close(cx.entity_id(), w, cx);
        } else {
            cx.notify();
        }
    }

    fn persist(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let view = self.owner.read(cx);
        if self.saving || modal::closing(cx.entity_id(), cx) || !self.current(view) {
            return;
        }
        let Some(slot) = self.slot else { return };
        let value = match self.page {
            Page::Inspect if self.can_clear(view) => None,
            Page::Place
                if slot < 24
                    && self.base.scene(&self.scope).is_some()
                    && self.base.effective(&self.scope, slot).0.is_none() =>
            {
                let Some(binding) = self.binding(view) else {
                    return;
                };
                Some(WheelSlot {
                    binding,
                    appearance: Default::default(),
                })
            }
            _ => return,
        };
        let (reply, receive) = async_channel::bounded(1);
        let command = WheelCommand::SaveSlots {
            base: self.base.clone(),
            source: self.scope.clone(),
            edit: WheelSlotEdit::Editor(slot),
            changes: vec![WheelSlotChange { slot, value }],
            reply,
        };
        if view.commands.send(Command::Wheel(command)).is_err() {
            crate::platform_log::record("wheel_slot_submit", None, None);
            self.error = Some(zh!("wheel.ended").into());
            cx.notify();
            return;
        }
        self.saving = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(w, async move |form, cx| {
            let result = receive
                .recv()
                .await
                .unwrap_or_else(|_| Err(zh!("wheel.ended").into()));
            let _ = cx.update(|w, app| {
                let _ = form.update(app, |f, cx| match result {
                    Ok(revision) => {
                        f.saved_revision = Some(revision);
                        f.settle(f.owner.clone(), w, cx);
                    }
                    Err(reason) => {
                        f.saving = false;
                        f.error = Some(crate::library::public_error("wheel_command", &reason));
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    fn footer(form: &Entity<Self>, cx: &App) -> Div {
        let f = form.read(cx);
        let id = form.entity_id();
        let view = f.owner.read(cx);
        let locked = f.saving || !f.current(view);
        let action = form.clone();
        let mut buttons = design::actions().justify_end();
        if f.page == Page::Inspect {
            let clear = form.clone();
            buttons = buttons.child(
                main_style::button("catalog-wheel-clear")
                    .tab_index(1)
                    .danger()
                    .label(zh!("wheel.catalog.remove"))
                    .disabled(locked || !f.can_clear(view))
                    .on_click(move |_, w, cx| clear.update(cx, |f, cx| f.persist(w, cx))),
            );
        }
        buttons = buttons.child(
            main_style::button("catalog-wheel-cancel")
                .outline()
                .label(if f.page == Page::Place {
                    zh!("library.cancel")
                } else {
                    zh!("wheel.catalog.end")
                })
                .disabled(f.saving)
                .on_click(move |_, w, cx| {
                    modal::close(id, w, cx);
                }),
        );
        let button = match f.page {
            Page::Locations => main_style::button("catalog-wheel-add")
                .primary()
                .label(zh!("wheel.catalog.add"))
                .disabled(locked || f.binding(view).is_none())
                .on_click(move |_, _, cx| {
                    action.update(cx, |f, cx| {
                        f.change(Page::Place, String::new(), 0, None, cx);
                    })
                }),
            Page::Place => main_style::button("catalog-wheel-save")
                .primary()
                .label(zh!("wheel.catalog.save"))
                .disabled(locked || f.binding(view).is_none() || f.slot.is_none())
                .on_click(move |_, w, cx| action.update(cx, |f, cx| f.persist(w, cx))),
            Page::Inspect => main_style::button("catalog-wheel-locate")
                .outline()
                .label(zh!("wheel.catalog.locate"))
                .disabled(locked)
                .on_click(move |_, w, cx| {
                    let f = action.read(cx);
                    let Some(slot) = f.slot else { return };
                    if f.saving || !f.current(f.owner.read(cx)) {
                        return;
                    }
                    let owner = f.owner.clone();
                    let scope = f.scope.clone();
                    let target = f.target.clone();
                    modal::close_then(id, w, cx, move |w, cx| {
                        owner.update(cx, |view, cx| {
                            if view.page == ShellPage::Catalog
                                && view
                                    .state
                                    .wheel
                                    .slots
                                    .get(&scope)
                                    .and_then(|slots| slots.get(&slot))
                                    .and_then(Option::as_ref)
                                    .is_some_and(|b| b.target == target)
                            {
                                view.locate_catalog_slot(scope, slot, w, cx);
                                view.navigate_window(ShellPage::Wheel, w, cx);
                            }
                        });
                    });
                }),
        };
        buttons.child(button)
    }
}
