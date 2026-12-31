//! A single Library-owned state machine. Workers receive a stable projection
//! and never hold a connection to the live catalog while waiting for the cloud.
mod import;
use super::{
    Action, Config, Credentials, Items, Provider, Result, View, collect,
    exchange::{History, Plan, Space},
    local,
    schedule::Schedule,
    worker::{Event, Job, Output, Worker},
};
use crate::catalog::Catalog;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::TryRecvError,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const AGAIN: &str = "设置或内容已改变，请重新预览。";
const DISCONNECTED: &str = "请先连接并解锁同步空间。";
const STATE: &str = "[pause]无法确认本机资料库身份，请检查目录权限。";

#[derive(Serialize, Deserialize)]
struct Saved {
    scope: Config,
    binding: PathBuf,
    space: Option<Space>,
    history: Option<(String, History)>,
    last_sync: Option<u64>,
}

#[derive(Default)]
pub(crate) struct Manager {
    pub view: View,
    pub imported: bool,
    dir: Option<PathBuf>,
    history: Option<(String, History)>,
    login: Option<Credentials>,
    space: Option<Space>,
    plan: Option<Plan>,
    // Only a confirmed policy may authorize saving account or decryption material.
    confirmed: Option<Config>,
    restore: Option<(Items, Items)>,
    previous_rows: Vec<super::Row>,
    schedule: Schedule,
    worker: Option<Worker>,
}

fn capture(catalog: &Catalog) -> Result<Items> {
    collect(catalog.cloud_items()?)
}

impl Manager {
    pub fn init(&mut self, root: &Path) {
        if let Err(error) = self.load(root) {
            self.fail(&error);
        }
    }

    fn load(&mut self, root: &Path) -> Result<()> {
        let path = local::location(root)?;
        self.dir = Some(path.clone());
        self.view.has_checkpoint = path.join("before-import.bin").is_file();
        if let Some(saved) = local::load::<Saved>(&path)? {
            if saved.binding != path {
                return Err(STATE.into());
            }
            self.history = saved.history;
            self.view.config = saved.scope;
            self.view.last_sync = saved.last_sync;
            if let Some(space) = saved.space {
                space.config.validate()?;
                self.confirmed = Some(space.config.redacted());
                self.attach(space);
                self.view.status = if self.view.paused {
                    "同步已暂停，请重新预览。"
                } else {
                    "已加载本机保存的同步设置。"
                }
                .into();
            }
        }
        Ok(())
    }

    fn persist(&self) -> Result<()> {
        let Some(space) = self.space.as_ref().filter(|s| s.enabled) else {
            return Ok(());
        };
        let dir = self.dir.as_ref().ok_or(STATE)?;
        let Some(mut policy) = self.confirmed.clone() else {
            return Ok(());
        };
        let remembered = if policy.remember {
            let mut approved = space.clone();
            policy.credentials = space.config.credentials.clone();
            approved.config = policy.clone();
            Some(approved)
        } else {
            None
        };
        policy.credentials = Credentials::default();
        let saved = Saved {
            scope: policy.clone(),
            binding: dir.clone(),
            space: remembered,
            history: (!policy.remember).then(|| (space.vault.clone(), space.history.clone())),
            last_sync: self.view.last_sync,
        };
        local::save(dir, "connection.bin", &saved)
    }

    fn attach(&mut self, space: Space) {
        self.view.config = space.config.redacted();
        self.view.connected = true;
        self.view.enabled = space.enabled;
        self.view.paused = space.paused;
        self.view.authorized = false;
        self.login = None;
        self.space = Some(space);
    }

    fn active(&self) -> bool {
        self.view.enabled
            && !self.view.busy
            && !self.view.paused
            && !self.view.preview
            && !self.view.restoring
            && self.view.recovery.is_empty()
    }

    pub fn wait(&self, limit: Duration) -> Duration {
        if self.active() {
            self.schedule.wait(&self.view.config, limit)
        } else {
            limit
        }
    }

    pub fn edited(&mut self) {
        if self.worker.as_ref().is_some_and(|w| w.transferring) {
            self.worker = None;
            self.view.busy = false;
            self.view.status =
                "本机设置有变化，已停止后续传输。请重新预览或等待下一轮同步。".into();
        }
        if self.view.enabled {
            self.schedule.edited(&self.view.config);
        }
    }

