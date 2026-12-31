//! First-run setup and manual updates for installed plugins.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use lesportal_protocol::github_repository;
use uuid::Uuid;

use super::governance::UpdateDependencies;
use super::upgrade::VerifiedSource;
use super::{Library, LibraryState, public_error};
use crate::catalog::{Catalog, InstalledPackage, StagedPackage};
use crate::official::{
    self, Entry,
    github::{self, Release},
};
use crate::platform_log::record_failure;

pub(crate) enum OfficialCommand {
    FinishSetup(Vec<String>),
    SetSource {
        plugin: String,
        hash: String,
        source: String,
        url: String,
    },
    Refresh,
    Update {
        plugin: String,
        sha256: String,
    },
    UpdateAll,
}

#[derive(Clone, Default)]
pub(crate) struct OfficialState {
    pub available: bool,
    pub onboarding: bool,
    pub entries: Vec<Entry>,
    pub bundled: BTreeSet<String>,
    // Verified content identities only. Never populated from a GitHub Release.
    pub installed: BTreeSet<String>,
    pub updates: BTreeMap<String, Release>,
    pub errors: BTreeMap<String, String>,
    pub download_errors: BTreeMap<String, String>,
    pub has_sources: bool,
    pub checked: bool,
    pub busy: Option<String>,
    // Failures for a specific plugin belong to its row, not to the whole batch.
    pub error: Option<String>,
}

impl OfficialState {
    pub(crate) fn has_update_errors(&self) -> bool {
        !self.errors.is_empty() || !self.download_errors.is_empty()
    }

    pub(crate) fn update_error(&self, id: &str) -> Option<&str> {
        self.errors
            .get(id)
            .or_else(|| self.download_errors.get(id))
            .map(String::as_str)
    }
}

#[derive(Default)]
pub(super) struct Manager {
    known: BTreeMap<String, (String, String)>,
    releases: BTreeMap<String, Check>,
    uninstalled: BTreeSet<String>,
    results: Option<Receiver<Event>>,
}

// A running Host may receive a newer signed index before the inbox ZIP.
// Neither a download nor a matching plugin ID is proof of identity.
pub(super) struct VerifiedContent {
    hash: String,
    plugin: String,
    version: String,
}

impl VerifiedContent {
    pub(super) fn lookup(
        catalog: &Catalog,
        plugin: &str,
        version: &str,
        hash: &str,
    ) -> Option<Self> {
        if catalog.debug_profile {
            return None;
        }
        let entries = official::bundled()
            .inspect_err(|reason| record_failure("official_identity_index", reason))
            .ok()?;
        let entry = entries
            .into_iter()
            .find(|e| e.plugin_id == plugin && e.version == version && e.content_hash == hash)?;
        // A cache write failure cannot invalidate the signature or undo an
        // installation. Startup replays the local index if it is still present.
        if let Err(reason) = catalog.remember_verified_content(&entry) {
            record_failure("official_identity_store", &reason.to_string());
        }
        Some(Self {
            hash: entry.content_hash,
            plugin: entry.plugin_id,
            version: entry.version,
        })
    }
}

impl Manager {
    pub(super) fn remember(&mut self, verified: Option<VerifiedContent>) {
        if let Some(content) = verified {
            self.known
                .insert(content.hash, (content.plugin, content.version));
        }
    }

    pub(super) fn check_import(&mut self, catalog: &Catalog, package: &InstalledPackage) {
        if !self.known.contains_key(&package.content_hash) {
            self.remember(VerifiedContent::lookup(
                &catalog.without_busy_wait(),
                &package.manifest.plugin_id,
                &package.manifest.version,
                &package.content_hash,
            ));
        }
    }

    pub(super) fn forget(&mut self, id: &str) {
        self.releases.remove(id);
        // Reimporting even the very same ZIP starts a different installation.
        if self.results.is_some() {
            self.uninstalled.insert(id.to_owned());
        }
    }
}

