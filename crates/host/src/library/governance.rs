use super::{Command, Library, LibraryState};
use crate::catalog::Catalog;
use lesportal_protocol::{AI_CAPABILITY, Dependency, FEATURES, HOST_API, Manifest};
use lesportal_translation_preferences::{ReadingPalette, Source, Sources};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub(crate) enum TranslationReadingChange {
    Palette(ReadingPalette),
    Focus(bool),
}

pub(crate) enum GovernanceCommand {
    Enable {
        plugin: String,
        hash: String,
        source: String,
    },
    SaveSetting {
        plugin: String,
        hash: String,
        source: String,
        key: String,
        value: serde_json::Value,
    },
    SaveTranslationSource {
        hash: String,
        source: String,
        provider: Source,
        enabled: bool,
    },
    SaveTranslationReading {
        hash: String,
        source: String,
        change: TranslationReadingChange,
    },
    SaveRecordingTool {
        hash: String,
        source: String,
        tool: lesportal_recording_tool::Ffmpeg,
    },
}

const AI_VERSION: &str = "1.0.0";

pub(super) fn accepts_ai(dep: &Dependency) -> bool {
    dep.kind == "capability"
        && dep.target_id == AI_CAPABILITY
        && dep.accepts(AI_VERSION)
        && dep
            .required_features
            .iter()
            .all(|f| matches!(f.as_str(), "text" | "stream"))
}

type Node = (String, String);
struct DependencyIndex {
    // The content hash covers every manifest field used by the solver.
    packages: Vec<(String, String, bool)>,
    ai_ready: bool,
    available: Arc<BTreeSet<Node>>,
    blocked_plugins: Arc<BTreeSet<String>>,
}

impl DependencyIndex {
    fn matches(&self, state: &LibraryState) -> bool {
        self.ai_ready == state.ai_ready()
            && self.packages.len() == state.packages.len()
            && self
                .packages
                .iter()
                .zip(&state.packages)
                .all(|((id, hash, discoverable), p)| {
                    id == &p.manifest.plugin_id
                        && hash == &p.content_hash
                        && *discoverable == state.package_discoverable(p)
                })
    }
}

#[derive(Default)]
pub(super) struct DependencyCache(Mutex<Option<Arc<DependencyIndex>>>);

impl Clone for DependencyCache {
    fn clone(&self) -> Self {
        // Frozen UI snapshots retain their own index when the manager's state changes.
        Self(Mutex::new(self.0.lock().unwrap().clone()))
    }
}

struct Resolved<'a> {
    state: &'a LibraryState,
    available: Arc<BTreeSet<Node>>,
    blocked_plugins: Arc<BTreeSet<String>>,
}

impl<'a> Resolved<'a> {
    fn new(state: &'a LibraryState) -> Self {
        let mut cached = state.dependencies.0.lock().unwrap();
        if let Some(index) = cached.as_ref().filter(|index| index.matches(state)) {
            return Self {
                state,
                available: index.available.clone(),
                blocked_plugins: index.blocked_plugins.clone(),
            };
        }
        let mut result = Self {
            state,
            available: Arc::new(BTreeSet::new()),
            blocked_plugins: Arc::default(),
        };
        // Only a finite chain rooted in verified local functions can satisfy a required dependency.
        // Cyclic declarations without an independently usable provider never enter the fixed point.
        loop {
            let before = result.available.len();
            for package in &state.packages {
                let m = &package.manifest;
                if !state.package_discoverable(package) || m.platform_issue().is_some() {
                    continue;
                }
                for action in &m.actions {
                    let key = (m.plugin_id.clone(), action.action_id.clone());
                    if !result.available.contains(&key)
                        && m.dependencies
                            .iter()
                            .filter(|d| affects(d, Some(&action.action_id)))
                            .all(|d| result.satisfied(d))
                    {
                        Arc::make_mut(&mut result.available).insert(key);
                    }
                }
            }
            if before == result.available.len() {
                break;
            }
        }
        result.blocked_plugins = Arc::new(
            state
                .packages
                .iter()
                .filter_map(|package| {
                    let manifest = &package.manifest;
                    let blocked = manifest.platform_issue().is_some()
                        || manifest
                            .dependencies
                            .iter()
                            .any(|d| affects(d, None) && !result.satisfied(d));
                    blocked.then(|| manifest.plugin_id.clone())
                })
                .collect(),
        );
        *cached = Some(Arc::new(DependencyIndex {
            ai_ready: state.ai_ready(),
            packages: state
                .packages
                .iter()
                .map(|p| {
                    (
                        p.manifest.plugin_id.clone(),
                        p.content_hash.clone(),
                        state.package_discoverable(p),
                    )
                })
                .collect(),
            available: result.available.clone(),
            blocked_plugins: result.blocked_plugins.clone(),
        }));
        result
    }
    fn candidates(&self, dep: &Dependency) -> Vec<Node> {
        provider_nodes(dep, self.state.packages.iter().map(|p| &p.manifest))
    }

