use super::{Event, Pending, Session, Store, diagnostics};
use crate::{
    exchange,
    store::imports::{ImportDecision, ImportPlan, ImportSummary},
};
use lesportal_protocol::MAX_SCRIPT_ITEMS;
use std::{
    collections::{HashMap, HashSet},
    io,
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub(super) enum WorkKind {
    Preview,
    Apply,
    Export,
    Save,
    Delete,
}

impl WorkKind {
    fn stage(self) -> &'static str {
        match self {
            Self::Preview => "READ_SCRIPT_IMPORT",
            Self::Apply => "COMMIT_SCRIPT_IMPORT",
            Self::Export => "EXPORT_SCRIPTS",
            Self::Save => "SAVE_SCRIPT",
            Self::Delete => "DELETE_SCRIPT",
        }
    }
}

pub(super) enum Outcome {
    Preview(ImportPlan),
    Imported(Store, ImportSummary),
    Exported,
    Edit {
        store: Store,
        saved: Option<(String, u64)>,
        deleted: Option<String>,
        history: Option<lesportal_script_editor::IconHistoryDraft>,
        run: bool,
    },
}

struct Work {
    kind: WorkKind,
    owner: String,
    result: mpsc::Receiver<io::Result<Outcome>>,
}

type LibraryTask = Box<dyn FnOnce(Store) -> io::Result<Outcome> + Send>;

struct QueuedWork {
    owner: String,
    kind: WorkKind,
    task: LibraryTask,
}

#[derive(Default)]
pub(super) struct Transfer {
    work: Option<Work>,
    queued: Option<QueuedWork>,
    preview: HashMap<String, (String, Arc<ImportPlan>)>,
}

impl Transfer {
    pub fn busy(&self) -> bool {
        self.work.is_some() || self.queued.is_some()
    }
    pub fn close_manager(&mut self, owner: &str) {
        self.preview.remove(owner);
        if self
            .queued
            .as_ref()
            .is_some_and(|w| w.owner == owner && matches!(w.kind, WorkKind::Preview))
        {
            self.queued = None;
        }
    }
    pub fn discard_token(&mut self, owner: &str, token: &str) {
        if self.preview.get(owner).is_some_and(|(id, _)| id == token) {
            self.preview.remove(owner);
        }
    }
}

