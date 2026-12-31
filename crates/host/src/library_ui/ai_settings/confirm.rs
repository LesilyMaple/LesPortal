//! Shared confirmation for page drafts and deletion of a saved model connection.
use super::*;
use gpui_kit::{EntityId, Pixels, Point, component::WindowExt, px};

#[derive(Clone, Copy)]
enum Draft {
    Ai(EntityId),
    Search(EntityId),
}

impl Draft {
    fn current(self, view: &LibraryWindow, cx: &App) -> bool {
        match self {
            Self::Ai(id) => {
                view.page == ShellPage::Ai
                    && view
                        .ai_editor
                        .as_ref()
                        .is_some_and(|e| e.name.entity_id() == id && e.saving.is_none())
            }
            Self::Search(id) => {
                !view.saving_form() && view.search_draft(cx).is_some_and(|e| e.id() == id)
            }
        }
    }
}

#[derive(Clone)]
enum Decision {
    Discard {
        editor: Draft,
        destination: ShellPage,
    },
    Delete {
        id: String,
        revision: i64,
        was_default: bool,
    },
}

struct Confirm {
    owner: Entity<LibraryWindow>,
    action: Decision,
    message: String,
    expired: bool,
}

impl LibraryWindow {
    pub(in crate::library_ui) fn ai_draft_dirty(&self, cx: &App) -> bool {
        self.ai_editor.as_ref().is_some_and(|e| e.dirty(cx))
    }

    pub(in crate::library_ui) fn navigate_from_control(
        &mut self,
        destination: ShellPage,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != destination
            && let Some(editor) = self.search_draft(cx)
        {
            if !self.saving_form() {
                Confirm::open(
                    Decision::Discard {
                        editor: Draft::Search(editor.id()),
                        destination,
                    },
                    editor.discard_prompt(),
                    at,
                    window,
                    cx,
                );
            }
            return;
        }
        if let Some(editor) = &self.ai_editor
            && self.page != destination
            && editor.dirty(cx)
        {
            if editor.saving.is_some() {
                return;
            }
            let text = editor.name.read(cx).value();
            let name = if text.trim().is_empty() {
                zh!("host.ai.newConnection")
            } else {
                text.trim()
            };
            Confirm::open(
                Decision::Discard {
                    editor: Draft::Ai(editor.name.entity_id()),
                    destination,
                },
                format!(zh!("host.ai.discardPrompt"), name),
                at,
                window,
                cx,
            );
            return;
        }
        self.navigate_window(destination, window, cx);
    }

    pub(super) fn confirm_ai_delete(
        &self,
        connection: AiConnection,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        Confirm::open(
            Decision::Delete {
                id: connection.id,
                revision: connection.revision,
                was_default: connection.is_default,
            },
            format!(zh!("host.ai.deletePrompt"), connection.name),
            at,
            window,
            cx,
        );
    }
}

impl Confirm {
    fn open(
        action: Decision,
        message: String,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<LibraryWindow>,
    ) {
        if window.has_active_dialog(cx) || !window.is_window_active() {
            return;
        }
        let owner = cx.entity();
        let title = match &action {
            Decision::Discard { .. } => zh!("host.ai.discardTitle"),
            Decision::Delete { .. } => zh!("host.ai.deleteTitle"),
        };
        let form = cx.new(|cx: &mut Context<Self>| {
            cx.observe(&owner, |form, _, cx| {
                if !form.current(cx) {
                    form.expired = true;
                }
                cx.notify();
            })
            .detach();
            Self {
                owner,
                action,
                message,
                expired: false,
            }
        });
        modal::open_confirm(
            form,
            title,
            px(480.),
            at,
            Self::footer,
            |_, _, _| true,
            window,
            cx,
        );
    }

