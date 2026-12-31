use super::{
    Action, Entry, Event,
    embedded::{ActionSink, Embedded},
    fields::Fields,
    transfer::Transfer,
};
use crate::model::{Interpreter, IssueField, Issues, Profile, RunMode, Script, Source};
use gpui_kit::{prelude::*, *};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
};

pub(super) enum Navigation {
    Select(String),
    New(Source),
    Close,
    EndTransfer,
    List,
    Delete,
}

pub(super) enum PendingEdit {
    Save { id: Option<String>, run: bool },
    Delete(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PathField {
    Content,
    Directory,
    Interpreter,
    Binding,
}

pub(super) struct Run {
    pub(super) execution: String,
    pub(super) active: bool,
    pub(super) summary: String,
    pub(super) stdout: String,
    pub(super) stderr: String,
}

pub(super) struct InterpreterCheck {
    interpreter: Interpreter,
    executable: String,
    binding: Option<String>,
    pub(super) checking: bool,
    pub(super) result: Option<Result<PathBuf, String>>,
    pub(super) distributions: Vec<String>,
}

pub struct Editor {
    pub(super) tx: ActionSink,
    pub(super) embedded: Option<Embedded>,
    pub(super) execution: String,
    pub(super) entries: Vec<Entry>,
    pub(super) list_scroll: UniformListScrollHandle,
    pub(super) profiles: Vec<Profile>,
    pub(super) selected: Option<String>,
    pub(super) editing: bool,
    pub(super) fields: Fields,
    pub(super) icons: super::icons::Icons,
    pub(super) settings: bool,
    pub(super) notice: String,
    pub(super) pending_edit: Option<PendingEdit>,
    pub(super) confirmation: Option<Navigation>,
    runs: VecDeque<(String, Run)>,
    availability: Option<InterpreterCheck>,
    pub(super) closed: bool,
    pub(super) transfer: Transfer,
    pub(super) needs_sync: bool,
    pub(super) shell_confirmed: bool,
    baseline: Script,
    pub(super) revision: u64,
    pub(super) active: Arc<AtomicBool>,
    handoff: bool,
    attempted: bool,
    generation: u64,
    probe: u64,
    pub(super) picking: bool,
    pub(super) recording: Option<super::shortcut::Recording>,
    pub(super) record_focus: FocusHandle,
}

impl Editor {
    pub(super) fn new(tx: Sender<Action>, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let view = cx.weak_entity();
        w.on_window_should_close(cx, move |_, cx| {
            view.update(cx, |v, cx| {
                if v.is_busy() {
                    return false;
                }
                let import_dirty = v.has_import_draft(cx);
                if import_dirty || v.dirty(cx) {
                    if !import_dirty {
                        v.end_transfer();
                    }
                    v.confirmation = Some(Navigation::Close);
                    cx.notify();
                    return false;
                }
                v.closed();
                true
            })
            .unwrap_or(true)
        });
        Self::create(ActionSink::Standalone(tx), w, cx)
    }

    pub(super) fn create(tx: ActionSink, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let blank = Script::default();
        Self {
            embedded: None,
            tx,
            execution: String::new(),
            entries: vec![],
            list_scroll: UniformListScrollHandle::new(),
            profiles: vec![],
            selected: None,
            editing: false,
            fields: Fields::new(&blank, false, w, cx),
            icons: Default::default(),
            settings: false,
            notice: String::new(),
            pending_edit: None,
            confirmation: None,
            runs: VecDeque::new(),
            availability: None,
            closed: false,
            transfer: Transfer::None,
            needs_sync: false,
            shell_confirmed: false,
            baseline: blank,
            revision: 0,
            active: Arc::new(AtomicBool::new(false)),
            handoff: false,
            attempted: false,
            generation: 0,
            probe: 0,
            picking: false,
            recording: None,
            record_focus: cx.focus_handle(),
        }
    }

    pub(super) fn prepare_open(
        &mut self,
        execution: String,
        active: Arc<AtomicBool>,
        handoff: bool,
        entries: Vec<Entry>,
        profiles: Vec<Profile>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fresh = self.execution.is_empty();
        if self.pending() && self.execution != execution {
            // An old owner's click may still be queued when a fresh invocation takes ownership.
            self.pending_edit = None;
            self.notice = "请核对草稿后重新保存。".into();
        }
        self.execution = execution;
        self.active = active;
        self.handoff = handoff;
        self.attempted = false;
        self.entries = entries;
        self.profiles = profiles;
        if fresh && let Some(entry) = self.entries.first().cloned() {
            self.edit(Some(entry), Script::default(), w, cx);
        }
    }

    pub(super) fn finish_open(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.live() {
            return;
        }
        if self.handoff {
            let _ = self.tx.send(Action::Ready(
                self.execution.clone(),
                lesportal_ui::foreground_window_handle(w),
            ));
        } else {
            w.activate_window();
            self.opened(w, cx);
        }
        cx.notify();
    }

    pub(super) fn foreground_target(&mut self, id: &str, w: &Window) -> Option<u64> {
        if !self.live() || self.execution != id || !self.handoff || self.attempted {
            return None;
        }
        self.attempted = true;
        Some(lesportal_ui::foreground_window_handle(w))
    }

    pub(super) fn live(&self) -> bool {
        !self.closed && self.active.load(Ordering::Acquire)
    }
    pub(super) fn ready(&self) -> bool {
        self.live() && !self.handoff
    }

    fn opened(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.editing && matches!(self.transfer, Transfer::None) {
            self.fields.name.focus_handle(cx).focus(w, cx);
        }
        let _ = self.tx.send(Action::Opened(self.execution.clone()));
    }

    fn closed(&mut self) {
        if !self.closed {
            self.closed = true;
            let _ = self.tx.send(Action::Closed(self.execution.clone()));
        }
    }

    pub(super) fn receive(&mut self, event: Event, w: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        match event {
            Event::Icons { snapshot, conflict } => self.receive_icons(snapshot, conflict, cx),
            Event::ImportPreview { owner, token, rows } if owner == self.execution => {
                self.import_preview(token, rows, w, cx)
            }
            Event::Imported {
                owner,
                entries,
                profiles,
                selected,
                mut notice,
            } if owner == self.execution => {
                self.transfer = Transfer::None;
                let preserve = self.dirty(cx);
                self.entries = entries;
                self.profiles = profiles;
                if preserve {
                    if let Some(id) = &self.selected
                        && !self
                            .entries
                            .iter()
                            .any(|e| e.id == *id && e.revision == self.revision)
                    {
                        self.detach_draft();
                        notice.push_str(" 当前动作已更新；原编辑草稿仍在，点保存将另存为新动作。");
                    }
                } else if let Some(id) = selected.as_ref().or(self.selected.as_ref())
                    && let Some(entry) = self.entries.iter().find(|e| &e.id == id)
                    && (self.selected.as_ref() != Some(id) || self.revision != entry.revision)
                {
                    self.edit(Some(entry.clone()), Script::default(), w, cx);
                    self.fields.name.focus_handle(cx).focus(w, cx);
                }
                self.notice = notice;
            }
            Event::SyncState { owner, needed } if owner == self.execution => {
                self.needs_sync = needed
            }
            Event::TransferError { owner, message } if owner == self.execution => {
                self.transfer_error(message)
            }
            Event::Exported { owner, message } if owner == self.execution => {
                self.transfer = Transfer::None;
                self.notice = message;
            }
            Event::Confirmed(id) if id == self.execution && self.handoff && self.live() => {
                self.handoff = false;
                self.opened(w, cx);
            }
            Event::Close(id) if id == self.execution => {
                self.closed();
                w.remove_window();
            }
            Event::Library {
                entries,
                profiles,
                selected,
                notice,
            } => {
                let ack = self
                    .take_edit_receipt(selected.as_deref(), &entries)
                    .is_some();
                self.entries = entries;
                self.profiles = profiles;
                // Another editor's refresh may follow an Icons event that
                // just satisfied our last edit. Keep the live picker intact.
                let keep_picker = self.icons.picker.is_some()
                    && selected.is_none()
                    && self.selected.as_ref().is_none_or(|id| {
                        self.entries
                            .iter()
                            .any(|e| &e.id == id && e.revision == self.revision)
                    });
                if ack || (!self.pending() && !keep_picker && !self.dirty(cx)) {
                    let entry = selected
                        .as_ref()
                        .and_then(|id| self.entries.iter().find(|e| &e.id == id))
                        .or_else(|| self.entries.first())
                        .cloned();
                    if entry.is_some() {
                        self.edit(entry, Script::default(), w, cx);
                    } else {
                        self.edit(None, Script::default(), w, cx);
                        self.editing = false;
                    }
                }
                self.notice = notice;
                self.purge_runs();
            }
            Event::EditFailed(message) => {
                self.pending_edit = None;
                self.notice = message;
            }
            Event::Notice(message) => self.notice = message,
            Event::Run {
                id,
                execution,
                active,
                summary,
                stdout,
                stderr,
            } => {
                if self.entries.iter().any(|entry| entry.id == id) {
                    self.runs.retain(|(key, _)| key != &id);
                    self.runs.push_back((
                        id,
                        Run {
                            execution,
                            active,
                            summary,
                            stdout,
                            stderr,
                        },
                    ));
                    // Keep output only for recent completed runs; every live run keeps its Stop control.
                    if self.runs.iter().filter(|(_, run)| !run.active).count() > 16
                        && let Some(i) = self.runs.iter().position(|(_, run)| !run.active)
                    {
                        self.runs.remove(i);
                    }
                }
            }
            _ => return,
        }
        cx.notify();
    }

    pub(super) fn purge_runs(&mut self) {
        self.runs
            .retain(|(id, _)| self.entries.iter().any(|entry| &entry.id == id));
    }

    pub(super) fn detach_draft(&mut self) {
        self.selected = None;
        self.revision = 0;
        self.baseline = Script::default();
        self.icons.baseline = Default::default();
    }

    pub(super) fn clear_editor(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.recording = None;
        self.reset_icon(None);
        self.baseline = Script::default();
        self.fields = Fields::new(&self.baseline, self.embedded.is_some(), w, cx);
        self.revision = 0;
        self.editing = false;
        self.settings = false;
        self.shell_confirmed = false;
        self.confirmation = None;
        self.generation = self.generation.wrapping_add(1);
        self.picking = false;
        self.availability = None;
    }

    pub(super) fn dirty(&self, cx: &App) -> bool {
        self.editing
            && (self.fields.script(cx) != self.baseline
                || self.icons.draft != self.icons.baseline
                || self.icons.history.changed()
                || (self.fields.source == Source::Shortcut && self.fields.chord.incomplete())
                || (self.shell_confirmed
                    && self
                        .selected
                        .as_ref()
                        .and_then(|id| self.entries.iter().find(|e| &e.id == id))
                        .is_some_and(|e| !e.pending.is_empty())))
    }

    pub(super) fn selected_run(&self) -> Option<&Run> {
        self.run_for(self.selected.as_deref()?)
    }

    pub(super) fn run_for(&self, selected: &str) -> Option<&Run> {
        self.runs
            .iter()
            .find(|(id, _)| id == selected)
            .map(|(_, run)| run)
    }

    pub(super) fn edit(
        &mut self,
        entry: Option<Entry>,
        blank: Script,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.recording = None;
        self.revision = entry.as_ref().map_or(0, |e| e.revision);
        self.shell_confirmed = false;
        self.selected = entry.as_ref().map(|e| e.id.clone());
        self.reset_icon(entry.as_ref());
        if let Some(index) = self
            .selected
            .as_ref()
            .and_then(|id| self.entries.iter().position(|e| &e.id == id))
        {
            self.list_scroll
                .scroll_to_item(index, ScrollStrategy::Nearest);
        }
        self.baseline = entry.map_or(blank, |e| e.script);
        self.fields = Fields::new(&self.baseline, self.embedded.is_some(), w, cx);
        cx.subscribe_in(
            &self.fields.body,
            w,
            |_, _, _: &gpui_kit::component::input::InputEvent, _, cx| cx.notify(),
        )
        .detach();
        self.editing = true;
        self.confirmation = None;
        self.settings = self.baseline.elevated;
        self.generation = self.generation.wrapping_add(1);
        self.picking = false;
        self.notice.clear();
        self.check_environment(cx);
    }

    pub(super) fn navigate(&mut self, nav: Navigation, w: &mut Window, cx: &mut Context<Self>) {
        if self.pending() || !self.live() || self.handoff {
            return;
        }
        if self.editing
            && matches!(&nav, Navigation::Select(id) if self.selected.as_ref() == Some(id))
        {
            return;
        }
        self.recording = None;
        if self.dirty(cx) || matches!(nav, Navigation::Delete) {
            self.confirmation = Some(nav);
        } else {
            self.navigate_now(nav, w, cx);
        }
        cx.notify();
    }

    pub(super) fn navigate_now(&mut self, nav: Navigation, w: &mut Window, cx: &mut Context<Self>) {
        self.confirmation = None;
        match nav {
            Navigation::Select(id) => {
                if let Some(entry) = self.entries.iter().find(|e| e.id == id).cloned() {
                    self.edit(Some(entry), Script::default(), w, cx);
                    if let Some(embedded) = &self.embedded {
                        // Leave the list without entering a text field. Tab starts inside the form.
                        embedded.editor_focus.focus(w, cx);
                    }
                }
            }
            Navigation::New(source) => {
                self.edit(
                    None,
                    Script {
                        source,
                        mode: if source == Source::Program {
                            RunMode::Launch
                        } else {
                            RunMode::Silent
                        },
                        ..Script::default()
                    },
                    w,
                    cx,
                );
                if matches!(source, Source::File | Source::Program) {
                    self.pick(PathField::Content, w, cx);
                } else {
                    self.fields.name.focus_handle(cx).focus(w, cx);
                }
            }
            Navigation::List => self.return_to_list(w, cx),
            Navigation::EndTransfer => {
                self.end_transfer();
                if self.live() {
                    self.notice.clear();
                }
                if self.editing {
                    self.fields.name.focus_handle(cx).focus(w, cx);
                }
            }
            Navigation::Close => {
                self.end_transfer();
                self.closed();
                w.remove_window();
            }
            Navigation::Delete => {
                if let Some(id) = self.selected.clone() {
                    self.submit(Action::Delete {
                        owner: self.execution.clone(),
                        id,
                        revision: self.revision,
                    });
                }
            }
        }
        cx.notify();
    }

    pub(super) fn read_only_record(&self) -> bool {
        self.selected
            .as_ref()
            .and_then(|id| self.entries.iter().find(|entry| &entry.id == id))
            .is_some_and(|entry| {
                entry
                    .pending
                    .iter()
                    .any(|why| why == super::TRUNCATED_DEFINITION)
            })
    }

    // Keep button validation and submission in sync. This only reads the form,
    // never probes a file or starts an interpreter.
    fn script_for_save(&self, cx: &App) -> Script {
        let mut script = self.fields.script(cx);
        script.name = script.name.trim().to_owned();
        script
    }

    pub(super) fn new_action_issues(&self, cx: &App) -> Issues {
        if self.selected.is_some() || (self.embedded.is_some() && !self.editing) {
            return Vec::new();
        }
        let script = self.script_for_save(cx);
        let mut issues = script.issues(false);
        if script.source == Source::Shortcut
            && let Err(message) = self.selected_chord()
        {
            issues.retain(|(field, _)| *field != IssueField::Content);
            issues.push((IssueField::Content, message));
        }
        issues
    }

    pub(super) fn save(&mut self, run: bool, cx: &mut Context<Self>) {
        if self.icons.loading {
            self.notice = "正在读取程序图标，请稍后保存。".into();
            cx.notify();
            return;
        }
        if self.read_only_record() {
            self.notice = super::TRUNCATED_DEFINITION.into();
            cx.notify();
            return;
        }
        if self.pending() || !self.live() || self.handoff || self.confirmation.is_some() {
            return;
        }
        self.recording = None;
        if self.fields.source == Source::Shortcut
            && let Err(error) = self.selected_chord()
        {
            if self.selected.is_some() {
                self.notice = error;
            }
            cx.notify();
            return;
        }
        let script = self.script_for_save(cx);
        let run = run && self.fields.source != Source::Shortcut;
        let icon = self.icon_change(&script);
        if let Some(change) = &icon
            && let Some(id) = &self.selected
        {
            let latest = self
                .icons
                .snapshot
                .icons
                .get(id)
                .cloned()
                .unwrap_or_default();
            if latest != change.before && latest != change.after {
                self.notice = "此动作的图标已在其他位置修改，请重新打开图标选择器确认。".into();
                cx.notify();
                return;
            }
        }
        let history = self
            .icons
            .history
            .changed()
            .then(|| self.icons.history.effective(&self.icons.snapshot.history));
        let artwork_only = (icon.is_some() || history.is_some())
            && !self.shell_confirmed
            && script == self.baseline
            && self.selected.is_some();
        match if artwork_only {
            Ok(())
        } else {
            script.validate()
        } {
            Ok(()) => self.submit(Action::Save {
                owner: self.execution.clone(),
                id: self.selected.clone(),
                revision: self.revision,
                icon,
                history_edit: history
                    .as_ref()
                    .map(|_| Box::new(self.icons.history.clone())),
                history,
                script,
                run,
                shell_confirmed: self.shell_confirmed,
            }),
            Err(message) if self.selected.is_some() => self.notice = message,
            Err(_) => {} // A new draft shows all current issues beside the fields.
        }
        cx.notify();
    }

    pub(super) fn stop_run(&mut self, execution: &str) {
        if self.tx.send(Action::Stop(execution.to_owned())).is_err() {
            self.tx.disconnected(execution, "STOP_DISCONNECTED");
            self.notice = "未能停止脚本，请重新打开脚本管理。".into();
        } else if let Some((_, run)) = self
            .runs
            .iter_mut()
            .find(|(_, run)| run.execution == execution)
        {
            run.summary = "正在停止".into();
        }
    }

    pub(super) fn pending(&self) -> bool {
        self.pending_edit.is_some()
    }

    // The other editor publishes passive Library refreshes with no selection.
    // Match the submitted target even if a later refresh detached the draft.
    pub(super) fn take_edit_receipt(
        &mut self,
        selected: Option<&str>,
        entries: &[Entry],
    ) -> Option<PendingEdit> {
        self.pending_edit.take_if(|edit| match (edit, selected) {
            (PendingEdit::Save { id, .. }, Some(saved)) => {
                id.as_deref().is_none_or(|id| id == saved)
                    && entries.iter().any(|entry| entry.id == saved)
            }
            (PendingEdit::Delete(id), None) => !entries.iter().any(|entry| entry.id == *id),
            _ => false,
        })
    }

    fn submit(&mut self, action: Action) {
        let edit = match &action {
            Action::Save { id, run, .. } => PendingEdit::Save {
                id: id.clone(),
                run: *run,
            },
            Action::Delete { id, .. } => PendingEdit::Delete(id.clone()),
            _ => unreachable!("only saves and deletes submit an edit"),
        };
        match self.tx.send(action) {
            Ok(()) => {
                self.pending_edit = Some(edit);
                self.notice.clear();
            }
            Err(_) => {
                self.tx.disconnected(&self.execution, "EDIT_DISCONNECTED");
                self.notice = "未能保存，请重新打开脚本管理。".into();
            }
        }
    }

    pub(super) fn set_source(&mut self, source: Source, cx: &mut Context<Self>) {
        if self.fields.source != source {
            self.recording = None;
            self.fields.source = source;
            self.fields.mode = if source == Source::Program {
                RunMode::Launch
            } else {
                RunMode::Silent
            };
            self.check_environment(cx);
        }
        cx.notify();
    }

    // Editing a custom path does not start a probe. Neither an old result nor
    // its progress indicator belongs to a different draft target.
    pub(super) fn current_check(&self, cx: &App) -> Option<&InterpreterCheck> {
        let check = self.availability.as_ref()?;
        let fields = &self.fields;
        (check.interpreter == fields.interpreter
            && check.binding == fields.binding(cx)
            && (check.interpreter != Interpreter::Custom
                || check.executable == fields.executable.read(cx).value().trim()))
        .then_some(check)
    }

    pub(super) fn check_environment(&mut self, cx: &mut Context<Self>) {
        self.probe = self.probe.wrapping_add(1);
        let probe = self.probe;
        if matches!(self.fields.source, Source::Program | Source::Shortcut) {
            self.availability = None;
            return;
        }
        let interpreter = self.fields.interpreter;
        // A slow path lookup may outlive the window. Only send executable information to it.
        let profile = (interpreter == Interpreter::Custom).then(|| Profile {
            executable: self.fields.executable.read(cx).value().trim().into(),
            ..Default::default()
        });
        let executable = profile
            .as_ref()
            .map(|p| p.executable.clone())
            .unwrap_or_default();
        let script = Script {
            interpreter,
            interpreter_path: self.fields.binding(cx),
            ..Default::default()
        };
        // Keep the previous line (including a wrapped error) during a recheck.
        let result = self
            .current_check(cx)
            .and_then(|check| check.result.clone());
        self.availability = Some(InterpreterCheck {
            interpreter,
            executable,
            binding: script.interpreter_path.clone(),
            checking: true,
            result,
            distributions: Vec::new(),
        });
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let result = if script.interpreter_path.is_some() {
                crate::interpreters::selected_interpreter(&script)
            } else {
                crate::interpreters::availability(interpreter, profile.as_ref())
            };
            let distributions = if interpreter == Interpreter::Wsl {
                crate::interpreters::wsl_distributions().unwrap_or_default()
            } else {
                Vec::new()
            };
            (result, distributions)
        });
        cx.spawn(async move |v, cx| {
            let (result, distributions) = task.await;
            let _ = v.update(cx, |v, cx| {
                if v.probe == probe
                    && let Some(check) = &mut v.availability
                {
                    check.checking = false;
                    check.result = Some(result);
                    check.distributions = distributions;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn pick(&mut self, field: PathField, w: &mut Window, cx: &mut Context<Self>) {
        if self.pending() || self.picking {
            return;
        }
        self.picking = true;
        let generation = self.generation;
        let choice = cx.prompt_for_paths(PathPromptOptions {
            files: field != PathField::Directory,
            directories: field == PathField::Directory,
            multiple: false,
            prompt: Some("选择".into()),
        });
        cx.spawn_in(w, async move |v, cx| {
            let result = choice.await;
            let _ = cx.update(|w, cx| {
                v.update(cx, |v, cx| {
                    if v.generation != generation || v.closed {
                        return;
                    }
                    v.picking = false;
                    match result {
                        Ok(Ok(Some(paths))) => {
                            if let Some(path) = paths.first() {
                                v.picked(field, path, w, cx);
                            }
                        }
                        Ok(Ok(None)) => {}
                        error => {
                            let code = if let Ok(Err(error)) = error {
                                error
                                    .downcast_ref::<std::io::Error>()
                                    .and_then(|e| e.raw_os_error())
                                    .map(|c| c as u32)
                            } else {
                                None
                            };
                            v.notice = "无法打开文件选择器，可以直接填写路径。".into();
                            let _ = v.tx.send(Action::Report(
                                v.execution.clone(),
                                "FILE_PICKER_FAILED".into(),
                                code,
                            ));
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    fn picked(&mut self, field: PathField, path: &Path, w: &mut Window, cx: &mut Context<Self>) {
        let path_text = path.to_string_lossy().into_owned();
        let entity = match field {
            PathField::Content => &self.fields.path,
            PathField::Directory => &self.fields.cwd,
            PathField::Interpreter => &self.fields.executable,
            PathField::Binding => {
                self.fields.bind(path_text, w, cx);
                self.check_environment(cx);
                return;
            }
        };
        entity.update(cx, |v, cx| v.set_value(path_text, w, cx));
        if field == PathField::Content && self.selected.is_none() {
            if self.fields.name.read(cx).value().is_empty()
                && let Some(stem) = path.file_stem()
            {
                self.fields.name.update(cx, |v, cx| {
                    v.set_value(stem.to_string_lossy().into_owned(), w, cx)
                });
            }
            if self.fields.source == Source::File && !self.fields.environment_chosen {
                // Infer once for a new draft. Relocating the file must retain its chosen runtime.
                self.fields.environment_chosen = true;
                let extension = path
                    .extension()
                    .and_then(|x| x.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                match extension.as_str() {
                    "exe" | "com" => self.set_source(Source::Program, cx),
                    "cmd" | "bat" => self.fields.interpreter = Interpreter::Cmd,
                    "py" => self.fields.interpreter = Interpreter::Python,
                    "js" | "cjs" | "mjs" => self.fields.interpreter = Interpreter::Node,
                    "sh" => self.fields.interpreter = Interpreter::GitBash,
                    "ps1" => self.fields.interpreter = Interpreter::WindowsPowerShell,
                    _ => {
                        if let Some(profile) = self.profiles.iter().find(|p| {
                            !extension.is_empty()
                                && p.extension
                                    .trim_start_matches('.')
                                    .eq_ignore_ascii_case(&extension)
                        }) {
                            self.fields.set_profile(profile, w, cx);
                        } else {
                            self.fields.interpreter = Interpreter::Custom;
                        }
                    }
                }
            }
        }
        if field == PathField::Content
            && self.fields.source == Source::Program
            && self.supports_icons()
        {
            self.load_program_icon(path, cx);
        }
        self.check_environment(cx);
    }
}
