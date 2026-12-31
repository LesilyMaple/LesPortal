use super::*;
use lesportal_protocol::script_editor::{Assembly, Outbox, Part};
use lesportal_script_editor::IconHistoryDraft;
use lesportal_ui::IconHistory;
use serde::Deserialize;
pub(crate) type Events = async_channel::Sender<Result<Value, String>>;

pub(super) struct EditorStream {
    owner: String,
    events: Events,
    input: Assembly,
    output: EditorOutput,
    list: Option<(Value, usize, Vec<Value>)>,
}

// Page-scoped. Credits and action parts enter the same FIFO under the
// editor lock. The UI can lag behind the most recently credited snapshot.
#[derive(Default)]
struct EditorOutput {
    wire: Outbox,
    history: Option<IconHistory>,
    delivery: HistoryDelivery,
}

#[derive(Default)]
enum HistoryDelivery {
    #[default]
    Ready,
    Saving,
    CreditHeld,
}

impl EditorOutput {
    fn enqueue(
        &mut self,
        mut body: Value,
        edit: Option<Box<IconHistoryDraft>>,
    ) -> io::Result<Option<Part>> {
        let unavailable = || {
            crate::platform_log::record("script_editor_history_unavailable", None, None);
            io::Error::other("图标记录已变化，请核对后重新保存。")
        };
        let saving = body["action"]["Save"].get("history").is_some();
        if saving != edit.is_some() {
            return Err(unavailable());
        }
        if let Some(edit) = edit {
            let base = self
                .history
                .as_ref()
                .filter(|_| matches!(self.delivery, HistoryDelivery::Ready))
                .ok_or_else(unavailable)?;
            body["action"]["Save"]["history"] = serde_json::to_value(edit.into_history(base))?;
        }
        let part = self.wire.enqueue(&body)?;
        if saving {
            self.delivery = HistoryDelivery::Saving;
        }
        Ok(part)
    }

    fn credit_event(&mut self, event: &Value) -> io::Result<bool> {
        let Some(icons) = event.get("Icons") else {
            return Ok(true);
        };
        // The page decodes the full event and handles incompatible data.
        // Invalidate the base here without failing the whole plugin session.
        self.history = IconHistory::deserialize(&icons["snapshot"]["history"]).ok();
        match self.delivery {
            HistoryDelivery::Ready => Ok(true),
            HistoryDelivery::Saving => {
                // Action parts have independent credits, including the
                // final part before dispatch. Hold only this last Icons
                // credit so the new base cannot overtake the queued save.
                self.delivery = HistoryDelivery::CreditHeld;
                Ok(false)
            }
            HistoryDelivery::CreditHeld => Err(invalid("图标记录回执顺序无效")),
        }
    }

    fn next(&mut self, owner: String) -> Option<Message> {
        if let Some(part) = self.wire.next() {
            return Some(Message::ScriptEditorData { owner, part });
        }
        matches!(
            std::mem::take(&mut self.delivery),
            HistoryDelivery::CreditHeld
        )
        .then_some(Message::ScriptEditorNext { owner })
    }
}

impl EditorStream {
    fn complete(&mut self, mut value: Value) -> io::Result<Option<Value>> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "脚本库分批数据无效。");
        if let Some(header) = value.get_mut("$list") {
            let header = header.take();
            if self.list.is_some()
                || !(header.get("Library").is_some() || header.get("Imported").is_some())
            {
                return Err(invalid());
            }
            let count = value
                .get("count")
                .and_then(Value::as_u64)
                .filter(|&n| n <= lesportal_protocol::MAX_SCRIPT_ITEMS as u64)
                .ok_or_else(invalid)? as usize;
            self.list = Some((header, count, Vec::with_capacity(count)));
            return Ok(None);
        }
        if let Some(entries) = value.get_mut("$entries") {
            let (_, count, items) = self.list.as_mut().ok_or_else(invalid)?;
            let batch = entries.as_array_mut().ok_or_else(invalid)?;
            if batch.is_empty() || batch.len() > 128 || items.len() + batch.len() > *count {
                return Err(invalid());
            }
            items.append(batch);
            return Ok(None);
        }
        if value.get("$end") == Some(&Value::Bool(true)) {
            let (mut header, count, items) = self.list.take().ok_or_else(invalid)?;
            if items.len() != count {
                return Err(invalid());
            }
            let body = header
                .as_object_mut()
                .and_then(|o| o.values_mut().next())
                .ok_or_else(invalid)?;
            body["entries"] = Value::Array(items);
            return Ok(Some(header));
        }
        if self.list.is_some() {
            return Err(invalid());
        }
        Ok(Some(value))
    }
}