    fn current(&self, cx: &App) -> bool {
        let view = self.owner.read(cx);
        if self.expired || view.state.activity.closing || view.exit_requested {
            return false;
        }
        match &self.action {
            Decision::Discard { editor, .. } => editor.current(view, cx),
            Decision::Delete {
                id,
                revision,
                was_default,
            } => {
                view.page == ShellPage::Ai
                    && view.state.writable
                    && view.pending.is_none()
                    && view.ai_editor.is_none()
                    && view.state.ai.connections.iter().any(|p| {
                        p.id == *id && p.revision == *revision && p.is_default == *was_default
                    })
            }
        }
    }

    fn footer(form: &Entity<Self>, cx: &App) -> Div {
        let state = form.read(cx);
        let id = form.entity_id();
        let (cancel, accept) = match &state.action {
            Decision::Discard { .. } => (zh!("host.ai.keepEditing"), zh!("host.ai.discard")),
            Decision::Delete { .. } => (zh!("host.ai.cancel"), zh!("host.ai.deleteAction")),
        };
        let confirm = form.clone();
        design::actions()
            .justify_end()
            .child(
                main_style::button("ai-cancel-confirm")
                    .outline()
                    .label(cancel)
                    .on_click(move |_, w, cx| {
                        modal::close(id, w, cx);
                    }),
            )
            .child(
                main_style::button("ai-accept-confirm")
                    .danger()
                    .label(accept)
                    .disabled(!state.current(cx))
                    .on_click(move |_, w, cx| {
                        let state = confirm.read(cx);
                        if !state.current(cx) {
                            return;
                        }
                        let owner = state.owner.clone();
                        match state.action.clone() {
                            Decision::Discard {
                                editor,
                                destination,
                            } => {
                                modal::close_then(id, w, cx, move |w, cx| {
                                    owner.update(cx, |view, cx| {
                                        if view.state.activity.closing
                                            || view.exit_requested
                                            || view.saving_form()
                                            || !editor.current(view, cx)
                                        {
                                            return;
                                        }
                                        if let ShellPage::Plugin(id) = &destination
                                            && !view
                                                .state
                                                .packages
                                                .iter()
                                                .any(|p| p.manifest.plugin_id == *id)
                                        {
                                            view.local_error = Some(zh!("manager.outdated").into());
                                            cx.notify();
                                            return;
                                        }
                                        match editor {
                                            Draft::Ai(_) => view.ai_editor = None,
                                            Draft::Search(_) => {
                                                view.search_editor = None;
                                                if destination == ShellPage::Manage {
                                                    view.manage_plugin(
                                                        &view.selected.clone(),
                                                        w,
                                                        cx,
                                                    );
                                                    return;
                                                }
                                            }
                                        }
                                        view.navigate_window(destination, w, cx);
                                    });
                                });
                            }
                            Decision::Delete {
                                id: profile,
                                revision,
                                ..
                            } => {
                                if modal::close(id, w, cx) {
                                    owner.update(cx, |v, cx| {
                                        v.send(
                                            Command::AiSettings(AiSettingsCommand::Delete(
                                                profile, revision,
                                            )),
                                            cx,
                                        );
                                    });
                                }
                            }
                        }
                    }),
            )
    }
}

impl Render for Confirm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scale = self.owner.read(cx).manager.text_scale;
        let default = matches!(
            self.action,
            Decision::Delete {
                was_default: true,
                ..
            }
        );
        design::group()
            .child(design::body(Label::new(self.message.clone()), scale).whitespace_normal())
            .when(default, |body| {
                body.child(design::feedback_row(
                    design::FeedbackTone::Warning,
                    zh!("host.ai.deleteDefault"),
                    scale,
                    cx,
                ))
            })
            .when(
                !modal::closing(cx.entity_id(), cx) && !self.current(cx),
                |body| {
                    let message = match self.action {
                        Decision::Discard {
                            editor: Draft::Search(_),
                            ..
                        } => zh!("host.governance.changedSetting"),
                        _ => zh!("host.ai.staleSelection"),
                    };
                    body.child(design::error(message, scale, cx))
                },
            )
    }
}