// Both checks and downloads are bound to the original installation.
#[derive(PartialEq, Eq)]
struct Target {
    plugin: String,
    hash: String,
    source: String,
    enabled: bool,
    version: String,
    schema: u32,
}

impl Target {
    fn new(p: &InstalledPackage) -> Self {
        Self {
            plugin: p.manifest.plugin_id.clone(),
            hash: p.content_hash.clone(),
            source: p.source.clone(),
            enabled: p.enabled,
            version: p.manifest.version.clone(),
            schema: p.manifest.data_schema_version(),
        }
    }
}

struct Check {
    target: Target,
    repository: String,
    result: Result<Option<Release>, String>,
}

impl Check {
    // Enabling or disabling an unchanged installation does not invalidate
    // version discovery. Download admission also checks the enable choice.
    fn applies_to(&self, package: &InstalledPackage, repository: &str) -> bool {
        self.repository.eq_ignore_ascii_case(repository)
            && self.target.plugin == package.manifest.plugin_id
            && self.target.hash == package.content_hash
            && self.target.source == package.source
            && self.target.version == package.manifest.version
            && package.pending_uninstall.is_none()
    }
}

enum Event {
    Checked(Check),
    Package(Target, Release, Result<Box<StagedPackage>, String>),
    Done,
}

impl LibraryState {
    pub(crate) fn update_override(&self, id: &str) -> Option<&str> {
        self.runtime
            .choices
            .get(&(id.to_owned(), "updateSource".into()))
            .map(String::as_str)
    }

    pub(crate) fn default_update_source<'a>(
        &self,
        package: &'a InstalledPackage,
    ) -> Option<&'a str> {
        package.manifest.update_source().or_else(|| {
            // Also bridge upgrades between two pre-updateSource releases.
            // A plugin ID alone cannot grant the historical default.
            const LEGACY_REPO: &str = "https://github.com/LesilyMaple/LesPortal";
            (self
                .official
                .installed
                .contains(&package.manifest.plugin_id)
                || package.source.eq_ignore_ascii_case(LEGACY_REPO))
            .then_some(LEGACY_REPO)
        })
    }

    fn repository(&self, package: &InstalledPackage) -> Option<String> {
        self.update_override(&package.manifest.plugin_id)
            .or_else(|| self.default_update_source(package))
            .and_then(github_repository)
    }
}

impl UpdateDependencies {
    fn find_update(
        &self,
        releases: &github::Releases,
        target: &Target,
    ) -> Result<Option<Release>, String> {
        let mut incompatible = false;
        for packages in releases.candidates(&target.plugin, &target.version)? {
            let mut matched = None;
            for release in packages {
                let manifest = match release.read_manifest(&target.plugin) {
                    Ok(Some(manifest)) => manifest,
                    Ok(None) => continue,
                    Err(reason) if reason.starts_with("VERSION_INCOMPATIBLE ") => {
                        incompatible = true;
                        continue;
                    }
                    Err(reason) => return Err(reason),
                };
                if matched.is_some() {
                    return Err(format!(
                        "版本 {} 存在内容不同的插件包，请核对更新源。",
                        release.version
                    ));
                }
                matched = Some((release, manifest));
            }
            let Some((release, manifest)) = matched else {
                continue;
            };
            if manifest.can_upgrade_data_from(target.schema) && self.supports(&manifest) {
                return Ok(Some(release));
            }
            incompatible = true;
        }
        if incompatible {
            return Err("有新版本，但没有与当前主程序、插件依赖和数据兼容的版本。".into());
        }
        Ok(None)
    }
}

