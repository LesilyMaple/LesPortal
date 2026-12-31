//! Stable Host updates have their own consent, signing context and queue.
//! The plugin inbox never handles a Host package.
mod apply;
mod backup;
mod index;
use crate::{
    installation::{self, Installation},
    official, platform_log,
};
use index::Release;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        LazyLock, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(crate) use apply::{command, finish, guard_profile, health, interrupted};
pub(crate) use backup::bind_profile;
pub(crate) const WORK: &str = "App/Runtime/host-update";
pub(crate) const PROFILE_PENDING: &str = "host-update.pending";
const PLATFORM: &str = "Data/Platform";
#[derive(Clone, Default)]
pub(crate) struct Status {
    pub enabled: bool,
    pub automatic: bool,
    pub first_notice: bool,
    pub latest: Option<String>,
    pub notes: String,
    pub size: u64,
    pub last_check: Option<u64>,
    pub busy: bool,
    pub downloading: bool,
    pub received: u64,
    pub ready: bool,
    pub rollback: Option<String>,
    pub message: Option<String>,
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Preferences {
    automatic: bool,
    last_check: Option<u64>,
}

#[derive(Default)]
struct Model {
    view: Status,
    notify: Option<async_channel::Sender<()>>,
    release: Option<Release>,
    restart: Option<bool>,
}
impl Model {
    fn signal(&self) {
        if let Some(tx) = &self.notify {
            let _ = tx.try_send(());
        }
    }
    fn offer(&mut self, release: Release, ready: bool) {
        self.view.latest = Some(release.version.clone());
        self.view.notes = release.notes.clone();
        self.view.size = release.asset.size;
        self.view.ready = ready;
        self.release = Some(release);
    }
    fn failure(&mut self, step: &'static str, error: String) {
        platform_log::record_failure(step, &error);
        self.view.error = Some(error);
        self.signal();
    }
    fn save(&self) -> io::Result<()> {
        let path = installation::current()?
            .profile
            .join("Data/Platform/host-update-preferences.json");
        write_json(
            &path,
            &Preferences {
                automatic: self.view.automatic,
                last_check: self.view.last_check,
            },
        )
    }
}
static MODEL: LazyLock<Mutex<Model>> = LazyLock::new(Default::default);
static CANCELED: AtomicBool = AtomicBool::new(false);
static STOPPING: AtomicBool = AtomicBool::new(false);
pub(crate) fn stop() {
    // Serialize with the preferences writer before a profile copy begins.
    let _state = model();
    STOPPING.store(true, Ordering::Release);
    cancel();
}
fn model() -> MutexGuard<'static, Model> {
    MODEL.lock().unwrap_or_else(|e| e.into_inner())
}
pub(crate) fn status() -> Status {
    model().view.clone()
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn storage(app: &Installation) -> PathBuf {
    app.directory.join(WORK)
}
fn supported() -> bool {
    cfg!(feature = "public-release")
        && std::env::current_exe().ok().is_some_and(|p| {
            p.file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(backup::EXE))
        })
}
fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(
        path.parent()
            .ok_or_else(|| io::Error::other("更新目录无效"))?,
    )?;
    serde_json::to_writer(&mut temp, value)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

