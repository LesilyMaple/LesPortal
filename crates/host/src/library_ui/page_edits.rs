//! Small independent writes share a snapshot, not the modal page lock.
use super::plugin_settings_header::Installation;
use super::*;
use gpui_kit::{App, Div, Task};
use lesportal_ui::zh;
use std::collections::VecDeque;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PluginAction {
    Toggle,
    RetryDisable,
    Recover,
    Reconnect,
}

#[derive(PartialEq, Eq)]
pub(super) enum Field {
    Blacklist(String, Option<crate::desktop::BlacklistField>),
    Translation(lesportal_translation_preferences::Source),
    TranslationReading,
    Desktop(&'static str),
    AiSwitch(&'static str),
    AiDefault(String),
    AiBackground(String),
    AiProbe(String),
    Plugin(Installation, PluginAction),
}

impl Field {
    fn hint_key(&self) -> topmost_hint::HintKey {
        use topmost_hint::HintKey::Edit;
        match self {
            Self::Blacklist(..) => Edit("blacklist_edit", None),
            Self::Translation(_) => Edit("translation_source", None),
            Self::TranslationReading => Edit("translation_reading", None),
            Self::Desktop(key) | Self::AiSwitch(key) => Edit(key, None),
            Self::AiDefault(_) => Edit("ai_default", None),
            Self::AiBackground(_) => Edit("ai_background", None),
            Self::AiProbe(_) => Edit("ai_probe", None),
            Self::Plugin(target, action) => {
                let kind = match action {
                    PluginAction::Toggle => "plugin_toggle",
                    PluginAction::RetryDisable => "plugin_retry_disable",
                    PluginAction::Recover => "plugin_recover",
                    PluginAction::Reconnect => "plugin_reconnect",
                };
                Edit(kind, Some(target.id.clone()))
            }
        }
    }

    fn conflicts(&self, other: &Self) -> bool {
        match (self, other) {
            // A row-wide change (including removal) owns all three checkboxes.
            (Self::Blacklist(a, x), Self::Blacklist(b, y)) => {
                a == b && (x.is_none() || y.is_none() || x == y)
            }
            (Self::AiDefault(_), Self::AiDefault(_)) => true,
            (Self::Plugin(a, _), Self::Plugin(b, _)) => a.id == b.id,
            _ => self == other,
        }
    }
}

struct PendingEdit {
    request: u64,
    page: Option<ShellPage>,
    field: Field,
    reply: async_channel::Receiver<Result<(), String>>,
    slow: bool,
    _timer: Task<()>,
}

#[derive(Default)]
pub(super) struct PageEdits {
    last_request: u64,
    pending: VecDeque<PendingEdit>,
    errors: Vec<(Field, String)>,
}

impl PageEdits {
    pub(super) fn changing_plugins(&self) -> bool {
        self.pending
            .iter()
            .any(|edit| matches!(edit.field, Field::Plugin(..)))
    }

    pub(super) fn saving(&self, field: &Field) -> bool {
        self.pending.iter().any(|edit| edit.field.conflicts(field))
    }

    pub(super) fn leave_page(&mut self) {
        self.errors.clear();
        for edit in &mut self.pending {
            // Keep the lock until acknowledged, even on a same-page revisit.
            edit.page = None;
        }
    }

    pub(super) fn clear_error(&mut self, field: &Field) {
        self.errors.retain(|(f, _)| !f.conflicts(field));
    }

    pub(super) fn fail(&mut self, field: Field, error: String) {
        self.clear_error(&field);
        self.errors.push((field, error));
    }
}

impl LibraryWindow {
    pub(super) fn edit_feedback(&self, field: &Field, cx: &App) -> Option<Div> {
        let edits = &self.page_edits;
        let slow = edits.pending.iter().any(|edit| {
            edit.slow && edit.page.as_ref() == Some(&self.page) && &edit.field == field
        });
        if slow && matches!(field, Field::AiProbe(_)) {
            return Some(design::feedback_row(
                design::FeedbackTone::Information,
                zh!("host.ai.requestPending"),
                self.manager.text_scale,
                cx,
            ));
        }
        let error = edits
            .errors
            .iter()
            .find(|(f, _)| f == field)
            .map(|(_, msg)| msg.as_str());
        design::save_feedback(slow, error, self.manager.text_scale, cx)
    }

    // The owning pending request drops the timer when it completes or is cancelled.
    pub(super) fn delayed_save(
        cx: &mut Context<Self>,
        mark_slow: impl FnOnce(&mut Self) + 'static,
    ) -> Task<()> {
        let delay = design::feedback_delay(cx);
        cx.spawn(async move |owner, cx| {
            delay.await;
            let _ = owner.update(cx, |view, cx| {
                mark_slow(view);
                cx.notify();
            });
        })
    }

    pub(super) fn save_edit(&mut self, field: Field, command: Command, cx: &mut Context<Self>) {
        if self.pending.is_some() || self.page_edits.saving(&field) || self.state.activity.closing {
            return;
        }
        self.page_edits.clear_error(&field);
        self.page_edits.last_request += 1;
        let request = self.page_edits.last_request;
        let (send, reply) = async_channel::bounded(1);
        if self
            .commands
            .send(Command::FromPageEdit(request, Box::new(command), send))
            .is_err()
        {
            self.page_edits
                .fail(field, zh!("library.serviceEnded").into());
            cx.notify();
            return;
        }
        self.page_edits.pending.push_back(PendingEdit {
            request,
            page: Some(self.page.clone()),
            field,
            reply,
            slow: false,
            _timer: Self::delayed_save(cx, move |v| {
                if let Some(edit) = v
                    .page_edits
                    .pending
                    .iter_mut()
                    .find(|e| e.request == request)
                {
                    edit.slow = true;
                }
            }),
        });
        cx.notify();
    }

    pub(super) fn settle_page_edits(&mut self) {
        // The service sends replies in order before publishing. An old snapshot
        // must not unlock a control whose replacement value has yet to arrive.
        while self
            .page_edits
            .pending
            .front()
            .is_some_and(|e| e.request <= self.state.page_edit_ack)
        {
            let edit = self.page_edits.pending.pop_front().unwrap();
            if let Err(message) = edit
                .reply
                .try_recv()
                .unwrap_or_else(|_| Err(zh!("library.serviceEnded").into()))
            {
                if edit.page.as_ref() != Some(&self.page)
                    || matches!(&edit.field, Field::Plugin(target, _) if !target.matches(self))
                {
                    if !self.state.activity.closing {
                        topmost_hint::attention(
                            edit.field.hint_key(),
                            zh!("hint.pageFailed"),
                            None,
                        );
                    }
                    continue;
                }
                self.page_edits.fail(edit.field, message);
            }
        }
    }

    pub(super) fn end_page_edits(&mut self) -> bool {
        if self.page_edits.pending.is_empty() {
            return false;
        }
        while let Some(edit) = self.page_edits.pending.pop_front() {
            if edit.page.as_ref() == Some(&self.page) {
                self.page_edits
                    .fail(edit.field, zh!("library.serviceEnded").into());
            }
        }
        true
    }
}
