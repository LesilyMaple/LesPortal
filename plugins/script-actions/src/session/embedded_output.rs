use super::Event;
use crate::ui::Entry;
use lesportal_protocol::script_editor::{MAX_DOCUMENT, OVERSIZED, Outbox, Part};
use lesportal_script_editor::IconHistoryDraft;
use lesportal_ui::IconHistory;
use serde_json::{Value, json};
use std::{collections::VecDeque, io};

enum Document {
    Single(Value, Option<IconHistory>),
    Library {
        header: Option<Value>,
        entries: std::vec::IntoIter<Entry>,
    },
}

#[derive(Default)]
pub(super) struct Output {
    wire: Outbox,
    waiting: bool,
    docs: VecDeque<Document>,
    in_flight: Option<IconHistory>,
    credited: Option<IconHistory>,
    pub(super) oversized: std::collections::HashMap<String, u64>,
}

struct Size(usize);
impl io::Write for Size {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Output {
    pub(super) fn history_edit(&self, target: &IconHistory) -> Option<IconHistoryDraft> {
        IconHistoryDraft::from_save(self.credited.as_ref()?, target)
    }

    pub fn enqueue(&mut self, event: &Event) -> io::Result<Option<Part>> {
        let document = match event {
            Event::Library {
                entries,
                profiles,
                selected,
                notice,
            } => Document::Library {
                header: Some(
                    json!({"Library":{"entries":[],"profiles":profiles,"selected":selected,"notice":notice}}),
                ),
                entries: entries.clone().into_iter(),
            },
            Event::Imported {
                owner,
                entries,
                profiles,
                selected,
                notice,
            } => Document::Library {
                header: Some(
                    json!({"Imported":{"owner":owner,"entries":[],"profiles":profiles,"selected":selected,"notice":notice}}),
                ),
                entries: entries.clone().into_iter(),
            },
            Event::Icons { snapshot, .. } => {
                Document::Single(serde_json::to_value(event)?, Some(snapshot.history.clone()))
            }
            other => Document::Single(serde_json::to_value(other)?, None),
        };
        self.docs.push_back(document);
        if self.waiting { Ok(None) } else { self.next() }
    }

    pub fn next(&mut self) -> io::Result<Option<Part>> {
        if let Some(part) = self.wire.next() {
            return Ok(Some(part));
        }
        // Only the credit for the final part advances the page's baseline.
        // A queued event or a partially delivered event cannot do so.
        if let Some(history) = self.in_flight.take() {
            self.credited = Some(history);
        }
        let Some(doc) = self.docs.front_mut() else {
            self.waiting = false;
            return Ok(None);
        };
        let mut history = None;
        let value = match doc {
            Document::Single(v, snapshot) => {
                history = snapshot.take();
                let value = std::mem::take(v);
                self.docs.pop_front();
                value
            }
            Document::Library { header, entries } => {
                if let Some(header) = header.take() {
                    json!({"$list":header,"count":entries.len()})
                } else if entries.len() != 0 {
                    let mut batch = Vec::new();
                    let mut size = 0usize;
                    while let Some(next) = entries.as_slice().first() {
                        let mut bytes = Size(0);
                        serde_json::to_writer(&mut bytes, next)?;
                        if !batch.is_empty() && size.saturating_add(bytes.0) > 192 * 1024 {
                            break;
                        }
                        let mut entry = entries.next().expect("inspected next script");
                        self.oversized.remove(&entry.id);
                        if bytes.0 > MAX_DOCUMENT - 1024 {
                            self.oversized.insert(entry.id.clone(), entry.revision);
                            entry.script = crate::model::Script {
                                name: entry.script.name,
                                source: entry.script.source,
                                chord: entry.script.chord,
                                mode: entry.script.mode,
                                interpreter: entry.script.interpreter,
                                elevated: entry.script.elevated,
                                ..Default::default()
                            };
                            entry.pending.clear();
                            entry.pending.push(OVERSIZED.to_owned());
                        }
                        size = size.saturating_add(bytes.0);
                        batch.push(entry);
                        if batch.len() >= 128 || size >= 192 * 1024 {
                            break;
                        }
                    }
                    json!({"$entries":batch})
                } else {
                    self.docs.pop_front();
                    json!({"$end":true})
                }
            }
        };
        let part = self.wire.enqueue(&value)?;
        self.in_flight = history;
        self.waiting = true;
        Ok(part)
    }
}