pub(crate) fn start() -> async_channel::Receiver<()> {
    let (tx, rx) = async_channel::bounded(1);
    let mut state = model();
    state.notify = Some(tx);
    let Ok(app) = installation::current() else {
        return rx;
    };
    if !supported() {
        return rx;
    }
    let root = storage(app);
    let pins = match apply::pin_work(&app.directory, true) {
        Ok(pins) => pins,
        Err(e) => {
            state.failure("host_update_dir", format!("无法访问主程序更新目录：{e}"));
            return rx;
        }
    };
    state.view.enabled = true;
    match fs::read(
        app.profile
            .join("Data/Platform/host-update-preferences.json"),
    ) {
        Ok(data) => match serde_json::from_slice::<Preferences>(&data) {
            Ok(p) => {
                state.view.automatic = p.automatic;
                state.view.last_check = p.last_check;
            }
            Err(_) => state.failure(
                "host_update_preferences",
                "无法读取更新偏好，已暂停自动检查。请重新设置。".into(),
            ),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            state.view.automatic = true;
            state.view.first_notice = true;
        }
        Err(e) => state.failure("host_update_preferences", format!("无法读取更新偏好：{e}")),
    }
    state.view.rollback = apply::previous(app);
    if let Some(reason) = apply::last_error(app) {
        state.failure("host_update_recovery", reason);
    }
    let ready = root.join("ready");
    let launch = thread::Builder::new()
        .name("host-update-check".into())
        .spawn(move || {
            let _pins = pins;
            apply::cleanup_helper(&root);
            if let Ok(_guard) = crate::catalog::profile_directory(&ready)
                && let Ok(release) = Release::local(&ready)
                && release.newer()
                && release.verify(&ready.join(&release.asset.filename)).is_ok()
            {
                let mut state = model();
                if !state.view.busy && state.release.is_none() {
                    state.offer(release, true);
                    state.signal();
                }
            }
            loop {
                auto_check();
                thread::sleep(Duration::from_secs(60));
            }
        });
    if let Err(e) = launch {
        state.failure("host_update_worker", e.to_string());
    }
    rx
}

fn auto_check() {
    let due = {
        let m = model();
        let s = &m.view;
        s.enabled
            && s.automatic
            && !s.first_notice
            && !s.busy
            && !s.ready
            && m.restart.is_none()
            && s.last_check
                .is_none_or(|last| now().saturating_sub(last) >= 86400)
    };
    if due {
        run(Job::Check(true));
    }
}
pub(crate) fn set_automatic(value: bool) {
    let mut m = model();
    if !m.view.enabled {
        return;
    }
    let old = m.view.automatic;
    m.view.automatic = value;
    if let Err(e) = m.save() {
        m.view.automatic = old;
        m.failure("host_update_preferences", format!("无法保存更新设置：{e}"));
        return;
    }
    m.view.first_notice = false;
    m.signal();
    drop(m);
    auto_check();
}
pub(crate) fn acknowledge() {
    let automatic = status().automatic;
    set_automatic(automatic)
}
pub(crate) fn check() {
    run(Job::Check(false))
}
pub(crate) fn download() {
    run(Job::Download)
}
pub(crate) fn import(path: PathBuf) {
    run(Job::Import(path))
}
pub(crate) fn cancel() {
    CANCELED.store(true, Ordering::Release)
}
pub(crate) fn cancel_restart() {
    model().restart = None;
}
pub(crate) fn request_restart(rollback: bool) -> Result<(), String> {
    let mut m = model();
    let s = &m.view;
    if !s.enabled
        || s.busy
        || m.restart.is_some()
        || (if rollback {
            s.rollback.is_none()
        } else {
            !s.ready
        })
    {
        return Err("当前没有可应用的更新或恢复点。".into());
    }
    let app = installation::current().map_err(|e| e.to_string())?;
    apply::preflight(app)
        .inspect_err(|e| platform_log::record_failure("host_update_preflight", e))?;
    m.restart = Some(rollback);
    Ok(())
}

