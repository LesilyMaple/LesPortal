use super::*;
use crate::catalog::wheel::{WheelSlot, WheelSlotChange};
use crate::library::WheelSlotEdit;
use crate::library_ui::wheel_board::position;
use gpui_kit::{App, component::WindowExt};

#[derive(Clone, Copy)]
enum Placement {
    Copy,
    Move,
    Swap,
}

struct DropDialog {
    commands: CommandSender,
    base: Arc<WheelLayout>,
    scope: String,
    from: u8,
    to: u8,
    source: WheelSlot,
    destination: Option<WheelSlot>,
    owns_source: bool,
    owns_destination: bool,
    saving: bool,
    error: Option<String>,
}

pub(super) fn open(
    owner: &LibraryWindow,
    base: Arc<WheelLayout>,
    scope: String,
    from: u8,
    to: u8,
    at: gpui_kit::Point<gpui_kit::Pixels>,
    w: &mut Window,
    cx: &mut Context<LibraryWindow>,
) {
    if w.has_active_dialog(cx) {
        return;
    }
    let Some(source) = base.effective_slot(&scope, from) else {
        return;
    };
    let destination = base.effective_slot(&scope, to);
    let stored = base.slots.get(&scope);
    let owns_source = stored.is_some_and(|s| s.contains_key(&from));
    let owns_destination = stored.is_some_and(|s| s.contains_key(&to)) && destination.is_some();
    let form = cx.new(|_| DropDialog {
        commands: owner.commands.clone(),
        base,
        scope,
        from,
        to,
        source,
        destination,
        owns_source,
        owns_destination,
        saving: false,
        error: None,
    });
    let title = format!(zh!("wheel.dropFromTo"), position(from), position(to));
    modal::open_confirm(
        form,
        title,
        gpui_kit::px(448.),
        at,
        DropDialog::footer,
        |form, _, cx| !form.read(cx).saving,
        w,
        cx,
    );
}

impl DropDialog {
    fn footer(form: &Entity<Self>, cx: &App) -> Div {
        let state = form.read(cx);
        let cancel = form.clone();
        let occupied = state.destination.is_some();
        let mut footer = design::actions().justify_end().child(
            main_style::button("wheel-drop-cancel")
                .outline()
                .label(zh!("library.cancel"))
                .disabled(state.saving)
                .on_click(move |_, w, cx| {
                    if !cancel.read(cx).saving {
                        modal::close(cancel.entity_id(), w, cx);
                    }
                }),
        );
        let options = [
            (
                Placement::Copy,
                if occupied {
                    zh!("wheel.replaceCopy")
                } else {
                    zh!("wheel.copy")
                },
                true,
            ),
            (
                Placement::Move,
                if occupied {
                    zh!("wheel.overwrite")
                } else {
                    zh!("wheel.move")
                },
                state.owns_source,
            ),
            (
                Placement::Swap,
                zh!("wheel.swap"),
                state.owns_source && state.owns_destination,
            ),
        ];
        for (placement, label, allowed) in options {
            if allowed {
                let form = form.clone();
                footer = footer.child(
                    main_style::button(label)
                        .outline()
                        .label(label)
                        .disabled(state.saving)
                        .on_click(move |_, w, cx| {
                            form.update(cx, |d, cx| d.save(placement, w, cx))
                        }),
                );
            }
        }
        footer
    }

    fn save(&mut self, placement: Placement, w: &mut Window, cx: &mut Context<Self>) {
        if self.saving || modal::closing(cx.entity_id(), cx) {
            return;
        }
        let mut changes = vec![WheelSlotChange {
            slot: self.to,
            value: Some(self.source.clone()),
        }];
        match placement {
            Placement::Copy => {}
            Placement::Move => changes.push(WheelSlotChange {
                slot: self.from,
                value: None,
            }),
            Placement::Swap => changes.push(WheelSlotChange {
                slot: self.from,
                value: self.destination.clone(),
            }),
        }
        let (reply, rx) = async_channel::bounded(1);
        let command = WheelCommand::SaveSlots {
            base: self.base.clone(),
            source: self.scope.clone(),
            edit: WheelSlotEdit::Drag([self.from, self.to]),
            changes,
            reply,
        };
        if self.commands.send(Command::Wheel(command)).is_err() {
            crate::platform_log::record("wheel_drop_submit", None, None);
            self.error = Some(zh!("wheel.ended").into());
            cx.notify();
            return;
        }
        self.saving = true;
        cx.notify();
        cx.spawn_in(w, async move |form, cx| {
            let result = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(zh!("wheel.ended").into()));
            let _ = cx.update(|w, app| {
                let _ = form.update(app, |form, cx| match result {
                    Ok(_) => {
                        modal::close(cx.entity_id(), w, cx);
                    }
                    Err(error) => {
                        form.saving = false;
                        form.error = Some(crate::library::public_error("wheel_command", &error));
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }
}

impl Render for DropDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hint = if self.destination.is_some() {
            zh!("wheel.dropOccupied")
        } else {
            zh!("wheel.dropEmpty")
        };
        let scale = lesportal_ui::system_text_scale();
        design::field()
            .child(
                Label::new(hint)
                    .whitespace_normal()
                    .map(|text| design::body(text, scale)),
            )
            .when(!self.owns_source, |el| {
                el.child(design::muted(zh!("wheel.dropInherited"), scale, cx))
            })
            .when_some(self.error.clone(), |el, message| {
                el.child(design::error(message, scale, cx))
            })
    }
}
