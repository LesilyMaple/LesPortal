//! One passive surface. Keep reservations until presentation or a recorded fallback.
use super::*;
use gpui_kit::{AsyncApp, Context, WeakEntity};
use std::{collections::VecDeque, time::Duration};

const LIMIT: usize = 8;
const MAX_AGE: Duration = Duration::from_secs(6);

/// Deliberately ephemeral. Keep fixed user guidance, never command payloads.
pub(in crate::library_ui) struct Summary {
    pub(in crate::library_ui) count: u32,
    pub(in crate::library_ui) latest: &'static str,
    created: Instant,
    executions: VecDeque<String>,
}

impl Summary {
    fn add(view: &mut LibraryWindow, hint: &Hint) {
        let summary = view.hint_summary.get_or_insert(Self {
            count: 0,
            latest: hint.text,
            created: hint.created,
            executions: VecDeque::new(),
        });
        if hint.automatic
            && let Some(id) = hint.execution.as_deref()
            && !remember(&mut summary.executions, id)
        {
            return;
        }
        summary.count = summary.count.saturating_add(1);
        if hint.created > summary.created {
            summary.created = hint.created;
            summary.latest = hint.text;
        }
    }
}

#[derive(Default)]
struct Queue {
    pending: VecDeque<Hint>,
    reading: Option<(u64, Hint)>,
    generation: u64,
    expiry: Option<(Instant, gpui_kit::Task<()>)>,
    surface: lesportal_ui::TransientHint,
}

enum Outcome {
    Presented,
    Summarize(&'static str),
    Failed(lesportal_ui::HintError),
}

fn settle(owner: &WeakEntity<LibraryWindow>, cx: &mut AsyncApp, hint: Hint, outcome: Outcome) {
    let id = hint.execution.as_deref();
    let shown = match outcome {
        Outcome::Presented => true,
        Outcome::Summarize(step) => {
            crate::platform_log::record(step, id, None);
            false
        }
        Outcome::Failed(error) => {
            crate::platform_log::record(error.step, id, error.system_code);
            false
        }
    };
    let _ = owner.update(cx, |view, cx| {
        if hint.automatic
            && let Some(id) = id
        {
            view.pending_announcements.remove(id);
            if shown {
                remember(&mut view.announced, id);
            }
        }
        if !shown {
            Summary::add(view, &hint);
            cx.notify();
        }
    });
}

impl Queue {
    fn expire(&mut self, owner: &WeakEntity<LibraryWindow>, cx: &mut AsyncApp) {
        while self
            .pending
            .front()
            .is_some_and(|h| h.created.elapsed() >= MAX_AGE)
        {
            let hint = self.pending.pop_front().unwrap();
            settle(owner, cx, hint, Outcome::Summarize("hint_expired"));
        }
    }

    fn enqueue(&mut self, hint: Hint, owner: &WeakEntity<LibraryWindow>, cx: &mut AsyncApp) {
        if hint.key == HintKey::Topmost {
            if hint.created.elapsed() < Duration::from_millis(1500)
                && !crate::desktop::interaction::busy()
                && self.pending.is_empty()
                && self.reading.is_none()
                && let Err(error) =
                    cx.update(|cx| self.surface.show_at_top(hint.point, hint.text, cx))
            {
                crate::platform_log::record(
                    error.step,
                    hint.execution.as_deref(),
                    error.system_code,
                );
            }
            return;
        }
        if hint.created.elapsed() >= MAX_AGE {
            settle(owner, cx, hint, Outcome::Summarize("hint_expired"));
            return;
        }
        if self
            .reading
            .as_ref()
            .is_some_and(|(_, h)| h.key == hint.key)
        {
            settle(owner, cx, hint, Outcome::Summarize("hint_coalesced"));
            return;
        }
        // A fresh request can replace stale coordinates, but not a different
        // action that happens to share the same user-facing sentence.
        if let Some(index) = self.pending.iter().position(|h| h.key == hint.key) {
            let previous = self.pending.remove(index).unwrap();
            settle(owner, cx, previous, Outcome::Summarize("hint_coalesced"));
        }
        if self.pending.len() >= LIMIT {
            settle(owner, cx, hint, Outcome::Summarize("hint_overflow"));
        } else {
            self.pending.push_back(hint);
        }
    }

