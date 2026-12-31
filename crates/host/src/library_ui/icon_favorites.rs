use super::*;
use crate::library::{IconFavorite, PanelCommand};
use gpui_kit::{App, EntityId, WeakEntity};
use lesportal_ui::{IconAppearance, IconEvent, IconHistory, IconPicker, zh};
use std::collections::VecDeque;

// Keep requests on the main window so closing a picker cannot lose a write.
// The next picker sees the same pending operations but never the old errors.
#[derive(Default)]
pub(super) struct IconFavorites {
    pending: VecDeque<Pending>,
    active: Option<Active>,
}

struct Pending {
    request: u64,
    picker: EntityId,
    edit: IconFavorite,
    reply: async_channel::Receiver<Result<(), String>>,
}

struct Active {
    picker: WeakEntity<IconPicker>,
    shown: Vec<String>,
    failed_id: Option<String>,
    show_error: Box<dyn Fn(Option<String>, &mut App)>,
}

// IconPicker emits a complete list after one append or removal. Compare with
// this picker's own last projection, including inherited preview icons.
fn change(before: &[String], after: &[String]) -> Option<IconFavorite> {
    if let Some([id]) = after.strip_prefix(before) {
        return Some(IconFavorite {
            id: id.clone(),
            enabled: true,
        });
    }
    if before.len() != after.len() + 1 {
        return None;
    }
    let i = before.iter().zip(after).take_while(|(a, b)| a == b).count();
    (before[i + 1..] == after[i..]).then(|| IconFavorite {
        id: before[i].clone(),
        enabled: false,
    })
}

impl IconFavorites {
    fn projected(&self, base: &IconHistory) -> IconHistory {
        let mut history = base.clone();
        for write in &self.pending {
            write.edit.apply(&mut history.favorites);
        }
        history
    }

    fn reconcile(&mut self, base: &IconHistory, cx: &mut App) {
        let Some(picker) = self.active.as_ref().and_then(|a| a.picker.upgrade()) else {
            self.active = None;
            return;
        };
        let history = self.projected(base);
        if let Some(active) = &mut self.active {
            active.shown.clone_from(&history.favorites);
        }
        picker.update(cx, |p, cx| p.sync_history(history, cx));
    }

    pub(super) fn settle(&mut self, state: &LibraryState, history_changed: bool, cx: &mut App) {
        let mut refresh = history_changed;
        // Snapshots may be coalesced. A queued reply alone does not prove
        // that the visible snapshot already contains that write.
        while self
            .pending
            .front()
            .is_some_and(|p| p.request <= state.catalog_ack)
        {
            let write = self.pending.pop_front().unwrap();
            refresh = true;
            let result = write.reply.try_recv().unwrap_or_else(|_| {
                crate::platform_log::record("icon_favorite_reply", None, None);
                Err(zh!("palette.noReply").into())
            });
            if let Some(active) = &mut self.active
                && active.picker.entity_id() == write.picker
                && active.picker.upgrade().is_some()
                && !self.pending.iter().any(|p| p.edit.id == write.edit.id)
            {
                match result {
                    Err(reason) => {
                        active.failed_id = Some(write.edit.id);
                        (active.show_error)(
                            Some(crate::library::public_error("icon_favorite", &reason)),
                            cx,
                        );
                    }
                    Ok(()) if active.failed_id.as_ref() == Some(&write.edit.id) => {
                        active.failed_id = None;
                        (active.show_error)(None, cx);
                    }
                    Ok(()) => {}
                }
            }
        }
        if refresh {
            self.reconcile(&state.icon_history, cx);
        }
    }

    pub(super) fn service_ended(&mut self, base: &IconHistory, cx: &mut App) {
        if self.pending.is_empty() {
            return;
        }
        crate::platform_log::record("icon_favorite_disconnected", None, None);
        if let Some(active) = &self.active
            && active.picker.upgrade().is_some()
            && self
                .pending
                .iter()
                .any(|p| p.picker == active.picker.entity_id())
        {
            (active.show_error)(Some(zh!("library.serviceEnded").into()), cx);
        }
        self.pending.clear();
        self.reconcile(base, cx);
    }
}

impl LibraryWindow {
    pub(super) fn new_icon_picker(
        &self,
        current: IconAppearance,
        inherited: IconAppearance,
        reset: &'static str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<IconPicker>, Vec<String>) {
        let history = self.icon_favorites.projected(&self.state.icon_history);
        let shown = history.favorites.clone();
        let picker =
            cx.new(|cx| IconPicker::new_styled(current, inherited, reset, history, true, w, cx));
        (picker, shown)
    }

    pub(super) fn track_icon_favorites<T: 'static>(
        &mut self,
        picker: &Entity<IconPicker>,
        shown: Vec<String>,
        form: WeakEntity<T>,
        on_error: fn(&mut T, Option<String>),
        cx: &mut Context<Self>,
    ) {
        self.icon_favorites.active = Some(Active {
            picker: picker.downgrade(),
            shown,
            failed_id: None,
            show_error: Box::new(move |error, cx| {
                let _ = form.update(cx, |v, cx| {
                    on_error(v, error);
                    cx.notify();
                });
            }),
        });
        cx.subscribe(picker, |v, picker, event: &IconEvent, cx| {
            let IconEvent::History(history) = event else {
                return;
            };
            let Some(active) = &mut v.icon_favorites.active else {
                return;
            };
            if active.picker.entity_id() != picker.entity_id() {
                return;
            }
            if let Some(edit) = change(&active.shown, &history.favorites) {
                let (send, reply) = async_channel::bounded(1);
                let request = v.target_edits.next_request();
                let command = PanelCommand::IconFavorite {
                    edit: edit.clone(),
                    reply: Some(send),
                };
                if v.commands
                    .send(Command::FromCatalog(request, command))
                    .is_ok()
                {
                    active.shown.clone_from(&history.favorites);
                    v.icon_favorites.pending.push_back(Pending {
                        request,
                        picker: picker.entity_id(),
                        edit,
                        reply,
                    });
                    return;
                }
                crate::platform_log::record("icon_favorite_submit", None, None);
                active.failed_id = Some(edit.id);
                (active.show_error)(Some(zh!("library.serviceEnded").into()), cx);
            } else {
                crate::platform_log::record("icon_favorite_delta", None, None);
                (active.show_error)(Some(zh!("host.icons.changed").into()), cx);
            }
            v.icon_favorites.reconcile(&v.state.icon_history, cx);
        })
        .detach();
    }
}