    fn satisfied(&self, d: &Dependency) -> bool {
        dependency_satisfied(
            d,
            || self.state.ai_ready(),
            &self.available,
            self.state.packages.iter().map(|p| &p.manifest),
        )
    }

    fn reason(&self, owner: &str, action: Option<&str>, d: &Dependency) -> String {
        let candidates = self.candidates(d);
        let mut stack = candidates.clone();
        let mut visited = BTreeSet::new();
        let mut circular = false;
        while let Some((p, a)) = stack.pop() {
            if p == owner && action.is_none_or(|expected| expected == a) {
                circular = true;
                break;
            }
            if !visited.insert((p.clone(), a.clone())) {
                continue;
            }
            if let Some(pkg) = self
                .state
                .packages
                .iter()
                .find(|pkg| pkg.manifest.plugin_id == p)
            {
                for link in pkg
                    .manifest
                    .dependencies
                    .iter()
                    .filter(|link| affects(link, Some(&a)) && !self.satisfied(link))
                {
                    stack.extend(self.candidates(link));
                }
            }
        }
        let reason = if circular {
            "依赖循环"
        } else if d.kind == "hostApi" {
            "当前平台版本或特性不满足"
        } else if d.kind == "capability" && d.target_id == lesportal_protocol::AI_CAPABILITY {
            if accepts_ai(d) {
                "请在「平台设置 → AI 服务」启用服务并设置默认连接、模型和密钥"
            } else {
                "当前平台 AI 版本或特性不满足"
            }
        } else if candidates.is_empty() {
            "没有兼容提供者，可导入本地依赖包"
        } else {
            "候选尚未启用、已停止或其前置依赖未就绪"
        };
        let ids = candidates
            .into_iter()
            .map(|(p, a)| format!("{p}/{a}"))
            .collect::<Vec<_>>()
            .join("、");
        format!(
            "{}（{}，{} ≤ 版本 < {}）· {reason}{}",
            d.dependency_id,
            d.target_id,
            d.version_range.min_inclusive,
            d.version_range.max_exclusive,
            if ids.is_empty() {
                String::new()
            } else {
                format!(" · {ids}")
            }
        )
    }
}

fn provider_nodes<'a>(
    dep: &Dependency,
    manifests: impl Iterator<Item = &'a Manifest>,
) -> Vec<Node> {
    let mut out = Vec::new();
    if dep.kind == "capability" && dep.target_id == AI_CAPABILITY {
        // Only the platform can satisfy this dependency. Never expose a plugin action.
        return out;
    }
    for m in manifests {
        if dep.kind == "publicAction" {
            if let Some((owner, id)) = dep.target_id.split_once('/')
                && owner == m.plugin_id
                && m.actions.iter().any(|a| {
                    a.action_id == id
                        && a.visibility == "public"
                        && dep.accepts(&a.contract_version)
                })
                && dep.required_features.iter().all(|f| {
                    FEATURES.contains(&f.as_str())
                        && (m.required_features.contains(f) || m.optional_features.contains(f))
                })
            {
                out.push((owner.into(), id.into()));
            }
        } else if dep.kind == "capability" {
            for cap in &m.capabilities {
                if cap.capability_id == dep.target_id
                    && dep.accepts(&cap.version)
                    && dep
                        .required_features
                        .iter()
                        .all(|f| cap.features.contains(f))
                {
                    out.push((m.plugin_id.clone(), cap.action_id.clone()));
                }
            }
        }
    }
    out
}

