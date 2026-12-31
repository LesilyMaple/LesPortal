use super::*;
use gpui_kit::{App, component::WindowExt};
use lesportal_ui::{IconEvent, IconPicker, IconSurface, IconView, ScriptIcon};

struct IconEditor {
    commands: CommandSender,
    target: TargetId,
    contract: String,
    previous: ScriptIcon,
    picker: Entity<IconPicker>,
    saving: bool,
    error: Option<String>,
    favorite_error: Option<String>,
}

impl LibraryWindow {
    pub(super) fn catalog_icon_button(
        &self,
        row: &Entry,
        package: Option<&InstalledPackage>,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Button {
        let target = row.target.clone();
        let contract = package.and_then(|p| {
            if let Some(id) = &target.config
                && !p
                    .named_configs
                    .iter()
                    .any(|c| c.action == target.action && c.id == *id)
            {
                return None;
            }
            p.action_contract(&target.action)
        });
        let title = format!("{} · {}", zh!("host.icons.pick"), row.title);
        main_style::button("catalog-pick-icon")
            .ghost()
            .p_0()
            .size(design::TARGET_HEIGHT)
            .disabled(busy || contract.is_none())
            .tooltip(zh!("host.icons.pick"))
            .accessibility_label(title.clone())
            .child(IconView::styled(
                &icons::with_placeholder(self.state.target_icon(&target), &target),
                IconSurface::Detail,
                cx,
            ))
            .on_click(cx.listener(move |v, event, w, cx| {
                let Some(contract) = &contract else { return };
                if w.has_active_dialog(cx) {
                    return;
                }
                let previous = v.state.icons.get(&target).cloned().unwrap_or_default();
                let inherited = icons::with_placeholder(v.state.inherited_icon(&target), &target);
                let (picker, shown) =
                    v.new_icon_picker(previous.manual(), inherited, zh!("host.icons.reset"), w, cx);
                picker.update(cx, |v, _| v.delegate_escape_to_dialog());
                let form = cx.new(|cx| {
                    cx.observe(&picker, |_, _, cx| cx.notify()).detach();
                    cx.subscribe_in(
                        &picker,
                        w,
                        |editor: &mut IconEditor, _, event: &IconEvent, w, cx| {
                            editor.event(event, w, cx)
                        },
                    )
                    .detach();
                    IconEditor {
                        commands: v.commands.clone(),
                        target: target.clone(),
                        contract: contract.clone(),
                        previous,
                        picker: picker.clone(),
                        saving: false,
                        error: None,
                        favorite_error: None,
                    }
                });
                v.track_icon_favorites(
                    &picker,
                    shown,
                    form.downgrade(),
                    |v, reason| v.favorite_error = reason,
                    cx,
                );
                modal::Modal::new(form, px(540.), Some(modal::origin(event)))
                    .title(title.clone())
                    .open_editor(w, cx);
                w.defer(cx, move |w, cx| picker.update(cx, |v, cx| v.focus(w, cx)));
            }))
    }
}

impl modal::Editor for IconEditor {
    fn dirty(&self, cx: &App) -> bool {
        self.picker.read(cx).has_changes(&self.previous.manual())
    }

    fn saving(&self) -> bool {
        self.saving
    }
}

impl IconEditor {
    fn event(&mut self, event: &IconEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.saving || modal::closing(cx.entity_id(), cx) {
            return;
        }
        match event {
            IconEvent::Cancel => {
                modal::close(cx.entity_id(), w, cx);
            }
            IconEvent::History(_) => {} // The main window owns these writes.
            IconEvent::Failed(step, code) => crate::platform_log::record(step, None, *code),
            IconEvent::Apply(_) => {
                let icon = self.picker.read(cx).appearance();
                if icon == self.previous.manual() {
                    modal::close(cx.entity_id(), w, cx);
                    return;
                }
                let (reply, receive) = async_channel::bounded(1);
                let command = PanelCommand::SetIcon {
                    target: self.target.clone(),
                    expected_contract: self.contract.clone(),
                    previous: self.previous.clone(),
                    icon,
                    reply: Some(reply),
                };
                if self.commands.send(Command::Panel(command)).is_err() {
                    crate::platform_log::record("action_icon_submit", None, None);
                    self.error = Some(zh!("library.serviceEnded").into());
                    cx.notify();
                    return;
                }
                self.error = None;
                self.saving = true;
                self.picker.update(cx, |v, cx| v.set_saving(true, cx));
                cx.notify();
                cx.spawn_in(w, async move |view, cx| {
                    let result = receive
                        .recv()
                        .await
                        .unwrap_or_else(|_| Err(zh!("library.serviceEnded").into()));
                    let _ = cx.update(|w, app| {
                        let _ = view.update(app, |v, cx| {
                            v.saving = false;
                            v.picker
                                .update(cx, |picker, cx| picker.set_saving(false, cx));
                            match result {
                                Ok(()) => {
                                    modal::close(cx.entity_id(), w, cx);
                                }
                                Err(reason) => {
                                    v.error =
                                        Some(crate::library::public_error("action_icon", &reason));
                                    cx.notify();
                                }
                            }
                        });
                    });
                })
                .detach();
            }
        }
    }
}

impl Render for IconEditor {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ScrollContainer::vertical(
            div()
                .id("catalog-icon-fields")
                .h((w.viewport_size().height - px(136.)).max(px(100.)))
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .pr(design::SCROLL_GUTTER)
                .child(self.picker.clone())
                .when_some(
                    self.error.clone().or_else(|| self.favorite_error.clone()),
                    |d, s| d.child(design::error(s, lesportal_ui::system_text_scale(), cx)),
                ),
        )
        .with_scrollbar()
    }
}
