//! The Kit builder owns each exit. A late save can address its own body
//! without keeping the body alive or closing the next dialog in the stack.
use gpui_kit::{
    App, Div, Entity, EntityId, FocusHandle, Global, Subscription, Window, WindowId,
    component::{WindowExt, dialog::DialogId},
    div,
    prelude::*,
};
use lesportal_ui::design::DialogComposition;
use std::{
    cell::Cell,
    collections::HashMap,
    rc::{Rc, Weak},
};

pub(super) type AfterClose = Box<dyn FnOnce(&mut Window, &mut App)>;

#[derive(Default)]
struct Active(HashMap<EntityId, Weak<Exit>>);
impl Global for Active {}

fn lookup(body: EntityId, cx: &App) -> Option<Rc<Exit>> {
    cx.try_global::<Active>()?.0.get(&body)?.upgrade()
}

pub(in crate::library_ui) fn closing(body: EntityId, cx: &App) -> bool {
    lookup(body, cx).is_some_and(|exit| exit.started.get())
}

/// Successful saves already passed their own checks. Do not reapply the
/// cancel guard, which can still be locked pending the very same save.
pub(in crate::library_ui) fn close(body: EntityId, w: &mut Window, cx: &mut App) -> bool {
    lookup(body, cx).is_some_and(|exit| exit.start(w, cx, None))
}

pub(in crate::library_ui) fn close_then(
    body: EntityId,
    w: &mut Window,
    cx: &mut App,
    done: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    if let Some(exit) = lookup(body, cx) {
        exit.start(w, cx, Some(Box::new(done)));
    }
}

pub(super) struct Exit {
    window: WindowId,
    pub(super) id: Cell<Option<DialogId>>,
    pub(super) started: Cell<bool>,
    controller: Weak<DialogComposition>,
    guard: FocusHandle,
    keys: Cell<Option<Subscription>>,
    after: Cell<Option<AfterClose>>,
}

impl Exit {
    pub(super) fn new(
        body: EntityId,
        projection: Option<&Rc<DialogComposition>>,
        w: &Window,
        cx: &mut App,
    ) -> Rc<Self> {
        let exit = Rc::new(Self {
            window: w.window_handle().window_id(),
            id: Cell::new(None),
            started: Cell::new(false),
            controller: projection.map(Rc::downgrade).unwrap_or_default(),
            guard: cx.focus_handle().tab_stop(false),
            keys: Cell::new(None),
            after: Cell::new(None),
        });
        let active = &mut cx.default_global::<Active>().0;
        active.retain(|_, weak| weak.strong_count() > 0);
        active.insert(body, Rc::downgrade(&exit));
        exit
    }

    /// Kit's Fade keeps rebuilding a closing dialog after has_active_dialog
    /// turns false. Only the builder holds this entity, so release means even
    /// the last fading frame is gone. Input handlers retain just the Rc.
    pub(super) fn mount(self: &Rc<Self>, w: &Window, cx: &mut App) -> Entity<Rc<Self>> {
        let mounted = cx.new(|_| self.clone());
        w.observe_release(&mounted, cx, |exit, w, cx| {
            if exit.id.get().is_none()
                && let Some(done) = exit.after.take()
            {
                w.defer(cx, move |w, cx| {
                    if !w.has_active_dialog(cx) {
                        done(w, cx);
                    }
                });
            }
        })
        .detach();
        mounted
    }

    pub(super) fn start(
        self: &Rc<Self>,
        w: &mut Window,
        cx: &mut App,
        after: Option<AfterClose>,
    ) -> bool {
        let window = w.window_handle().window_id();
        if self.window != window || self.id.get().is_none() || self.started.replace(true) {
            return false;
        }
        self.after.set(after);
        let exit = self.clone();
        if let Some(controller) = self.controller.upgrade()
            && !controller.request_close(w, cx, move |w, cx| exit.finish(w, cx))
        {
            // Occlusion alone cannot stop a focused editor's Enter shortcut.
            self.guard.focus(w, cx);
            self.keys.set(Some(cx.intercept_keystrokes(move |_, w, cx| {
                if w.window_handle().window_id() == window {
                    cx.stop_propagation();
                    w.prevent_default();
                }
            })));
        } else {
            self.finish(w, cx);
        }
        true
    }

    fn finish(&self, w: &mut Window, cx: &mut App) {
        let Some(id) = self.id.take() else { return };
        self.keys.take();
        w.close_dialog_by_id(id, cx);
    }

    pub(super) fn protect(self: &Rc<Self>, content: Div) -> Div {
        // Cover the interval between the first close request and the next paint.
        let down = self.clone();
        let up = self.clone();
        content
            .capture_any_mouse_down(move |_, w, cx| {
                if down.started.get() {
                    cx.stop_propagation();
                    w.prevent_default();
                }
            })
            .capture_any_mouse_up(move |_, w, cx| {
                if up.started.get() {
                    cx.stop_propagation();
                    w.prevent_default();
                }
            })
            .when(self.started.get(), |v| {
                v.child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .track_focus(&self.guard),
                )
            })
    }
}