    pub fn revoke(&mut self, plugin: &str) {
        if let Some((_, history)) = &mut self.history {
            history.revoke(plugin);
        }
        if let Some(space) = &mut self.space {
            space.history.revoke(plugin);
            if self.view.preview {
                self.plan = None;
                self.view.preview = false;
            }
            if let Err(error) = self.persist() {
                self.fail(&error);
            }
        } else if self.history.is_some()
            && let Some(dir) = &self.dir
        {
            let mut scope = self.view.config.clone();
            scope.credentials = Credentials::default();
            let saved = Saved {
                binding: dir.clone(),
                space: None,
                history: self.history.clone(),
                last_sync: self.view.last_sync,
                scope,
            };
            if let Err(error) = local::save(dir, "connection.bin", &saved) {
                self.fail(&error);
            }
        }
    }

    fn start(&mut self, job: Job) -> Result<()> {
        self.worker = Some(job.start()?);
        self.view.busy = true;
        self.view.error = false;
        self.view.status = "正在处理，请稍候。".into();
        Ok(())
    }

    fn pause(&mut self) -> Result<()> {
        self.worker = None;
        self.view.busy = false;
        self.view.paused = true;
        self.view.preview = false;
        self.plan = None;
        if let Some(space) = &mut self.space {
            space.paused = true;
        }
        self.view.status = "已暂停。正在传输的请求可能已到达云端，恢复前会重新预览。".into();
        self.persist()
    }

    fn sync(&mut self, catalog: &Catalog, auto: bool) -> Result<()> {
        if !self.active() {
            return Err("请先确认同步范围并恢复同步。".into());
        }
        let space = self.space.clone().ok_or(DISCONNECTED)?;
        self.schedule.started();
        self.start(Job::Sync(space, capture(catalog)?, auto))
    }

    fn preview(
        &mut self,
        catalog: &Catalog,
        mut config: Config,
        password: String,
        create: bool,
    ) -> Result<()> {
        config.validate()?;
        if self.dir.is_none() {
            return Err(STATE.into());
        }
        let items = capture(catalog)?;
        if let Some(space) = &self.space {
            if create || config.credentials != space.config.redacted().credentials {
                return Err("更换连接前请先断开当前空间。".into());
            }
            config.credentials = space.config.credentials.clone();
            self.pause()?;
            let mut candidate = self.space.clone().ok_or(DISCONNECTED)?;
            candidate.config = config;
            return self.start(Job::Preview(candidate, items));
        }
        if config.credentials.provider == Provider::OneDrive {
            let auth = self.login.clone().ok_or("请先完成 OneDrive 授权。")?;
            if config.credentials.account != auth.account {
                return Err("应用标识已改变，请重新授权。".into());
            }
            config.credentials = auth;
        }
        self.start(Job::Connect(
            config,
            password,
            create,
            items,
            self.history.clone(),
        ))
    }

    pub fn command(&mut self, catalog: &Catalog, action: Action) -> Result<()> {
        if matches!(action, Action::DismissRecovery) {
            self.view.recovery = String::new();
            return Ok(());
        }
        if !self.view.recovery.is_empty() {
            return Err("请先保存恢复密钥。".into());
        }
        if matches!(action, Action::Disconnect) {
            if self.view.restoring {
                self.close_restore();
                self.view.status = "已取消恢复。".into();
                return Ok(());
            }
            self.worker = None;
            self.view.busy = false;
            self.view.paused = true;
            if let Some(dir) = &self.dir {
                local::clear(dir)?;
            }
            let dir = self.dir.take();
            *self = Self {
                dir,
                ..Default::default()
            };
            self.view.status = "已断开并清除本机连接。云端内容保留。".into();
            return Ok(());
        }
        if matches!(action, Action::Pause) {
            return self.pause();
        }
        if self.view.busy {
            return Err("已有任务在进行，请稍候。".into());
        }
        if self.view.restoring && !matches!(action, Action::Restore(_)) {
            return Err(AGAIN.into());
        }
        match action {
            Action::Authorize(id) if self.space.is_none() => self.start(Job::Login(id)),
            Action::Preview(config, password) => self.preview(catalog, *config, password, false),
            Action::Create(config, password) => self.preview(catalog, *config, password, true),
            Action::Apply(config, choices) => {
                let current = capture(catalog)?;
                if !self.view.preview
                    || *config != self.view.config
                    || self.plan.as_ref().is_none_or(|p| p.local != current)
                {
                    return Err(AGAIN.into());
                }
                let space = self.space.clone().ok_or(DISCONNECTED)?;
                let plan = self.plan.take().ok_or(AGAIN)?;
                self.view.preview = false;
                self.start(Job::Confirm(space, plan, choices))
            }
            Action::Sync => self.sync(catalog, false),
            Action::Resume => self.preview(catalog, self.view.config.clone(), String::new(), false),
            Action::Backup(config, password, path) => {
                self.start(Job::Backup(*config, password, path, capture(catalog)?))
            }
            Action::ReadBackup(password, path) if self.space.is_none() => {
                self.start(Job::Inspect(password, path, capture(catalog)?))
            }
            Action::ReadCheckpoint => {
                let items = local::checkpoint(self.dir.as_ref().ok_or(STATE)?)?;
                let before = capture(catalog)?;
                self.pause()?;
                self.inspect(catalog, items, before);
                self.view.status = "请勾选要还原的设置。恢复不会删除导入后新增的条目。".into();
                Ok(())
            }
            Action::History(key) => {
                if !self
                    .view
                    .rows
                    .iter()
                    .any(|r| r.key == key && r.has_history && !r.blocked && r.selected)
                {
                    return Err(AGAIN.into());
                }
                self.pause()?;
                self.start(Job::Versions(
                    self.space.clone().ok_or(DISCONNECTED)?,
                    key,
                    capture(catalog)?,
                ))
            }
            Action::Restore(keys) => self.restore_selected(catalog, keys),
            _ => Err(AGAIN.into()),
        }
    }