impl LibraryState {
    pub(super) fn reconcile_official(&mut self, manager: &Manager) {
        self.official.installed = self
            .packages
            .iter()
            .filter(|p| {
                manager
                    .known
                    .get(&p.content_hash)
                    .is_some_and(|(id, version)| {
                        *id == p.manifest.plugin_id && *version == p.manifest.version
                    })
            })
            .map(|p| p.manifest.plugin_id.clone())
            .collect();
        self.official.updates.clear();
        self.official.errors.clear();
        self.official.has_sources = false;
        for p in self
            .packages
            .iter()
            .filter(|p| p.pending_uninstall.is_none())
        {
            let id = &p.manifest.plugin_id;
            let Some(repo) = self.repository(p) else {
                continue;
            };
            self.official.has_sources = true;
            let Some(check) = manager
                .releases
                .get(id)
                .filter(|check| check.applies_to(p, &repo))
            else {
                self.official.checked = false;
                continue;
            };
            match &check.result {
                Ok(Some(release)) => {
                    self.official.updates.insert(id.clone(), release.clone());
                }
                Ok(None) => {}
                Err(reason) => {
                    self.official
                        .errors
                        .insert(id.clone(), public_error("official_plugins", reason));
                }
            }
        }
        self.official
            .download_errors
            .retain(|id, _| self.official.updates.contains_key(id));
    }

    pub(super) fn official_pending(&self, id: &str) -> bool {
        self.upgrade_pending(id)
            || self.pending_disables.contains(id)
            || self.pending_uninstalls.contains_key(id)
    }

    fn update_target(&self, id: &str) -> Result<Target, String> {
        if self.official_pending(id) || !self.official.updates.contains_key(id) {
            return Err("插件状态已变更，请重新检查更新。".into());
        }
        self.packages
            .iter()
            .find(|p| p.manifest.plugin_id == id && p.pending_uninstall.is_none())
            .map(Target::new)
            .ok_or_else(|| "原插件已卸载。".to_owned())
    }
}

impl Library {
    pub(super) fn load_official(&mut self, catalog: &Catalog) {
        self.state.official.available = true;
        let result = official::bundled().and_then(|entries| {
            self.official.known = catalog.remember_official(&entries)?;
            self.state.official.bundled = entries
                .iter()
                .filter(|e| e.compatible())
                .map(|e| e.plugin_id.clone())
                .collect();
            self.state.official.entries = entries;
            catalog.prepare_official(&self.state.official.entries)
        });
        match result {
            Ok(choice) => {
                self.state.official.onboarding = choice;
                // Consume only after the complete installation transaction.
                // The package verifier also calls prepare_official, but must
                // never remove its input distribution.
                catalog.try_retire_bundled(&self.state.official.entries);
            }
            Err(reason) => {
                // A missing or corrupt offline bundle must not hide previously verified identities.
                if let Ok(known) = catalog.remember_official(&[]) {
                    self.official.known = known;
                    self.state.reconcile_official(&self.official);
                }
                self.official_failure("official_bundle", &reason);
            }
        }
    }

    fn finish_setup(&mut self, catalog: &Catalog, ids: Vec<String>) -> Result<(), String> {
        if !self.state.official.onboarding {
            return Err("首次选择已完成，请到插件详情中启用。".into());
        }
        for id in &ids {
            self.ensure_import_ready(catalog, id)?;
            if !self.state.official.installed.contains(id)
                || !self.state.official.bundled.contains(id)
                || self.state.official_pending(id)
                || self.live.contains_key(id)
            {
                return Err("插件状态已改变，请重新选择。".into());
            }
            if let Some(reason) = self.state.dependency_issue(id) {
                return Err(reason);
            }
        }
        catalog.finish_official_setup(&ids)?;
        self.state.official.onboarding = false;
        for pkg in &mut self.state.packages {
            if ids.contains(&pkg.manifest.plugin_id) {
                pkg.enabled = true;
            }
        }
        for id in ids {
            if self.start_on_enable(&id)
                && let Err(error) = self.start(catalog, &id)
            {
                self.official_failure("plugin_enable", &error);
                self.state.issues.insert(id, error);
            }
        }
        Ok(())
    }

