use super::{Command, Library, LibraryState};
use crate::catalog::{Catalog, InstallPreview};
use lesportal_protocol::{Dependency, FEATURES, HOST_API, Manifest};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub(crate) struct InstallReview {
    pub token: String,
    pub package: InstallPreview,
}
pub(crate) enum GovernanceCommand {
    Confirm {
        token: String,
        enable: bool,
    },
    Dismiss(String),
    Trust {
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
        let mut out = Vec::new();
        for p in &self.state.packages {
            let m = &p.manifest;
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
                if dep.target_id == lesportal_protocol::AI_CAPABILITY
                    && (m.plugin_id != lesportal_protocol::AI_PROVIDER || !self.state.ai_ready())
                {
                    continue;
                }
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
    fn satisfied(&self, d: &Dependency) -> bool {
        if d.kind == "hostApi" {
            return d.target_id == "host"
                && d.accepts(HOST_API)
                && d.required_features
                    .iter()
                    .all(|f| FEATURES.contains(&f.as_str()));
        }
        self.candidates(d)
            .iter()
            .any(|node| self.available.contains(node))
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
            "请检查 AI 服务的默认连接、模型、密钥及兼容提供者"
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
fn affects(d: &Dependency, action: Option<&str>) -> bool {
    (d.required && d.affected_action_ids.is_empty())
        || action.is_some_and(|a| d.affected_action_ids.iter().any(|id| id == a))
}
impl LibraryState {
    pub(super) fn action_uses_ai(&self, owner: &str, action: &str) -> bool {
        let mut stack = vec![(owner.to_owned(), action.to_owned())];
        let mut visited = BTreeSet::new();
        while let Some(node) = stack.pop() {
            if node.0 == lesportal_protocol::AI_PROVIDER {
                return true;
            }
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
        self.ai.default_connection().is_some_and(|connection| {
            connection.key_ready
                && !connection.model.is_empty()
                && connection.provider.as_ref().is_some_and(|identity| {
                    self.packages.iter().any(|p| {
                        p.manifest.plugin_id == lesportal_protocol::AI_PROVIDER
                            && p.enabled
                            && p.content_hash == identity.hash
                            && p.source == identity.source
                    })
                })
        })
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
        let r = Resolved::new(self);
        let mut out = Vec::new();
        for p in &self.packages {
            if capability_id == lesportal_protocol::AI_CAPABILITY
                && (p.manifest.plugin_id != lesportal_protocol::AI_PROVIDER || !self.ai_ready())
            {
                continue;
            }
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
        self.waiting_dependencies.retain(|id| ids.contains(id));
        let mut index = None;
        for id in ids {
            let blocked = index
                .get_or_insert_with(|| self.state.blocked_plugins())
                .contains(&id);
            if blocked {
                if self.waiting_dependencies.insert(id.clone()) {
                    changed = true
                }
            } else if !self.waiting_dependencies.contains(&id) {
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
                match self.background_archive(&id) {
                    Ok(false) => continue,
                    Err(e) => {
                        self.state.issues.insert(id.clone(), e);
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
                self.waiting_dependencies.remove(&id);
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
    ) -> Result<String, String> {
        self.state.install_review = None;
        let (id, version) = catalog.inspect_plugin(&path)?;
        if self.state.upgrade_blocks(&id) {
            return Err("请先完成当前升级或恢复".into());
        }
        if self
            .state
            .packages
            .iter()
            .any(|p| p.manifest.plugin_id == id && p.manifest.version != version)
        {
            return self.preview_upgrade(catalog, id, path);
        }
        let package = catalog.preview_install(&path)?;
        self.state.install_review = Some(InstallReview {
            token: uuid::Uuid::new_v4().to_string(),
            package,
        });
        Ok("请核对安装来源、权限与依赖。".into())
    }
    pub(super) fn governance_command(
        &mut self,
        catalog: &Catalog,
        cmd: GovernanceCommand,
    ) -> Result<Option<String>, String> {
        match cmd {
            GovernanceCommand::Confirm { token, enable } => {
                let review = self
                    .state
                    .install_review
                    .as_ref()
                    .filter(|r| r.token == token)
                    .ok_or("安装预览已改变，请重新选择")?
                    .clone();
                let package = catalog.import_confirmed(&review.package)?;
                let id = package.manifest.plugin_id;
                self.state.install_review = None;
                self.refresh(catalog)?;
                self.state.imported = Some((self.state.completed, id.clone()));
                if enable && !package.enabled {
                    self.apply(Command::Enable(id), catalog)
                        .map(|_| "已安装并确认信任、启用此插件。".into())
                        .map_err(|e| format!("插件已安装，启用未完成：{e}"))
                } else {
                    Ok(if package.enabled {
                        "此包已安装并启用。"
                    } else {
                        "插件已安装，当前未启用。"
                    }
                    .into())
                }
            }
            GovernanceCommand::Dismiss(token) => {
                if self
                    .state
                    .install_review
                    .as_ref()
                    .is_some_and(|r| r.token == token)
                {
                    self.state.install_review = None;
                }
                Ok("已关闭安装预览。".into())
            }
            GovernanceCommand::Trust {
                plugin,
                hash,
                source,
            } => {
                if !self.state.packages.iter().any(|p| {
                    p.manifest.plugin_id == plugin && p.content_hash == hash && p.source == source
                }) {
                    return Err("授权目标发生变化，请核对当前版本和来源".into());
                }
                return self.apply(Command::Enable(plugin), catalog);
            }
            GovernanceCommand::SaveSetting {
                plugin,
                hash,
                source,
                key,
                value,
            } => {
                catalog.save_setting(&plugin, &hash, &source, &key, &value)?;
                self.refresh(catalog)?;
                Ok("已保存此设置，下次启动插件时生效。".into())
            }
        }
        .map(Some)
    }
}