    fn fail(&mut self, error: &str) {
        self.view.error = true;
        if error.starts_with("[auth]") || error.starts_with("[pause]") {
            if self.pause().is_err() {
                self.view.status = "同步已暂停，本机状态无法保存，重启前请核对目录权限。".into();
                return;
            }
        } else {
            self.schedule.failed(error);
        }
        self.view.status = error
            .strip_prefix('[')
            .and_then(|e| e.split_once(']'))
            .map_or(error, |(_, msg)| msg)
            .trim()
            .to_owned();
    }

    pub fn poll(&mut self, catalog: &Catalog) -> bool {
        if let Some(worker) = &self.worker {
            match worker.events.try_recv() {
                Ok(Event::Prompt(s)) => {
                    if s.starts_with("LP1-") {
                        self.view.recovery = s;
                    } else {
                        self.view.status = s;
                    }
                    return true;
                }
                Ok(Event::Complete(result)) => {
                    self.worker = None;
                    self.view.busy = false;
                    if let Err(error) = result.and_then(|value| self.finish(catalog, value)) {
                        self.fail(&error)
                    }
                    return true;
                }
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => {
                    self.worker = None;
                    self.view.busy = false;
                    self.fail("[pause]同步任务意外退出，请重新预览。");
                    return true;
                }
            }
        }
        if self.imported {
            return true;
        }
        if self.wait(Duration::from_secs(15)).is_zero() {
            if let Err(e) = self.sync(catalog, true) {
                self.fail(&e);
            }
            return true;
        }
        false
    }

    fn finish(&mut self, catalog: &Catalog, value: Output) -> Result<()> {
        match value {
            Output::Deferred(reason) => {
                self.schedule.deferred();
                self.view.status = reason.into();
            }
            Output::Login(credentials) => {
                self.view.authorized = true;
                self.view.config.credentials = Credentials {
                    provider: Provider::OneDrive,
                    account: credentials.account.clone(),
                    ..Default::default()
                };
                self.login = Some(credentials);
                self.view.status = "已获得授权，请连接或新建空间。".into();
            }
            Output::Backup(recovery, n) => {
                self.view.recovery = recovery;
                self.view.status = format!("已加密备份 {n} 项，请将恢复密钥单独保存。");
            }
            Output::Inspect(items, before) => self.inspect(catalog, items, before),
            Output::Versions(space, versions, before) => {
                self.attach(space);
                self.persist()?;
                self.inspect_versions(catalog, versions, before);
            }
            Output::Preview(space, mut plan, recovery) => {
                self.view.recovery = recovery;
                for row in &mut plan.rows {
                    if let Some(item) = plan.incoming.get(&row.key)
                        && let Err(e) = catalog.check_cloud_item(item)
                    {
                        row.blocked = true;
                        row.selected = false;
                        row.status = e;
                    }
                }
                self.view.rows = plan.rows.clone();
                self.view.status = "请核对方向、范围和冲突，确认后才会传输修改。".into();
                self.view.preview = true;
                self.plan = Some(plan);
                self.attach(space);
            }
            Output::Transfer(mut space, mut transfer) => {
                self.history = None;
                let (applied, skipped) = self.import(
                    catalog,
                    &transfer.before,
                    &transfer.downloads,
                    &mut transfer.rows,
                    Some(&mut space),
                )?;
                self.schedule
                    .done(&space.config, applied + transfer.uploaded > 0);
                self.view.last_sync = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .ok()
                    .map(|s| s.as_secs());
                self.view.rows = transfer.rows;
                self.view.preview = false;
                self.view.status = format!(
                    "已上传 {} 项，应用 {applied} 项，待处理 {skipped} 项。",
                    transfer.uploaded
                );
                self.confirmed = Some(space.config.redacted());
                self.attach(space);
                self.persist()?;
            }
        }
        Ok(())
    }
}
