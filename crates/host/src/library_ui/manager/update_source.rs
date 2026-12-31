use super::super::plugin_settings_header::Installation;
use super::*;
use crate::library::OfficialCommand;
use gpui_kit::{Point, WeakEntity, component::WindowExt};

struct SourceForm {
    owner: WeakEntity<LibraryWindow>,
    target: Installation,
    default_source: String,
    original: String,
    input: Entity<InputState>,
    pending: Option<u64>,
    error: Option<String>,
}

impl LibraryWindow {
    pub(super) fn edit_update_source(
        &mut self,
        target: &Installation,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != ShellPage::Manage
            || !self.state.official.available
            || self.official_busy()
            || window.has_active_dialog(cx)
        {
            return;
        }
        let Some(package) = target.current(self) else {
            self.local_error = Some(zh!("manager.outdated").into());
            cx.notify();
            return;
        };
        if !target.can_change(self, cx) {
            return;
        }
        let title = format!(zh!("manager.sourceTitle"), package.manifest.name);
        let default_source = self
            .state
            .default_update_source(package)
            .unwrap_or(zh!("manager.sourceNone"))
            .to_owned();
        let original = self
            .state
            .update_override(&target.id)
            .unwrap_or_default()
            .to_owned();
        self.forms.open_source(&target.id);
        let owner = cx.entity();
        let form = cx.new(|cx: &mut Context<SourceForm>| {
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(zh!("manager.sourceExample"))
                    .default_value(original.clone())
            });
            cx.subscribe_in(&input, window, |form, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) && form.pending.is_none() {
                    form.error = None;
                    cx.notify();
                }
            })
            .detach();
            cx.observe_in(&owner, window, SourceForm::settle).detach();
            SourceForm {
                owner: owner.downgrade(),
                target: target.clone(),
                default_source,
                original,
                input,
                pending: None,
                error: None,
            }
        });
        modal::open_editor(form, title, px(500.), at, SourceForm::footer, window, cx);
    }
}

impl modal::Editor for SourceForm {
    fn dirty(&self, cx: &App) -> bool {
        self.input.read(cx).value().trim() != self.original
    }

    fn saving(&self) -> bool {
        self.pending.is_some()
    }
}

impl SourceForm {
    fn submit(&mut self, cx: &mut Context<Self>) {
        let url = self.input.read(cx).value().trim().to_owned();
        if self.pending.is_some() || url == self.original || modal::closing(cx.entity_id(), cx) {
            return;
        }
        if !url.is_empty() && lesportal_protocol::github_repository(&url).is_none() {
            self.error = Some(zh!("manager.sourceInvalid").into());
            cx.notify();
            return;
        }
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        self.error = None;
        let dialog = cx.weak_entity();
        owner.update(cx, |view, cx| {
            let Some(package) = self.target.current(view) else {
                self.error = Some(zh!("manager.outdated").into());
                return;
            };
            if view.page != ShellPage::Manage
                || !view.state.official.available
                || view.official_busy()
                || !self.target.can_change(view, cx)
            {
                self.error = Some(zh!("platform.busy").into());
                return;
            }
            let command = OfficialCommand::SetSource {
                plugin: self.target.id.clone(),
                hash: package.content_hash.clone(),
                source: package.source.clone(),
                url,
            };
            match view.send_dialog(Command::Official(command), dialog, cx) {
                Ok(id) => self.pending = Some(id),
                Err(message) => self.error = Some(message),
            }
        });
        cx.notify();
    }

    fn settle(
        &mut self,
        owner: Entity<LibraryWindow>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(result) = self.pending.and_then(|id| owner.read(cx).form_result(id)) else {
            return;
        };
        self.pending = None;
        if let Err(message) = result {
            self.error = Some(message);
            cx.notify();
        } else {
            modal::close(cx.entity_id(), window, cx);
        }
    }

    fn footer(form: &Entity<Self>, cx: &App) -> Div {
        let state = form.read(cx);
        let pending = state.pending.is_some();
        let changed = modal::Editor::dirty(state, cx);
        let cancel = form.clone();
        let save = form.clone();
        design::actions()
            .justify_end()
            .child(
                main_style::button("cancel-update-source")
                    .outline()
                    .label(zh!("library.cancel"))
                    .disabled(pending)
                    .on_click(move |_, w, cx| {
                        if cancel.read(cx).pending.is_none() {
                            modal::close(cancel.entity_id(), w, cx);
                        }
                    }),
            )
            .child(
                main_style::button("save-update-source")
                    .primary()
                    .label(zh!("host.governance.save"))
                    .disabled(pending || !changed)
                    .on_click(move |_, _, cx| save.update(cx, |form, cx| form.submit(cx))),
            )
    }
}

impl Render for SourceForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scale = system_text_scale();
        let pending = self.pending.is_some();
        design::field()
            .w_full()
            .child(design::muted(
                format!(zh!("manager.sourceDefault"), self.default_source),
                scale,
                cx,
            ))
            .child(
                design::form_row()
                    .flex_wrap()
                    .child(design::body(
                        Label::new(zh!("manager.sourceOverride")),
                        scale,
                    ))
                    .child(
                        main_style::button("reset-update-source")
                            .ghost()
                            .label(zh!("manager.sourceReset"))
                            .disabled(pending || self.input.read(cx).value().is_empty())
                            .on_click(cx.listener(|form, _, w, cx| {
                                if form.pending.is_none() {
                                    form.error = None;
                                    form.input
                                        .update(cx, |input, cx| input.set_value("", w, cx));
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .child(
                main_style::input(&self.input)
                    .aria_label(zh!("manager.sourceOverride"))
                    .disabled(pending),
            )
            .children(design::save_feedback(
                pending,
                self.error.as_deref(),
                scale,
                cx,
            ))
            .child(design::muted(zh!("manager.sourceHint"), scale, cx))
    }
}
