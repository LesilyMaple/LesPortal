use super::{
    Action, Entry, Event,
    embedded::{ActionSink, Embedded},
    fields::Fields,
    transfer::Transfer,
};
use crate::model::{Interpreter, Profile, RunMode, Script, Source};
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
    List,
    Delete,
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
    pub(super) settings: bool,
    pub(super) notice: String,
    pub(super) pending: bool,
    pub(super) confirmation: Option<Navigation>,
    runs: VecDeque<(String, Run)>,
    pub(super) availability: Option<(Interpreter, String, Result<PathBuf, String>)>,
    pub(super) distributions: Vec<String>,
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
                if v.transfer.busy() {
                    return false;
                }
                if v.pending || v.dirty(cx) {
                    if !v.pending {
                        v.end_transfer();
                        v.confirmation = Some(Navigation::Close);
                    }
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
            fields: Fields::new(&blank, w, cx),
            settings: false,
            notice: String::new(),
            pending: false,
            confirmation: None,
            runs: VecDeque::new(),
            availability: None,
            distributions: Vec::new(),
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

    pub(super) fn open(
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
        if self.pending && self.execution != execution {
            // An old owner's click may still be queued when a fresh invocation takes ownership.
            self.pending = false;
            self.notice = "窗口已重新激活，请核对草稿后保存。".into();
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
        if !self.live() {
            return;
        }
        if handoff {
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
                self.entries = entries;
                self.profiles = profiles;
                let entry = selected
                    .as_ref()
                    .and_then(|id| self.entries.iter().find(|e| &e.id == id))
                    .or_else(|| self.entries.first())
                    .cloned();
                if self.pending || !self.dirty(cx) {
                    if entry.is_some() {
                        self.edit(entry, Script::default(), w, cx);
                    } else {
                        self.edit(None, Script::default(), w, cx);
                        self.editing = false;
                    }
                }
                self.pending = false;
                self.notice = notice;
                self.runs
                    .retain(|(id, _)| self.entries.iter().any(|e| &e.id == id));
            }
            Event::EditFailed(message) => {
                self.pending = false;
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
    }

    pub(super) fn clear_editor(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.recording = None;
        self.baseline = Script::default();
        self.fields = Fields::new(&self.baseline, w, cx);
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
        if let Some(index) = self
            .selected
            .as_ref()
            .and_then(|id| self.entries.iter().position(|e| &e.id == id))
        {
            self.list_scroll
                .scroll_to_item(index, ScrollStrategy::Nearest);
        }
        self.baseline = entry.map_or(blank, |e| e.script);
        self.fields = Fields::new(&self.baseline, w, cx);
        for field in [&self.fields.profile_name, &self.fields.executable] {
            cx.subscribe_in(
                field,
                w,
                |_, _, _: &gpui_kit::component::input::InputEvent, _, cx| cx.notify(),
            )
            .detach();
        }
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
        if self.pending || !self.live() || self.handoff {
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
                    if self.embedded.is_some() {
                        self.fields.name.focus_handle(cx).focus(w, cx);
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
            Navigation::Close => {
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

    pub(super) fn save(&mut self, run: bool, cx: &mut Context<Self>) {
        if self.read_only_record() {
            self.notice = super::TRUNCATED_DEFINITION.into();
            cx.notify();
            return;
        }
        if self.pending || !self.live() || self.handoff || self.confirmation.is_some() {
            return;
        }
        self.recording = None;
        if self.fields.source == Source::Shortcut
            && let Err(error) = self.fields.chord.value()
        {
            self.notice = error;
            cx.notify();
            return;
        }
        let run = run && self.fields.source != Source::Shortcut;
        let mut script = self.fields.script(cx);
        script.name = script.name.trim().to_owned();
        match script.validate() {
            Ok(()) => self.submit(Action::Save {
                owner: self.execution.clone(),
                id: self.selected.clone(),
                revision: self.revision,
                script,
                run,
                shell_confirmed: self.shell_confirmed,
            }),
            Err(message) => self.notice = message,
        }
        cx.notify();
    }

    fn submit(&mut self, action: Action) {
        if let Some(e) = &mut self.embedded {
            e.save_run = matches!(&action, Action::Save { run: true, .. });
            e.delete_id = match &action {
                Action::Delete { id, .. } => Some(id.clone()),
                _ => None,
            };
        }
        match self.tx.send(action) {
            Ok(()) => {
                self.pending = true;
                self.notice = "正在保存变更…".into();
            }
            Err(_) => self.notice = "管理会话已结束，请从命令面板重新打开。".into(),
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

    pub(super) fn check_environment(&mut self, cx: &mut Context<Self>) {
        self.availability = None;
        self.distributions.clear();
        self.probe = self.probe.wrapping_add(1);
        let probe = self.probe;
        if matches!(self.fields.source, Source::Program | Source::Shortcut) {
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
                if v.probe == probe {
                    v.availability = Some((interpreter, executable, result));
                    v.distributions = distributions;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn pick(&mut self, field: PathField, w: &mut Window, cx: &mut Context<Self>) {
        if self.pending || self.picking {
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
        self.check_environment(cx);
    }
}