fn dependency_satisfied<'a>(
    d: &Dependency,
    ai_ready: impl FnOnce() -> bool,
    available: &BTreeSet<Node>,
    manifests: impl Iterator<Item = &'a Manifest>,
) -> bool {
    if d.kind == "hostApi" {
        return d.target_id == "host"
            && d.accepts(HOST_API)
            && d.required_features
                .iter()
                .all(|f| FEATURES.contains(&f.as_str()));
    }
    if d.kind == "capability" && d.target_id == AI_CAPABILITY {
        return ai_ready() && accepts_ai(d);
    }
    provider_nodes(d, manifests)
        .iter()
        .any(|node| available.contains(node))
}

// The network worker only needs the provider contracts and their availability.
// Keep user settings, task results, grants and sessions out of this snapshot.
pub(super) struct UpdateDependencies {
    manifests: Vec<Manifest>,
    available: Arc<BTreeSet<Node>>,
    ai_ready: bool,
}

impl UpdateDependencies {
    pub(super) fn capture(state: &LibraryState) -> Self {
        Self {
            manifests: state.packages.iter().map(|p| p.manifest.clone()).collect(),
            available: state.published_actions(),
            ai_ready: state.ai_ready(),
        }
    }

    pub(super) fn supports(&self, candidate: &Manifest) -> bool {
        candidate.platform_issue().is_none()
            && candidate
                .dependencies
                .iter()
                .filter(|d| affects(d, None))
                .all(|d| {
                    dependency_satisfied(
                        d,
                        || self.ai_ready,
                        &self.available,
                        self.manifests.iter(),
                    )
                })
    }
}

fn affects(d: &Dependency, action: Option<&str>) -> bool {
    (d.required && d.affected_action_ids.is_empty())
        || action.is_some_and(|a| d.affected_action_ids.iter().any(|id| id == a))
}
#[derive(Clone)]
pub(crate) enum ImportIssue {
    Preferences,
    Enable,
    Refresh,
    Failed(String),
}

#[derive(Clone)]
pub(crate) struct ImportNotice {
    hash: String,
    source: String,
    pub issue: ImportIssue,
}

impl LibraryState {
    pub(super) fn reconcile_imports(&mut self, refresh: Option<&BTreeSet<String>>) {
        self.import_issues.retain(|id, notice| {
            let Some(package) = self.packages.iter().find(|p| {
                p.manifest.plugin_id == *id
                    && p.content_hash == notice.hash
                    && p.source == notice.source
            }) else {
                return false;
            };
            if matches!(notice.issue, ImportIssue::Refresh) {
                return refresh.is_none();
            }
            if refresh.is_some_and(|missing| !missing.contains(id))
                && matches!(notice.issue, ImportIssue::Preferences)
            {
                notice.issue = ImportIssue::Enable;
            }
            !package.enabled
        });
    }