    fn retire(
        &mut self,
        reply: mpsc::Sender<()>,
        owner: &WeakEntity<LibraryWindow>,
        cx: &mut AsyncApp,
    ) {
        let presented = self.reading.is_some() && self.surface.attention_presented();
        cx.update(|cx| self.surface.dismiss(cx));
        // Do not hold up the capture barrier for diagnostics or summary rendering.
        let _ = reply.send(());
        if let Some((_, hint)) = self.reading.take() {
            if presented {
                settle(owner, cx, hint, Outcome::Presented);
            } else if hint.created.elapsed() >= MAX_AGE {
                settle(owner, cx, hint, Outcome::Summarize("hint_expired"));
            } else {
                if self.pending.len() >= LIMIT {
                    let overflow = self.pending.pop_back().unwrap();
                    settle(owner, cx, overflow, Outcome::Summarize("hint_overflow"));
                }
                self.pending.push_front(hint);
            }
        }
    }

    fn drain(&mut self, owner: &WeakEntity<LibraryWindow>, cx: &mut AsyncApp) {
        self.expire(owner, cx);
        while self.reading.is_none()
            && !crate::desktop::interaction::busy()
            && let Some(hint) = self.pending.pop_front()
        {
            if hint.created.elapsed() >= MAX_AGE {
                settle(owner, cx, hint, Outcome::Summarize("hint_expired"));
                continue;
            }
            self.generation = self.generation.wrapping_add(1);
            let token = self.generation;
            let result = cx.update(|cx| {
                self.surface
                    .show_attention(hint.point, hint.text, cx, move |result| {
                        let _ = post(Message::Finished(token, result));
                    })
            });
            match result {
                Ok(()) => self.reading = Some((token, hint)),
                Err(error) => settle(owner, cx, hint, Outcome::Failed(error)),
            }
        }
        // Expire even during a long capture. Only the current head needs a timer.
        let deadline = self.pending.front().map(|h| h.created + MAX_AGE);
        if self.expiry.as_ref().map(|(at, _)| *at) != deadline {
            self.expiry = deadline.map(|at| {
                let timer = cx
                    .background_executor()
                    .timer(at.saturating_duration_since(Instant::now()));
                let task = cx.background_executor().spawn(async move {
                    timer.await;
                    let _ = post(Message::Expire);
                });
                (at, task)
            });
        }
    }
}

pub(in crate::library_ui) fn install(cx: &mut Context<LibraryWindow>) {
    let (sender, receiver) = async_channel::unbounded();
    if MESSAGES.set(sender).is_err() {
        return;
    }
    cx.spawn(async move |owner, cx| {
        let mut queue = Queue::default();
        while let Ok(message) = receiver.recv().await {
            match message {
                Message::Retire(reply) => queue.retire(reply, &owner, cx),
                Message::Resume => {}
                Message::Expire => queue.expiry = None,
                Message::Finished(token, result) => {
                    if queue
                        .reading
                        .as_ref()
                        .is_some_and(|(active, _)| *active == token)
                    {
                        let (_, hint) = queue.reading.take().unwrap();
                        let outcome = result.map_or_else(Outcome::Failed, |_| Outcome::Presented);
                        settle(&owner, cx, hint, outcome);
                    }
                }
                Message::PanelFinished(plugin, id, shown) => {
                    let _ = owner.update(cx, |view, _| {
                        view.pending_announcements.remove(&id);
                        if shown {
                            remember(&mut view.announced, &id);
                        } else {
                            view.action_failure(
                                &plugin,
                                &id,
                                Cause::Handoff,
                                zh!("host.task.activate"),
                            );
                        }
                    });
                }
                Message::ActionFailed(plugin, id, cause, text) => {
                    let _ = owner.update(cx, |view, _| {
                        view.action_failure(&plugin, &id, cause, text);
                    });
                }
                Message::Show(hint) => {
                    queue.expire(&owner, cx);
                    queue.enqueue(hint, &owner, cx);
                }
            }
            queue.drain(&owner, cx);
        }
    })
    .detach();
}
