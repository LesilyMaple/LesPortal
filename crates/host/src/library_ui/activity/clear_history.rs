//! History is cleared for a whole plugin or AI service, never just the rows on screen.
use super::*;
use crate::main_style;
use gpui_kit::{App, Div, component::WindowExt, px};

#[derive(Clone, PartialEq)]
struct ClearScope {
    target: crate::library::HistoryClearTarget,
    name: String,
}

impl ClearScope {
    fn capture(view: &LibraryWindow) -> Option<Self> {
        if view.page != ShellPage::Tasks
            || view.pending.is_some()
            || view.picking
            || view.exit_requested
        {
            return None;
        }
        let target = view.state.history_clear_target()?;
        Some(Self {
            name: plugin_name(&view.state, &target.id),
            target,
        })
    }
}

impl LibraryWindow {
    pub(super) fn clear_history_button(&self, id: &str, cx: &mut Context<Self>) -> Button {
        let scope = ClearScope::capture(self);
        main_style::button("clear-history")
            .outline()
            .label(if id == AI_SERVICE {
                zh!("host.ai.clearHistory")
            } else {
                zh!("task.clear")
            })
            .disabled(scope.is_none())
            .on_click(cx.listener(move |view, event, window, cx| {
                let Some(scope) = &scope else { return };
                if window.has_active_dialog(cx)
                    || !window.is_window_active()
                    || ClearScope::capture(view).as_ref() != Some(scope)
                {
                    return;
                }
                let owner = cx.entity();
                let form = cx.new(|cx: &mut Context<ClearForm>| {
                    cx.observe(&owner, |form, owner, cx| {
                        // Returning to an old filter must not revive its confirmation.
                        if !form.current(owner.read(cx)) {
                            form.expired = true;
                        }
                        cx.notify();
                    })
                    .detach();
                    ClearForm {
                        owner,
                        scope: scope.clone(),
                        expired: false,
                        show_changed: false,
                    }
                });
                modal::open_confirm(
                    form,
                    zh!("host.task.clearTitle"),
                    px(500.),
                    modal::origin(event),
                    ClearForm::footer,
                    |_, _, _| true,
                    window,
                    cx,
                );
            }))
    }
}

struct ClearForm {
    owner: Entity<LibraryWindow>,
    scope: ClearScope,
    expired: bool,
    show_changed: bool,
}

impl ClearForm {
    fn current(&self, view: &LibraryWindow) -> bool {
        !self.expired && ClearScope::capture(view).as_ref() == Some(&self.scope)
    }

    fn footer(form: &Entity<Self>, cx: &App) -> Div {
        let state = form.read(cx);
        let id = form.entity_id();
        let confirm = form.clone();
        design::actions()
            .justify_end()
            // Kit gives initial focus to the first tab stop.
            .child(
                main_style::button("cancel-clear-history")
                    .outline()
                    .label(zh!("library.cancel"))
                    .on_click(move |_, window, cx| {
                        modal::close(id, window, cx);
                    }),
            )
            .child(
                main_style::button("confirm-clear")
                    .danger()
                    .label(zh!("host.task.clearConfirmation"))
                    .disabled(!state.current(state.owner.read(cx)))
                    .on_click(move |_, window, cx| {
                        let state = confirm.read(cx);
                        if !state.current(state.owner.read(cx)) {
                            return;
                        }
                        let owner = state.owner.clone();
                        let target = state.scope.target.clone();
                        if !modal::close(id, window, cx) {
                            return;
                        }
                        owner.update(cx, |view, cx| {
                            view.send(Command::Activity(ActivityCommand::Clear(target)), cx);
                        });
                    }),
            )
    }
}

impl Render for ClearForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let owner = self.owner.read(cx);
        if !modal::closing(cx.entity_id(), cx) {
            self.show_changed = !self.current(owner);
        }
        let scale = owner.manager.text_scale;
        let detail = if self.scope.target.id == AI_SERVICE {
            zh!("host.task.clearAiScope")
        } else {
            zh!("host.task.clearPluginScope")
        };
        design::group()
            .child(
                design::section_title(
                    format!(zh!("host.task.clearTarget"), self.scope.name),
                    scale,
                )
                .whitespace_normal(),
            )
            .child(design::body(Label::new(detail), scale).whitespace_normal())
            .child(design::feedback_row(
                design::FeedbackTone::Warning,
                zh!("host.task.clearWarning"),
                scale,
                cx,
            ))
            .when(self.show_changed, |body| {
                body.child(design::error(zh!("host.task.clearChanged"), scale, cx))
            })
    }
}