    pub(super) fn action_uses_ai(&self, owner: &str, action: &str) -> bool {
        let mut stack = vec![(owner.to_owned(), action.to_owned())];
        let mut visited = BTreeSet::new();
        while let Some(node) = stack.pop() {
            if !visited.insert(node.clone()) {
                continue;
            }
            let Some(manifest) = self.manifest(&node.0) else {
                continue;
            };
            for dep in &manifest.dependencies {
                if !dep.affected_action_ids.is_empty() && !dep.affected_action_ids.contains(&node.1)
                {
                    continue;
                }
                if dep.kind == "capability" && dep.target_id == lesportal_protocol::AI_CAPABILITY {
                    return true;
                }
                if dep.kind == "publicAction"
                    && let Some((plugin, id)) = dep.target_id.split_once('/')
                {
                    stack.push((plugin.into(), id.into()));
                } else if dep.kind == "capability" {
                    for p in &self.packages {
                        for cap in &p.manifest.capabilities {
                            if cap.capability_id == dep.target_id && dep.accepts(&cap.version) {
                                stack.push((p.manifest.plugin_id.clone(), cap.action_id.clone()));
                            }
                        }
                    }
                }
            }
        }
        false
    }
    pub(super) fn ai_ready(&self) -> bool {
        self.ai.enabled
            && self
                .ai
                .default_connection()
                .is_some_and(|connection| connection.key_ready && !connection.model.is_empty())
    }
    fn manifest(&self, id: &str) -> Option<&Manifest> {
        self.packages
            .iter()
            .find(|p| p.manifest.plugin_id == id)
            .map(|p| &p.manifest)
    }
    pub(super) fn published_actions(&self) -> Arc<BTreeSet<Node>> {
        Resolved::new(self).available
    }

    pub(super) fn blocked_plugins(&self) -> Arc<BTreeSet<String>> {
        Resolved::new(self).blocked_plugins
    }

    fn dependency_check(&self, id: &str, action: Option<&str>) -> Option<String> {
        let Some(m) = self.manifest(id) else {
            return Some("插件未安装".into());
        };
        if let Some(why) = m.platform_issue() {
            return Some(why);
        }
        if !m.dependencies.iter().any(|d| affects(d, action)) {
            return None;
        }
        let r = Resolved::new(self);
        m.dependencies
            .iter()
            .find(|d| affects(d, action) && !r.satisfied(d))
            .map(|d| r.reason(id, action, d))
    }
    pub(crate) fn dependency_issue(&self, id: &str) -> Option<String> {
        self.dependency_check(id, None)
    }
    pub(super) fn candidate_dependency_issue(&self, m: &Manifest) -> Option<String> {
        if let Some(issue) = m.platform_issue() {
            return Some(issue);
        }
        let resolved = Resolved::new(self);
        m.dependencies
            .iter()
            .find(|d| affects(d, None) && !resolved.satisfied(d))
            .map(|d| resolved.reason(&m.plugin_id, None, d))
    }
    pub(crate) fn action_dependency_issue(&self, id: &str, action: &str) -> Option<String> {
        self.dependency_check(id, Some(action))
    }
    pub(crate) fn dependency_details(&self, m: &Manifest) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(reason) = m.platform_issue() {
            lines.push(reason)
        }
        if m.dependencies.is_empty() {
            return lines;
        }
        let resolved = Resolved::new(self);
        for d in &m.dependencies {
            let scope = if d.affected_action_ids.is_empty() {
                if d.required {
                    "整个插件".into()
                } else {
                    "可选功能".into()
                }
            } else {
                d.affected_action_ids.join("、")
            };
            let status = if resolved.satisfied(d) {
                format!("{}（{}）· 已就绪", d.dependency_id, d.target_id)
            } else {
                resolved.reason(
                    &m.plugin_id,
                    d.affected_action_ids.first().map(String::as_str),
                    d,
                )
            };
            lines.push(format!("{scope} · {status}"));
            for (plugin, action) in resolved.candidates(d) {
                if let Some(p) = self
                    .packages
                    .iter()
                    .find(|p| p.manifest.plugin_id == plugin)
                {
                    lines.push(format!(
                        "候选 {plugin}/{action} · {} · SHA-256 {}",
                        p.source, p.content_hash
                    ));
                }
            }
        }
        lines
    }
    pub(crate) fn capability_providers(
        &self,
        capability_id: &str,
    ) -> Vec<(String, String, String)> {
        if capability_id == AI_CAPABILITY {
            return self
                .ai_ready()
                .then(|| {
                    (
                        crate::catalog::ai::AI_SERVICE.into(),
                        AI_VERSION.into(),
                        AI_CAPABILITY.into(),
                    )
                })
                .into_iter()
                .collect();
        }
        let r = Resolved::new(self);
        let mut out = Vec::new();
        for p in &self.packages {
            for c in &p.manifest.capabilities {
                if c.capability_id == capability_id
                    && r.available
                        .contains(&(p.manifest.plugin_id.clone(), c.action_id.clone()))
                {
                    out.push((
                        p.manifest.plugin_id.clone(),
                        c.version.clone(),
                        c.action_id.clone(),
                    ));
                }
            }
        }
        out
    }
    pub(crate) fn compatible_providers(
        &self,
        caller: &str,
        capability_id: &str,
    ) -> Vec<(String, String, String)> {
        let Some(m) = self.manifest(caller) else {
            return Vec::new();
        };
        let deps: Vec<_> = m
            .dependencies
            .iter()
            .filter(|d| d.kind == "capability" && d.target_id == capability_id)
            .collect();
        self.capability_providers(capability_id)
            .into_iter()
            .filter(|(plugin, version, action)| {
                if capability_id == AI_CAPABILITY {
                    return deps.iter().any(|d| accepts_ai(d));
                }
                self.manifest(plugin).is_some_and(|p| {
                    p.capabilities.iter().any(|c| {
                        c.capability_id == capability_id
                            && c.action_id == *action
                            && deps.iter().any(|d| {
                                d.accepts(version)
                                    && d.required_features.iter().all(|f| c.features.contains(f))
                            })
                    })
                })
            })
            .collect()
    }
    pub(crate) fn permits_public_target(
        &self,
        caller: &str,
        target_plugin: &str,
        target_action: &str,
    ) -> bool {
        let Some(m) = self.manifest(caller) else {
            return false;
        };
        let r = Resolved::new(self);
        let key = (target_plugin.to_owned(), target_action.to_owned());
        r.available.contains(&key)
            && m.dependencies
                .iter()
                .any(|d| r.candidates(d).contains(&key))
    }
}