impl Session<'_> {
    pub(super) fn finish_writes_on_stop(&mut self) {
        // An upgrade can copy this generation as soon as the process exits.
        // Finish accepted writes, including a write waiting for collection.
        if let Some(work) = self.transfer.work.take()
            && !matches!(work.kind, WorkKind::Preview)
        {
            let outcome = work
                .result
                .recv()
                .unwrap_or_else(|_| Err(io::Error::other("脚本文件处理线程已中断。")));
            if let Err(error) = outcome {
                diagnostics::record(
                    Some(&work.owner),
                    work.kind.stage(),
                    error.raw_os_error(),
                    None,
                    None,
                );
            }
        }
        if let Some(queued) = self.transfer.queued.take()
            && !matches!(queued.kind, WorkKind::Preview)
        {
            if let Some(store) = self.cleanup.finish_current() {
                self.store = Ok(store);
            }
            let result = self
                .store
                .as_ref()
                .map_err(|_| io::Error::other("无法读取本地脚本库。"))
                .and_then(|store| (queued.task)(store.clone()));
            if let Err(error) = result {
                diagnostics::record(
                    Some(&queued.owner),
                    queued.kind.stage(),
                    error.raw_os_error(),
                    None,
                    None,
                );
            }
        }
    }

    fn work_failed(&self, kind: WorkKind, owner: String, error: io::Error) -> io::Result<()> {
        diagnostics::record(Some(&owner), kind.stage(), error.raw_os_error(), None, None);
        if !self.edit_owner(&owner) {
            return Ok(());
        }
        // Keep actionable validation hints, never display an arbitrary I/O or parser error.
        let reason = error.to_string();
        let message = match (kind, error.kind()) {
            (_, io::ErrorKind::PermissionDenied) => "无法访问文件，请检查读写权限。",
            (_, io::ErrorKind::NotFound) => "找不到文件或目录，请重新选择。",
            (_, io::ErrorKind::AlreadyExists) => "文件已存在，请更换名称。",
            (_, _) if reason.contains("图标同步数据超过") => "图标数据过多，请分批导入。",
            (_, _) if reason.contains("超过") || reason.contains("最多可保存") => {
                "文件过大或动作数量过多，请减少内容后重试。"
            }
            (_, _) if reason.contains("已修改") || reason.contains("预览已关闭") => {
                "动作已变化，请重新选择。"
            }
            (WorkKind::Export, _) if reason.contains("插件私有数据目录") => {
                "请选择插件数据目录以外的位置。"
            }
            (WorkKind::Preview, _) => "无法读取导入文件，请检查文件格式和版本。",
            (WorkKind::Apply, _) => "导入失败，请重新预览并检查所选动作。",
            (WorkKind::Export, _) => "导出失败，请检查源文件和保存位置。",
            (WorkKind::Save, _) => "保存失败，请检查脚本设置后重试。",
            (WorkKind::Delete, _) => "删除失败，请重新选择动作后重试。",
        }
        .to_owned();
        if matches!(kind, WorkKind::Save | WorkKind::Delete) {
            self.ui_to(&owner, Event::EditFailed(message))
        } else {
            self.ui(Event::TransferError { owner, message })
        }
    }

    // Only this session writes the library. A worker may take time on network paths
    // or decompression; the IPC thread still answers pings and cancels executions.
    pub(super) fn start_work(
        &mut self,
        owner: String,
        kind: WorkKind,
        work: impl FnOnce(Store) -> io::Result<Outcome> + Send + 'static,
    ) -> io::Result<()> {
        if self.editing() {
            return self.work_failed(
                kind,
                owner,
                io::Error::other("正在处理上一项操作，请稍后再试。"),
            );
        }
        if self.cleanup.running() {
            self.cleanup.prioritize_edit();
            self.transfer.queued = Some(QueuedWork {
                owner,
                kind,
                task: Box::new(work),
            });
            return Ok(());
        }
        self.spawn_library_work(owner, kind, work)
    }

    pub(super) fn resume_library_work(&mut self) -> io::Result<()> {
        if let Some(queued) = self.transfer.queued.take() {
            self.spawn_library_work(queued.owner, queued.kind, queued.task)?;
        }
        Ok(())
    }

    fn spawn_library_work(
        &mut self,
        owner: String,
        kind: WorkKind,
        work: impl FnOnce(Store) -> io::Result<Outcome> + Send + 'static,
    ) -> io::Result<()> {
        let Ok(store) = &self.store else {
            return self.work_failed(kind, owner, io::Error::other("无法读取本地脚本库。"));
        };
        let store = store.clone();
        let (send, result) = mpsc::sync_channel(1);
        match thread::Builder::new()
            .name("script-library-io".into())
            .spawn(move || {
                let _ = send.send(work(store));
            }) {
            Ok(_) => {
                self.transfer.work = Some(Work {
                    owner,
                    kind,
                    result,
                });
                Ok(())
            }
            Err(e) => self.work_failed(kind, owner, e),
        }
    }

    pub(super) fn preview_import(&mut self, owner: String, paths: Vec<PathBuf>) -> io::Result<()> {
        self.start_work(owner, WorkKind::Preview, move |store| {
            let candidates = exchange::read_sources(&paths)?;
            Ok(Outcome::Preview(store.plan_import(candidates)?))
        })
    }

    pub(super) fn apply_import(
        &mut self,
        owner: String,
        token: String,
        choices: Vec<ImportDecision>,
    ) -> io::Result<()> {
        let Some((_, plan)) = self
            .transfer
            .preview
            .get(&owner)
            .filter(|(id, _)| id == &token)
        else {
            return self.work_failed(
                WorkKind::Apply,
                owner,
                io::Error::other("此预览已关闭，请重新选择导入文件。"),
            );
        };
        let plan = Arc::clone(plan);
        self.start_work(owner, WorkKind::Apply, move |mut store| {
            let summary = store.apply_import(&plan, choices)?;
            Ok(Outcome::Imported(store, summary))
        })
    }

    pub(super) fn export_scripts(
        &mut self,
        owner: String,
        destination: PathBuf,
        items: Vec<(String, u64, bool)>,
        plain: bool,
    ) -> io::Result<()> {
        self.start_work(owner, WorkKind::Export, move |store| {
            store.validate_export_destination(&destination)?;
            if items.is_empty() || items.len() > MAX_SCRIPT_ITEMS || (plain && items.len() != 1) {
                return Err(io::Error::other(
                    "请选择要导出的动作。另存普通脚本时只能选择一项。",
                ));
            }
            let mut selected = HashSet::new();
            let mut total = 0usize;
            let mut payload = Vec::with_capacity(items.len());
            for (id, revision, include_file) in items {
                if !selected.insert(id.clone()) {
                    return Err(io::Error::other("导出列表中含有重复动作。"));
                }
                let item = store.export_item(&id, revision, plain || include_file)?;
                let metadata = serde_json::to_vec(&item.script)?.len();
                total = total
                    .saturating_add(metadata)
                    .saturating_add(item.attachment.as_ref().map_or(0, |a| a.bytes.len()));
                if total > exchange::MAX_TOTAL_BYTES {
                    return Err(io::Error::other("所选内容超过动作包容量，请分批导出。"));
                }
                payload.push(item);
            }
            if plain {
                let item = &payload[0];
                exchange::write_native(&destination, &item.script, item.attachment.as_ref())?;
            } else {
                exchange::write_package(&destination, &payload)?;
            }
            Ok(Outcome::Exported)
        })
    }

    pub(super) fn poll_transfer(&mut self) -> io::Result<()> {
        let Some(work) = self.transfer.work.as_ref() else {
            return Ok(());
        };
        let answer = match work.result.try_recv() {
            Ok(answer) => answer,
            Err(mpsc::TryRecvError::Empty) => return Ok(()),
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(io::Error::other("脚本文件处理线程已中断。"))
            }
        };
        let work = self.transfer.work.take().expect("polled active worker");
        let owner = work.owner;
        let value = match answer {
            Ok(outcome) => outcome,
            Err(error) => return self.work_failed(work.kind, owner, error),
        };
        match value {
            Outcome::Preview(plan) if self.edit_owner(&owner) => {
                let token = Uuid::new_v4().to_string();
                let rows = plan.rows.clone();
                self.transfer
                    .preview
                    .insert(owner.clone(), (token.clone(), Arc::new(plan)));
                self.ui(Event::ImportPreview { owner, token, rows })
            }
            Outcome::Exported if self.edit_owner(&owner) => self.ui(Event::Exported {
                owner,
                message: String::new(),
            }),
            Outcome::Imported(store, counts) => {
                self.replace_store(store);
                self.schedule_cleanup(Some(&owner));
                self.transfer.preview.remove(&owner);
                let summary = format!(
                    "新增 {} 个，更新 {} 个，跳过 {} 个，待配置 {} 个",
                    counts.added, counts.updated, counts.skipped, counts.pending
                );
                self.sync_catalog(Pending::Import {
                    owner,
                    summary,
                    selected: counts.selected,
                })
            }
            Outcome::Edit {
                store,
                saved,
                deleted,
                history,
                run,
            } => {
                self.replace_store(store);
                if let Some(draft) = history
                    && let Ok(store) = &self.store
                {
                    self.icon_sync.saved(draft, &store.icons.history);
                }
                self.schedule_cleanup(Some(&owner));
                if let Some(id) = deleted {
                    self.previews.retain(|p| p.script_id != id);
                }
                self.sync_catalog(Pending::Edit { owner, saved, run })
            }
            _ => Ok(()),
        }
    }
}