impl Session {
    pub(crate) fn editor_capable(&self) -> bool {
        self.stopping.editor_ready.load(Ordering::Acquire)
    }
    pub(crate) fn mount_editor(&self, owner: &str, events: Events) {
        *self.stopping.editor.lock().unwrap() = Some(EditorStream {
            owner: owner.into(),
            events,
            input: Default::default(),
            output: Default::default(),
            list: None,
        });
        self.reply_public(Message::ScriptEditorMount {
            owner: owner.into(),
            open: true,
        });
    }
    pub(crate) fn unmount_editor(&self, owner: &str) {
        let mut slot = self.stopping.editor.lock().unwrap();
        if slot.as_ref().is_some_and(|s| s.owner == owner) {
            slot.take();
            self.reply_public(Message::ScriptEditorMount {
                owner: owner.into(),
                open: false,
            });
        }
    }
    pub(crate) fn editor_action(
        &self,
        owner: &str,
        action: Value,
        history_edit: Option<Box<IconHistoryDraft>>,
    ) -> io::Result<()> {
        let mut slot = self.stopping.editor.lock().unwrap();
        let stream = slot
            .as_mut()
            .filter(|s| s.owner == owner)
            .ok_or_else(|| io::Error::other("编辑页已关闭"))?;
        if let Some(part) = stream.output.enqueue(action, history_edit)? {
            self.reply_public(Message::ScriptEditorData {
                owner: owner.into(),
                part,
            });
        }
        Ok(())
    }
}

pub(super) fn receive(stopping: &StopSignal, message: Message) -> io::Result<()> {
    let mut slot = stopping.editor.lock().unwrap();
    let Some(stream) = slot.as_mut() else {
        return Ok(());
    };
    let reply = match message {
        Message::ScriptEditorData { owner, part } if owner == stream.owner => {
            if let Some(value) = stream.input.push::<Value>(part)? {
                if let Some(event) = stream.complete(value)? {
                    let credit_now = stream.output.credit_event(&event)?;
                    let _ = stream.events.try_send(Ok(event));
                    if !credit_now {
                        return Ok(());
                    }
                }
            }
            Some(Message::ScriptEditorNext { owner })
        }
        Message::ScriptEditorNext { owner } if owner == stream.owner => stream.output.next(owner),
        Message::ScriptEditorUnavailable { owner, reason } if owner == stream.owner => {
            let _ = stream
                .events
                .try_send(Err(reason.chars().take(512).collect()));
            stream.events.close();
            None
        }
        Message::ScriptEditorSavedRun {
            ref owner,
            ref ticket,
            ref script_id,
            revision,
        } if owner == &stream.owner
            && ticket.len() == 36
            && script_id.len() == 36
            && revision > 0 =>
        {
            let requests = stopping.script_requests.lock().unwrap();
            if requests.len() < 32 {
                stopping.enqueue_for_manager(requests, message);
            }
            None
        }
        _ => None,
    };
    if let Some(message) = reply {
        stopping.reply_local(message);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn closed_or_unrelated_pages_cannot_receive_an_editor_event() {
        let stopping = StopSignal::default();
        let (tx, rx) = async_channel::unbounded();
        let mut part = None;
        lesportal_protocol::script_editor::send(&json!({"Notice":"private"}), |p| {
            part = Some(p);
            Ok(())
        })
        .unwrap();
        let part = part.unwrap();
        *stopping.editor.lock().unwrap() = Some(EditorStream {
            owner: "one".into(),
            events: tx,
            input: Default::default(),
            output: Default::default(),
            list: None,
        });
        receive(
            &stopping,
            Message::ScriptEditorData {
                owner: "two".into(),
                part: part.clone(),
            },
        )
        .unwrap();
        assert!(rx.try_recv().is_err());
        stopping.editor.lock().unwrap().take();
        receive(
            &stopping,
            Message::ScriptEditorData {
                owner: "one".into(),
                part,
            },
        )
        .unwrap();
        assert!(rx.try_recv().is_err());
    }
}