    pub(super) fn official_command(
        &mut self,
        catalog: &Catalog,
        command: OfficialCommand,
    ) -> Result<Option<String>, String> {
        // Source changes belong to the open form. Preserve any unrelated batch error.
        if matches!(command, OfficialCommand::SetSource { .. }) {
            return self.request_official(catalog, command).map(|()| None);
        }
        self.state.official.error = None;
        let result = self.request_official(catalog, command);
        if let Err(reason) = &result {
            // The command loop records synchronous failures.
            self.state.official.error = Some(public_error("official_plugins", reason));
        }
        result.map(|()| None)
    }

    fn request_official(
        &mut self,
        catalog: &Catalog,
        command: OfficialCommand,
    ) -> Result<(), String> {
        if catalog.debug_profile || self.state.activity.closing {
            return Err("当前无法检查插件更新。".into());
        }
        if self.official.results.is_some() {
            return Err("正在处理上一次请求，请稍候。".into());
        }
        let mut requests = Vec::new();
        let mut checks = BTreeMap::<String, (String, Vec<Target>)>::new();
        let busy = match command {
            OfficialCommand::FinishSetup(ids) => return self.finish_setup(catalog, ids),
            OfficialCommand::SetSource {
                plugin,
                hash,
                source,
                url,
            } => {
                if self.state.official_pending(&plugin) {
                    return Err("插件正在变更，请稍后重试。".into());
                }
                catalog
                    .set_update_override(&plugin, &hash, &source, &url)
                    .map_err(|e| e.to_string())?;
                self.official.releases.remove(&plugin);
                self.state.official.download_errors.remove(&plugin);
                let key = (plugin, "updateSource".to_owned());
                if url.is_empty() {
                    self.state.runtime.choices.remove(&key);
                } else {
                    self.state.runtime.choices.insert(key, url);
                }
                self.state.official.checked = false;
                self.state.reconcile_official(&self.official);
                return Ok(());
            }
            OfficialCommand::Refresh => {
                for p in self
                    .state
                    .packages
                    .iter()
                    .filter(|p| p.pending_uninstall.is_none())
                {
                    if let Some(repository) = self.state.repository(p) {
                        checks
                            .entry(repository.to_ascii_lowercase())
                            .or_insert_with(|| (repository, Vec::new()))
                            .1
                            .push(Target::new(p));
                    }
                }
                if checks.is_empty() {
                    return Err("请先为插件配置更新源。".into());
                }
                String::new()
            }
            OfficialCommand::Update { plugin, sha256 } => {
                let target = self.state.update_target(&plugin)?;
                let update = &self.state.official.updates[&plugin];
                if update.sha256 != sha256 {
                    return Err("更新包已改变，请重新检查更新。".into());
                }
                requests.push((target, update.clone()));
                plugin
            }
            OfficialCommand::UpdateAll => {
                for (id, update) in &self.state.official.updates {
                    if let Ok(target) = self.state.update_target(id) {
                        requests.push((target, update.clone()));
                    }
                }
                if requests.is_empty() {
                    return Err("没有可提交的插件更新。".into());
                }
                "*".into()
            }
        };

        for (target, _) in &requests {
            self.state.official.download_errors.remove(&target.plugin);
        }
        self.official.uninstalled.clear();
        let (sender, results) = mpsc::sync_channel(1);
        let wake = self.manager_wake.clone();
        let deliver = move |event| {
            if sender.send(event).is_err() {
                return false;
            }
            // Wake only after the bounded channel owns the result. A wake
            // can coalesce with session traffic or a cancelled exit.
            if let Some(wake) = &wake {
                wake();
            }
            true
        };
        let downloads = (!requests.is_empty()).then(|| (catalog.clone(), requests));
        // Resolve required dependencies against a consistent view for this check.
        let snapshot = (!checks.is_empty()).then(|| UpdateDependencies::capture(&self.state));
        thread::Builder::new()
            .name("plugin-updates".into())
            .spawn(move || {
                if let Some(dependencies) = snapshot {
                    for (repository, targets) in checks.into_values() {
                        let releases = github::releases(&repository);
                        for target in targets {
                            let result = releases
                                .as_ref()
                                .map_err(Clone::clone)
                                .and_then(|list| dependencies.find_update(list, &target));
                            let check = Check {
                                target,
                                repository: repository.clone(),
                                result,
                            };
                            if !deliver(Event::Checked(check)) {
                                return;
                            }
                        }
                    }
                }
                if let Some((store, requests)) = downloads {
                    for (target, update) in requests {
                        let staged = store.stage_github(&target.plugin, &update);
                        let result = Event::Package(target, update, staged.map(Box::new));
                        if !deliver(result) {
                            return;
                        }
                    }
                }
                deliver(Event::Done);
            })
            .map_err(|e| format!("无法启动插件更新任务：{e}"))?;
        if busy.is_empty() {
            self.official.releases.clear();
            self.state.official.download_errors.clear();
            self.state.official.checked = false;
            self.state.reconcile_official(&self.official);
        }
        self.official.results = Some(results);
        self.state.official.busy = Some(busy);
        Ok(())
    }