enum Job {
    Check(bool),
    Download,
    Import(PathBuf),
}
fn run(job: Job) {
    let mut m = model();
    if !m.view.enabled || m.view.busy || m.restart.is_some() || STOPPING.load(Ordering::Acquire) {
        return;
    }
    if matches!(job, Job::Check(true)) && (!m.view.automatic || m.view.first_notice) {
        return;
    }
    m.view.busy = true;
    m.view.message = None;
    m.view.error = None;
    m.view.received = 0;
    m.view.downloading = !matches!(job, Job::Check(_));
    CANCELED.store(false, Ordering::Release);
    m.signal();
    let spawn = thread::Builder::new()
        .name("host-update-download".into())
        .spawn(move || {
            let result = execute(&job);
            let mut m = model();
            if STOPPING.load(Ordering::Acquire) {
                return;
            }
            m.view.busy = false;
            m.view.downloading = false;
            if matches!(job, Job::Check(_)) {
                m.view.last_check = Some(now());
                if !m.view.first_notice
                    && let Err(e) = m.save()
                {
                    m.failure("host_update_preferences", e.to_string());
                }
            }
            if let Some(release) = &m.release {
                let size = release.asset.size;
                m.view.size = size;
            }
            match result {
                Ok(Some(release)) => {
                    let ready = !matches!(job, Job::Check(_))
                        || (m.view.ready
                            && m.release
                                .as_ref()
                                .is_some_and(|r| r.envelope == release.envelope));
                    m.offer(release, ready);
                }
                Ok(None) => {
                    if !m.view.ready {
                        m.view.latest = None;
                        m.release = None;
                    }
                    if !matches!(job, Job::Check(true)) && m.view.message.is_none() {
                        m.view.message = Some("已是最新稳定版。".into());
                    }
                }
                Err(_)
                    if matches!(job, Job::Download | Job::Import(_))
                        && CANCELED.load(Ordering::Acquire) =>
                {
                    m.view.message = Some("已取消下载。".into())
                }
                Err(e) => m.failure("host_update_download", e),
            }
            m.signal();
        });
    if let Err(e) = spawn {
        m.view.busy = false;
        m.view.downloading = false;
        m.failure("host_update_worker", e.to_string());
    }
}

fn execute(job: &Job) -> Result<Option<Release>, String> {
    let app = installation::current().map_err(|e| e.to_string())?;
    let release = match job {
        Job::Check(automatic) => {
            let release = Release::online()?;
            if release.is_none() && !automatic {
                model().view.message = Some("尚未发布主程序更新目录。".into());
            }
            return Ok(release.filter(Release::newer));
        }
        Job::Download => model().release.clone().ok_or("请先检查更新。")?,
        Job::Import(path) => {
            let release = Release::local(path.parent().ok_or("请选择主程序更新包。")?)?;
            if path.file_name() != Some(release.asset.filename.as_ref()) {
                return Err("更新包名称或发行类型不匹配。".into());
            }
            release
        }
    };
    if !release.newer() {
        return Err("请选择比当前主程序更新的版本。".into());
    }
    let root = storage(app);
    let _pins = apply::pin_work(&app.directory, false).map_err(|e| e.to_string())?;
    let staging = tempfile::tempdir_in(&root).map_err(|e| e.to_string())?;
    let dest = staging.path().join(&release.asset.filename);
    let mut file = fs::File::create_new(&dest).map_err(|e| e.to_string())?;
    let mut received = 0;
    model().view.size = release.asset.size;
    let mut consume = |data: &[u8]| -> io::Result<()> {
        if CANCELED.load(Ordering::Acquire) {
            return Err(io::Error::other("已取消下载"));
        }
        received += data.len() as u64;
        if received > release.asset.size {
            return Err(io::Error::other("更新包超出声明大小"));
        }
        file.write_all(data)?;
        let mut m = model();
        if received.saturating_sub(m.view.received) >= 131072 || received == release.asset.size {
            m.view.received = received;
            m.signal();
        }
        Ok(())
    };
    match job {
        Job::Import(path) => {
            let mut input = crate::catalog::update_file(path).map_err(|e| e.to_string())?;
            let mut buf = [0u8; 65536];
            loop {
                let n = input.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                consume(&buf[..n]).map_err(|e| e.to_string())?;
            }
        }
        _ => official::download::stream(&release.url(), &mut consume)
            .map_err(|e| e.replace("离线插件", "离线更新包"))?,
    }
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);
    release.verify(&dest)?;
    if CANCELED.load(Ordering::Acquire) {
        return Err("已取消下载。".into());
    }
    fs::write(staging.path().join(index::NAME), &release.envelope).map_err(|e| e.to_string())?;
    let ready = root.join("ready");
    if ready.exists() {
        let old = tempfile::tempdir_in(&root).map_err(|e| e.to_string())?;
        fs::rename(&ready, old.path().join("previous")).map_err(|e| e.to_string())?;
        if let Err(e) = fs::rename(staging.path(), &ready) {
            let _ = fs::rename(old.path().join("previous"), &ready);
            return Err(e.to_string());
        }
    } else {
        fs::rename(staging.path(), ready).map_err(|e| e.to_string())?;
    }
    Ok(Some(release))
}
