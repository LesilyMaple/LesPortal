use super::*;
use lesportal_protocol::script_editor::{Assembly, Part};
use serde::Deserialize;

pub(super) struct Embedded {
    pub owner: String,
    input: Assembly,
    output: std::cell::RefCell<super::embedded_output::Output>,
    pub ticket: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    action: Action,
    new_id: Option<uuid::Uuid>,
    ticket: Option<String>,
}

impl Session<'_> {
    pub(super) fn mount_editor(&mut self, owner: String, open: bool) -> io::Result<()> {
        if uuid::Uuid::parse_str(&owner).is_err() {
            return Err(io::Error::other("编辑页标识无效"));
        }
        if !open {
            if self.embedded.as_ref().is_some_and(|e| e.owner == owner) {
                self.embedded = None;
                self.transfer.close_manager(&owner);
            }
            return Ok(());
        }
        if let Some(old) = self.embedded.take() {
            self.transfer.close_manager(&old.owner);
        }
        self.embedded = Some(Embedded {
            owner: owner.clone(),
            input: Assembly::default(),
            output: Default::default(),
            ticket: None,
        });
        let Ok(store) = &self.store else {
            return self.wire.send(Message::ScriptEditorUnavailable {
                owner,
                reason: "无法打开本机脚本库，请查看插件诊断。".into(),
            });
        };
        self.ui_to(
            &owner,
            Event::Library {
                entries: store.entries(),
                profiles: store.profiles(),
                selected: None,
                notice: String::new(),
            },
        )?;
        self.show_results()?;
        self.notify_icons()?;
        self.sync_catalog(Pending::Refresh)
    }

    pub(super) fn editor_input(&mut self, owner: String, part: Part) -> io::Result<()> {
        let Some(editor) = self.embedded.as_mut().filter(|e| e.owner == owner) else {
            return Ok(());
        };
        let input = editor.input.push::<Input>(part)?;
        self.wire.send(Message::ScriptEditorNext {
            owner: owner.clone(),
        })?;
        let Some(Input {
            action,
            ticket,
            new_id,
        }) = input
        else {
            return Ok(());
        };
        let valid = match &action {
            Action::Save { owner: id, .. }
            | Action::Delete { owner: id, .. }
            | Action::PreviewImport { owner: id, .. }
            | Action::ApplyImport { owner: id, .. }
            | Action::DiscardPreview { owner: id, .. }
            | Action::Export { owner: id, .. }
            | Action::RetrySync { owner: id, .. } => id == &owner,
            Action::Stop(_) => true,
            _ => false,
        };
        if !valid {
            return Ok(());
        }
        if let Action::Save {
            id: Some(id),
            revision,
            ..
        } = &action
            && self
                .embedded
                .as_ref()
                .is_some_and(|e| e.output.borrow().oversized.get(id) == Some(revision))
        {
            return self.ui_to(
                &owner,
                Event::EditFailed(lesportal_protocol::script_editor::OVERSIZED.into()),
            );
        }
        let history_edit = if let Action::Save {
            history: Some(target),
            ..
        } = &action
        {
            let Some(edit) = self
                .embedded
                .as_ref()
                .and_then(|e| e.output.borrow().history_edit(target))
            else {
                return self.history_unavailable(&owner);
            };
            Some(edit)
        } else {
            None
        };
        if matches!(&action, Action::Save { run: true, .. }) {
            if self.editing() {
                return self.ui_to(&owner, Event::EditFailed("上一项操作尚未完成。".into()));
            }
            self.embedded.as_mut().unwrap().ticket =
                ticket.filter(|s| uuid::Uuid::parse_str(s).is_ok());
        }
        if let Action::Save {
            owner,
            id,
            revision,
            icon,
            script,
            run,
            shell_confirmed,
            ..
        } = action
        {
            if id.is_some() == new_id.is_some() {
                return self.ui_to(
                    &owner,
                    Event::EditFailed("保存目标已失效，请重新选择动作。".into()),
                );
            }
            return self.save(
                owner,
                id,
                revision,
                script,
                run,
                shell_confirmed,
                new_id,
                icon,
                history_edit,
            );
        }
        self.user_action(action)
    }

    pub(super) fn send_editor_event(&self, owner: &str, event: &Event) -> io::Result<()> {
        let Some(editor) = self.embedded.as_ref().filter(|e| e.owner == owner) else {
            return Ok(());
        };
        self.send_editor_part(owner, editor.output.borrow_mut().enqueue(event))
    }

    fn send_editor_part(&self, owner: &str, result: io::Result<Option<Part>>) -> io::Result<()> {
        match result {
            Ok(Some(part)) => self.wire.send(Message::ScriptEditorData {
                owner: owner.to_owned(),
                part,
            }),
            Ok(None) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                diagnostics::record(
                    Some(owner),
                    "EDITOR_TRANSFER",
                    error.raw_os_error(),
                    None,
                    None,
                );
                self.wire.send(Message::ScriptEditorUnavailable {
                    owner: owner.to_owned(),
                    reason: error.to_string(),
                })
            }
            Err(e) => Err(e),
        }
    }

    pub(super) fn editor_next(&self, owner: String) -> io::Result<()> {
        let Some(editor) = self.embedded.as_ref().filter(|e| e.owner == owner) else {
            return Ok(());
        };
        self.send_editor_part(&owner, editor.output.borrow_mut().next())
    }

    pub(super) fn ui_to(&self, owner: &str, event: Event) -> io::Result<()> {
        if self.embedded.as_ref().is_some_and(|e| e.owner == owner) {
            self.send_editor_event(owner, &event)
        } else if self.manager(owner) {
            self.ui(event)
        } else {
            Ok(())
        }
    }

    pub(super) fn refresh_other_editor(&self, origin: &str) -> io::Result<()> {
        let Some(other) = self
            .window
            .as_ref()
            .map(|w| w.id.as_str())
            .into_iter()
            .chain(self.embedded.as_ref().map(|e| e.owner.as_str()))
            .find(|id| *id != origin)
        else {
            return Ok(());
        };
        let Ok(store) = &self.store else {
            return Ok(());
        };
        self.ui_to(
            other,
            Event::Library {
                entries: store.entries(),
                profiles: store.profiles(),
                selected: None,
                notice: String::new(),
            },
        )
    }
}