    // Disconnect without waiting for network I/O. Already queued upgrades
    // are owned by UpgradeFlow and follow their own shutdown policy.
    pub(super) fn stop_official_updates(&mut self) {
        self.official.results = None;
        self.state.official.busy = None;
    }

    pub(super) fn poll_official(&mut self) -> bool {
        let Some(results) = &self.official.results else {
            return false;
        };

        match results.try_recv() {
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {
                self.official.results = None;
                self.state.official.busy = None;
                self.official_failure("official_plugins", "插件更新任务中断，请重试。");
            }
            Ok(Event::Checked(check)) => {
                if self.official.uninstalled.contains(&check.target.plugin)
                    || !self.state.packages.iter().any(|p| {
                        p.manifest.plugin_id == check.target.plugin
                            && self
                                .state
                                .repository(p)
                                .is_some_and(|repo| check.applies_to(p, &repo))
                    })
                {
                    return false;
                }
                if let Err(reason) = &check.result {
                    record_failure("plugin_release", reason);
                }
                self.official
                    .releases
                    .insert(check.target.plugin.clone(), check);
                self.state.reconcile_official(&self.official);
            }
            Ok(Event::Done) => {
                if self.state.official.busy.as_deref() == Some("") {
                    self.state.official.checked = true;
                    self.state.reconcile_official(&self.official);
                }
                self.official.results = None;
                self.state.official.busy = None;
            }
            Ok(Event::Package(target, update, staged)) => {
                let id = &target.plugin;
                // Both a staged package and a network failure belong to
                // the exact selection which started this request.
                if self.official.uninstalled.contains(id)
                    || self.state.official.updates.get(id) != Some(&update)
                    || self.state.update_target(id).as_ref() != Ok(&target)
                {
                    return false;
                }
                let result = staged.and_then(|pkg| self.accept_update(id, pkg));
                if let Err(reason) = result {
                    record_failure("plugin_upgrade", &reason);
                    self.state
                        .official
                        .download_errors
                        .insert(id.clone(), public_error("plugin_upgrade", &reason));
                }
            }
        }
        true
    }

    fn accept_update(&mut self, id: &str, staged: Box<StagedPackage>) -> Result<(), String> {
        let installed = self
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == id)
            .ok_or("原插件已卸载。")?;
        let preview = installed.downloaded_upgrade(&staged)?;
        self.queue_verified_upgrade(
            preview,
            VerifiedSource::Downloaded(staged),
            Uuid::new_v4().to_string(),
        );
        Ok(())
    }

    fn official_failure(&mut self, step: &'static str, reason: &str) {
        record_failure(step, reason);
        self.state.official.error = Some(public_error(step, reason));
    }
}