impl Library {
    pub(super) fn advance_dependencies(&mut self, catalog: &Catalog) -> bool {
        let mut changed = false;
        let ids: Vec<_> = self
            .state
            .packages
            .iter()
            .filter(|p| {
                p.enabled
                    && !p.manifest.dependencies.is_empty()
                    && p.pending_uninstall.is_none()
                    && !self.state.upgrade_blocks(&p.manifest.plugin_id)
                    && !self.state.pending_disables.contains(&p.manifest.plugin_id)
            })
            .map(|p| p.manifest.plugin_id.clone())
            .collect();
        let waiting = &mut self.state.waiting_dependencies;
        let count = waiting.len();
        waiting.retain(|id| ids.contains(id));
        changed |= count != waiting.len();
        let mut index = None;
        for id in ids {
            let was_draining = self.state.draining_dependencies(&id);
            let blocked = index
                .get_or_insert_with(|| self.state.blocked_plugins())
                .contains(&id);
            if blocked {
                // A worker can publish a failure before its thread returns. Do
                // not turn a pre-existing failure into an intentional drain.
                if !was_draining
                    && let Some(session) = self.live.get(&id)
                    && !session.is_finished()
                    && session.inspect_exit(|snapshot| {
                        self.recovery
                            .defer_for_recovery(&self.state, &id, snapshot, false, false)
                    })
                {
                    continue;
                }
                if self.state.waiting_dependencies.insert(id.clone()) {
                    index = None;
                    changed = true
                }
            } else if !self.state.waiting_dependencies.contains(&id) {
                continue;
            }
            if let Some(session) = self.live.get(&id) {
                if !session.is_finished() {
                    session.require_graceful_exit();
                    if !session.has_active_execution() {
                        session.request_stop();
                    }
                    continue;
                }
                if session.inspect_exit(|snapshot| {
                    self.recovery
                        .defer_for_recovery(&self.state, &id, snapshot, true, was_draining)
                }) {
                    continue;
                }
                match self.background_archive(&id) {
                    Ok(false) => continue,
                    Err(e) => {
                        if self.state.issues.get(&id) != Some(&e) {
                            self.state.issues.insert(id.clone(), e);
                            changed = true;
                        }
                        continue;
                    }
                    Ok(true) => {}
                }
                changed = true;
                index = None;
            }
            if !blocked {
                if self.start_on_enable(&id) {
                    match self.background_storage(&id, |lib| {
                        let package = catalog.prepare_session(&id, std::time::Duration::ZERO)?;
                        Ok(lib.start_session(&id, package)?)
                    }) {
                        Ok(false) => continue,
                        Err(e) => {
                            self.state.issues.insert(id.clone(), e);
                        }
                        Ok(true) => {}
                    }
                }
                self.state.waiting_dependencies.remove(&id);
                index = None;
                changed = true;
            }
        }
        changed
    }
    pub(super) fn inspect_import(
        &mut self,
        catalog: &Catalog,
        path: PathBuf,
    ) -> Result<Option<String>, String> {
        use crate::platform_log::import_step;
        let (id, version) = catalog.inspect_plugin(&path)?;
        import_step("manifest_identified");
        if self.state.upgrade_pending(&id) {
            return Err("该插件已有升级任务，请等待结束或先取消升级。".into());
        }
        let existing = self
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == id);
        if existing.is_some_and(|p| p.manifest.version != version) {
            import_step("version_change");
            return self.preview_upgrade(catalog, id, path).map(|_| None);
        }
        import_step(if existing.is_none() {
            "new_install"
        } else {
            "repeat_install"
        });
        let staged = catalog.stage_install(&path)?;
        import_step("staging_closed");
        if staged.manifest.plugin_id != id || staged.manifest.version != version {
            return Err("读取期间插件 ID 或版本发生变化，请重新选择插件包。".into());
        }
        let (package, installed) = catalog
            .import_staged(staged)
            .map_err(|e| format!("安装失败：{e}"))?;
        import_step("installation_returned");
        self.state.imported = Some((self.state.completed, id.clone()));
        let enable = installed && !package.enabled;
        let notice = ImportNotice {
            hash: package.content_hash.clone(),
            source: package.source.clone(),
            issue: if enable {
                ImportIssue::Preferences
            } else {
                ImportIssue::Refresh
            },
        };
        if !self.refresh_import(catalog, package, installed) {
            if installed {
                self.state.import_issues.insert(id, notice);
            } else {
                self.state.import_issues.entry(id).or_insert(notice);
            }
            return Ok(None);
        }
        import_step("library_refreshed");
        if enable && let Err(error) = self.apply(Command::Enable(id.clone()), catalog) {
            let reason = format!("插件已安装，启用未完成：{error}");
            self.state.import_issues.insert(
                id,
                ImportNotice {
                    issue: ImportIssue::Failed(super::public_error("import_enable", &reason)),
                    ..notice
                },
            );
            return Err(reason);
        }
        Ok(None)
    }
    pub(super) fn governance_command(
        &mut self,
        catalog: &Catalog,
        cmd: GovernanceCommand,
    ) -> Result<Option<String>, String> {
        match cmd {
            GovernanceCommand::Enable {
                plugin,
                hash,
                source,
            } => {
                if !self.state.packages.iter().any(|p| {
                    p.manifest.plugin_id == plugin && p.content_hash == hash && p.source == source
                }) {
                    return Err("插件已更换，请重新启用当前版本。".into());
                }
                return self.apply(Command::Enable(plugin), catalog);
            }
            GovernanceCommand::SaveTranslationSource {
                hash,
                source,
                provider,
                enabled,
            } => {
                let id = lesportal_protocol::TRANSLATION_PLUGIN;
                if !self.state.writable || self.state.activity.closing {
                    return Err("当前无法修改翻译来源。".into());
                }
                let package = self.state.packages.iter().find(|p| {
                    p.supports_translation_settings()
                        && p.content_hash == hash
                        && p.source == source
                        && p.pending_uninstall.is_none()
                        && p.translation_providers().any(|item| item == provider)
                });
                let package = package.filter(|_| {
                    !self.state.pending_disables.contains(id)
                        && !self.state.pending_uninstalls.contains_key(id)
                        && !self.state.upgrade_blocks(id)
                });
                let (Some(package), Some(current)) = (package, &self.state.translation_sources)
                else {
                    return Err("翻译插件状态已改变，请重新选择来源。".into());
                };
                // Apply toggles in order. A new selection can repair unreadable settings.
                let mut sources = current.as_ref().copied().unwrap_or(Sources::NONE);
                sources.set(provider, enabled);
                catalog.save_translation_sources(package, sources)?;
                self.state.translation_sources = Some(Ok(sources));
                Ok("已保存翻译来源。".into())
            }
            GovernanceCommand::SaveTranslationReading {
                hash,
                source,
                change,
            } => {
                if !self.state.writable || self.state.activity.closing {
                    return Err("当前无法修改翻译阅读设置。".into());
                }
                let package = self.state.packages.iter().find(|p| {
                    let id = &p.manifest.plugin_id;
                    p.supports_translation_reading()
                        && p.content_hash == hash
                        && p.source == source
                        && p.pending_uninstall.is_none()
                        && !self.state.pending_disables.contains(id)
                        && !self.state.pending_uninstalls.contains_key(id)
                        && !self.state.upgrade_blocks(id)
                });
                let (Some(package), Some(current)) = (package, &self.state.translation_reading)
                else {
                    return Err("翻译插件状态已改变，请重新选择阅读设置。".into());
                };
                let mut preferences = current.as_ref().copied().unwrap_or_default();
                match change {
                    TranslationReadingChange::Palette(palette) => preferences.palette = palette,
                    TranslationReadingChange::Focus(focus) => preferences.focus = focus,
                }
                catalog.save_translation_reading(package, preferences)?;
                self.state.translation_reading = Some(Ok(preferences));
                Ok("已保存翻译阅读设置。".into())
            }
            GovernanceCommand::SaveRecordingTool { hash, source, tool } => {
                if !self.state.writable || self.state.activity.closing {
                    return Err("当前无法修改录屏设置。".into());
                }
                let Some(package) = self.state.packages.iter().find(|p| {
                    let id = &p.manifest.plugin_id;
                    p.supports_recording_settings()
                        && p.content_hash == hash
                        && p.source == source
                        && p.pending_uninstall.is_none()
                        && !self.state.pending_disables.contains(id)
                        && !self.state.pending_uninstalls.contains_key(id)
                        && !self.state.upgrade_pending(id)
                }) else {
                    return Err("截图插件状态已改变，请重新选择 FFmpeg。".into());
                };
                catalog.save_recording_tool(package, &tool)?;
                self.state.recording_tool = Some(Ok(Arc::new(tool.settings().clone())));
                Ok("已保存录屏设置。".into())
            }
            GovernanceCommand::SaveSetting {
                plugin,
                hash,
                source,
                key,
                value,
            } => {
                let package = self.state.package_mut(&plugin)?;
                if package.content_hash != hash || package.source != source {
                    return Err("插件已更换，请重新查看当前设置。".into());
                }
                (
                    package.settings,
                    package.unavailable_settings,
                    package.saved_secrets,
                ) = catalog.save_setting(&plugin, &hash, &source, &key, &value)?;
                return Ok(None);
            }
        }
        .map(Some)
    }
}
