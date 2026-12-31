//! The title and every dismissal request read the same live draft.
use super::*;
use gpui_kit::component::{Icon, IconName, button::ButtonVariants};
use lesportal_ui::{design::Disableable, zh};
use std::time::Duration;

pub(in crate::library_ui) trait Editor: Render + Sized {
    fn dirty(&self, cx: &App) -> bool;
    fn saving(&self) -> bool;

    /// Give an open child picker the first chance to handle Escape or the backdrop.
    fn back(_: &Entity<Self>, _: &mut Window, _: &mut App) -> bool {
        false
    }

    fn cancel(form: &Entity<Self>, w: &mut Window, cx: &mut App) {
        close(form.entity_id(), w, cx);
    }
}

#[derive(PartialEq)]
pub(in crate::library_ui) enum State {
    Clean,
    Dirty,
    Saving,
}

pub(super) enum Kind<T: Render> {
    Details,
    Confirm(Cancel<T>),
    Editor {
        back: Cancel<T>,
        cancel: fn(&Entity<T>, &mut Window, &mut App),
    },
}

pub(in crate::library_ui) fn open_editor<T: Editor>(
    form: Entity<T>,
    title: impl Into<SharedString>,
    width: Pixels,
    at: Point<Pixels>,
    footer: Footer<T>,
    window: &mut Window,
    cx: &mut App,
) {
    let mut modal = Modal::new(form, width, Some(at)).title(title);
    modal.footer = Some(footer);
    modal.open_editor(window, cx);
}

impl<T: Editor> Modal<T> {
    pub(in crate::library_ui) fn open_editor(mut self, window: &mut Window, cx: &mut App) {
        self.kind = Kind::Editor {
            back: T::back,
            cancel: T::cancel,
        };
        self.draft_state(|form, cx| {
            if form.saving() {
                State::Saving
            } else if form.dirty(cx) {
                State::Dirty
            } else {
                State::Clean
            }
        })
        .open(window, cx);
    }
}

impl<T: Render> Modal<T> {
    pub(super) fn request_cancel(
        self: &Rc<Self>,
        exit: &Rc<exit::Exit>,
        explicit: bool,
        w: &mut Window,
        cx: &mut App,
    ) {
        if exit.started.get() {
            return;
        }
        let state = (self.draft_state)(self.body.read(cx), cx);
        if state == State::Saving {
            return;
        }
        if !explicit {
            if let Kind::Editor { back, .. } = self.kind
                && back(&self.body, w, cx)
            {
                return;
            }
            if state == State::Dirty {
                w.prevent_default();
                self.remind(w, cx);
                return;
            }
        }
        match self.kind {
            Kind::Editor { cancel, .. } => {
                cancel(&self.body, w, cx);
                return;
            }
            Kind::Confirm(allow) if !allow(&self.body, w, cx) => return,
            _ => {}
        }
        let done = self.dismiss.clone().map(|dismiss| {
            Box::new(move |_: &mut Window, cx: &mut App| dismiss(cx)) as exit::AfterClose
        });
        exit.start(w, cx, done);
    }

    fn remind(self: &Rc<Self>, w: &mut Window, cx: &App) {
        // Replacing the task cancels the previous deadline. A timer must never
        // retain an abandoned dialog or clear a newer dialog's status.
        let weak = Rc::downgrade(self);
        let delay = cx.background_executor().timer(Duration::from_secs(2));
        self.reminder.replace(Some(w.spawn(cx, async move |cx| {
            delay.await;
            if let Some(spec) = weak.upgrade() {
                spec.reminder.take();
                let _ = cx.update(|w, _| w.refresh());
            }
        })));
        w.refresh();
    }

    pub(super) fn heading(
        self: &Rc<Self>,
        title: SharedString,
        zoom: design::DialogZoom,
        exit: &Rc<exit::Exit>,
        cx: &App,
    ) -> Div {
        let scale = lesportal_ui::system_text_scale();
        let title = zoom
            .text(
                design::dialog_heading(scale),
                design::TYPE_DIALOG_TITLE,
                scale,
            )
            .min_w_0()
            .child(div().min_w_0().truncate().child(title));
        let row = design::inline_row().w_full().flex_shrink_0();
        if matches!(self.kind, Kind::Confirm(_)) {
            return row.child(title);
        }
        let state = (self.draft_state)(self.body.read(cx), cx);
        let dirty = state == State::Dirty;
        if !dirty {
            self.reminder.take();
        }
        let label = if dirty {
            zh!("host.modal.discard")
        } else {
            zh!("host.modal.close")
        };
        let spec = self.clone();
        let exit = exit.clone();
        let close = crate::main_style::button("modal-close")
            .ghost()
            .p_0()
            .size(design::COMPACT_HEIGHT)
            .flex_shrink_0()
            // Keep the original first tab stop (usually the first input).
            .tab_index(1)
            .tooltip(label)
            .accessibility_label(label)
            .disabled(state == State::Saving)
            .child(design::sized_icon(
                Icon::new(IconName::Close),
                design::TOOL_ICON_SIZE,
            ))
            .on_click(move |_, w, cx| spec.request_cancel(&exit, true, w, cx));
        let heading = design::inline_row().flex_1().overflow_hidden().child(title);
        row.child(heading.when(dirty, |heading| {
            let warning = self.reminder.borrow().is_some();
            let hint = if warning {
                zh!("host.modal.saveOrCancel")
            } else {
                zh!("host.modal.unsaved")
            };
            heading.child(
                design::muted(format!("· {hint}"), scale, cx)
                    .flex_shrink_0()
                    .max_w_full()
                    .truncate()
                    .when(warning, |hint| hint.text_color(cx.theme().warning)),
            )
        }))
        .child(close)
    }
}
