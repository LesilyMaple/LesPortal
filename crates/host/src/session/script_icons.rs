//! Dedicated to the negotiated script plugin. The editor may be closed, or a
//! standalone editor may own the operation, so this stream is scoped to Session.
use super::*;
use crate::catalog::ScriptIconEdits;
use lesportal_protocol::script_editor::{Assembly, Outbox, Part};
use lesportal_script_editor::IconHistoryDraft;
use lesportal_ui::{IconHistory, ScriptIconSnapshot, ScriptIconUpdate};

struct Upload {
    input: Assembly,
    base: Option<Arc<IconHistory>>,
}

struct Pending {
    request_id: String,
    edits: Result<ScriptIconEdits, &'static str>,
}

#[derive(Default)]
pub(super) struct Transfer {
    upload: Option<Upload>,
    pending: Option<Pending>,
    output: Outbox,
    sending: bool,
    last: Option<ScriptIconSnapshot>,
    delivered: Option<Arc<IconHistory>>,
    unbased: Option<IconHistory>,
    waiting: Option<ScriptIconSnapshot>,
    receipts: VecDeque<Message>,
}

impl Transfer {
    // The plugin sends the final ScriptIconNext before it can publish edits
    // based on that snapshot. Pin the acknowledged base at the first byte,
    // even if more credits arrive before the manager consumes the request.
    fn receive_update(&mut self, part: Part, styled: bool) -> io::Result<()> {
        if self.pending.is_some() {
            return Err(invalid("上批脚本图标尚未提交"));
        }
        let upload = self.upload.get_or_insert_with(|| Upload {
            input: Assembly::default(),
            base: self.delivered.clone(),
        });
        let Some(update) = upload.input.push::<ScriptIconUpdate>(part)? else {
            return Ok(());
        };
        let base = upload.base.take();
        self.upload = None;
        if Uuid::parse_str(&update.request_id).is_err()
            || update.changes.len() > lesportal_protocol::MAX_SCRIPT_ITEMS
            || update.changes.iter().any(|(id, change)| {
                Uuid::parse_str(id).is_err()
                    || [&change.before, &change.after].iter().any(|icon| {
                        icon.source_icon.is_some()
                            || (!styled && !icon.style.is_default())
                            || icon.validate().is_err()
                    })
            })
        {
            return Err(invalid("脚本图标或标识无效"));
        }
        let history = update
            .history
            .map(|target| self.history_edit(base.as_deref(), target))
            .transpose();
        self.pending = Some(Pending {
            request_id: update.request_id,
            edits: history.map(|history| ScriptIconEdits {
                changes: update.changes,
                history,
            }),
        });
        Ok(())
    }

    fn history_edit(
        &mut self,
        base: Option<&IconHistory>,
        mut target: IconHistory,
    ) -> Result<IconHistoryDraft, &'static str> {
        const UNAVAILABLE: &str = "SCRIPT_HISTORY_BASE_UNAVAILABLE";
        target.normalize();
        let Some(base) = base else {
            // Receiving the first snapshot later cannot turn a legacy
            // startup replay of the same unbased file into a live edit.
            self.unbased = Some(target);
            return Err(UNAVAILABLE);
        };
        if self.unbased.as_ref() == Some(&target) && base != &target {
            return Err(UNAVAILABLE);
        }
        let draft = IconHistoryDraft::from_save(base, &target).ok_or(UNAVAILABLE)?;
        self.unbased = None;
        Ok(draft)
    }

    fn start(&mut self, snapshot: ScriptIconSnapshot) -> io::Result<Message> {
        let part = self
            .output
            .enqueue(&snapshot)?
            .ok_or_else(|| invalid("图标发送队列繁忙"))?;
        self.last = Some(snapshot);
        self.sending = true;
        Ok(Message::ScriptIconData { part })
    }
}

impl Session {
    pub(crate) fn take_icon_update(
        &self,
        request_id: &str,
    ) -> Result<Option<ScriptIconEdits>, &'static str> {
        self.stopping
            .script_icons
            .lock()
            .unwrap()
            .pending
            .take_if(|p| p.request_id == request_id)
            .map(|p| p.edits)
            .transpose()
    }

    // Coalesce rapid preference changes. A sync receipt must never overtake
    // the snapshot on which the editor will base its next edit/export.
    pub(crate) fn send_script_icons(
        &self,
        snapshot: ScriptIconSnapshot,
        receipt: Option<Message>,
    ) -> io::Result<()> {
        let mut stream = self.stopping.script_icons.lock().unwrap();
        let unchanged = stream.last.as_ref() == Some(&snapshot);
        if stream.sending {
            stream.waiting = (!unchanged).then_some(snapshot);
        } else if unchanged {
            if let Some(reply) = receipt {
                self.reply_public(reply);
            }
            return Ok(());
        } else {
            self.reply_public(stream.start(snapshot)?);
        }
        if let Some(reply) = receipt {
            if stream.receipts.len() >= 8 {
                return Err(invalid("图标同步队列繁忙"));
            }
            stream.receipts.push_back(reply);
        }
        Ok(())
    }
}

pub(super) fn discard(stop: &StopSignal, id: &str) {
    let mut stream = stop.script_icons.lock().unwrap();
    if stream.pending.as_ref().is_some_and(|p| p.request_id == id) {
        stream.pending = None;
    }
}

pub(super) fn receive(stop: &StopSignal, message: Message, styled: bool) -> io::Result<()> {
    let mut stream = stop.script_icons.lock().unwrap();
    match message {
        Message::ScriptIconData { part } => stream.receive_update(part, styled)?,
        Message::ScriptIconNext if stream.sending => {
            let next = if let Some(part) = stream.output.next() {
                Some(Message::ScriptIconData { part })
            } else {
                stream.delivered = stream.last.as_ref().map(|s| Arc::new(s.history.clone()));
                if let Some(snapshot) = stream.waiting.take() {
                    Some(stream.start(snapshot)?)
                } else {
                    stream.sending = false;
                    None
                }
            };
            // Only the manager's initial frame crosses threads. Continuations
            // and held receipts are released by the peer's ScriptIconNext.
            let mut queue = stop.public_replies.lock().unwrap();
            if let Some(message) = next {
                queue.items.push_back(message);
            } else {
                queue.items.append(&mut stream.receipts);
            }
        }
        _ => return Err(invalid("脚本图标回执无效")),
    }
    Ok(())
}
