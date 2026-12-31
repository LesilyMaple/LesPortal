use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Slots {
    pub count: usize,
    pub first: Option<(String, u8)>,
    pub invalid: bool,
}

pub(in crate::library_ui) struct Entry {
    pub target: TargetId,
    pub title: String,
    pub plugin: String,
    pub source: String,
    pub blocked: Option<String>,
    pub(super) key: Option<String>,
    pub key_status: Option<String>,
    key_issue: Option<&'static str>,
    pub(super) slots: Slots,
    pub favorite: bool,
    pub(super) configs: Vec<usize>,
    pub(super) grouped: bool,
    search: String,
}

impl Entry {
    fn new(
        target: TargetId,
        title: String,
        plugin: &str,
        source: &str,
        blocked: Option<String>,
    ) -> Self {
        Self {
            target,
            title,
            plugin: plugin.to_owned(),
            source: source.to_owned(),
            blocked,
            key: None,
            key_status: None,
            key_issue: None,
            slots: Slots::default(),
            favorite: false,
            configs: Vec::new(),
            grouped: false,
            search: String::new(),
        }
    }

    pub fn issue(&self) -> Option<&str> {
        self.blocked
            .as_deref()
            .or(self.key_issue)
            .or_else(|| self.slots.invalid.then_some(zh!("host.catalog.wheelFail")))
    }

    pub(super) fn matches_query(&self, words: &[&str]) -> bool {
        words.iter().all(|&word| self.search.contains(word))
    }

    fn attach_binding(
        &mut self,
        state: &LibraryState,
        binding: &crate::catalog::activity::Binding,
        registered: &BTreeSet<String>,
        paused: bool,
    ) {
        self.key = Some(binding.key.clone());
        let package = state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == self.target.plugin);
        let action = package.and_then(|p| {
            p.manifest
                .actions
                .iter()
                .find(|a| a.action_id == self.target.action)
        });
        // Migrated v5 bindings keep their original storage identity for edits
        // and unbinding, even when resolve_binding uses the legacy saved slot.
        let legacy = package.filter(|_| binding.use_saved && binding.config.is_none());
        let follows_saved = legacy.is_some_and(|p| p.configs.contains_key(&binding.action));
        let entry = ActionEntrypoint::Shortcut;
        let status = if self.blocked.is_some() {
            zh!("host.catalog.keyOff")
        } else if action.is_none_or(|a| !a.supports_entrypoint(entry)) {
            self.key_issue = Some(zh!("host.catalog.keyUnsupported"));
            zh!("host.catalog.keyOff")
        } else if !state.entrypoint_enabled(&self.target, entry) {
            zh!("host.catalog.keyOff")
        } else if follows_saved
            && !state.entrypoint_enabled(
                &TargetId {
                    config: Some("saved".into()),
                    ..self.target.clone()
                },
                entry,
            )
        {
            self.key_status = Some(zh!("host.catalog.savedKeyOff").into());
            return;
        } else if state.binding_input(binding).is_none() {
            self.key_issue = Some(zh!("host.catalog.keyInvalid"));
            zh!("host.catalog.blocked")
        } else if paused {
            zh!("desktop.pausedByApp")
        } else if !registered.contains(&binding.key) {
            self.key_issue = Some(zh!("host.catalog.keyFail"));
            zh!("desktop.unregistered")
        } else {
            zh!("desktop.registered")
        };
        self.key_status = Some(if follows_saved {
            format!("{} · {status}", zh!("host.catalog.keyFollowsSaved"))
        } else {
            status.to_owned()
        });
    }

    fn orphan(state: &LibraryState, target: TargetId) -> Self {
        let installed = state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == target.plugin);
        let plugin = installed.or_else(|| {
            state
                .retained
                .iter()
                .find(|p| p.manifest.plugin_id == target.plugin)
        });
        let definition = installed.and_then(|p| {
            p.manifest
                .actions
                .iter()
                .find(|a| a.action_id == target.action)
        });
        let issue = if installed.is_none() {
            zh!("invoke.uninstalled")
        } else if definition.is_none() {
            zh!("invoke.actionRemoved")
        } else {
            zh!("invoke.configRemoved")
        };
        let title = state.unavailable_target_title(&target);
        Self::new(
            target.clone(),
            title,
            plugin.map_or(&target.plugin, |p| &p.manifest.name),
            zh!("host.catalog.gone"),
            Some(issue.into()),
        )
    }
}

impl LibraryWindow {
    // The features dialog and the catalog must agree on the exact targets,
    // including named scripts and actions from a disabled plugin.
    pub(in crate::library_ui) fn plugin_catalog_entries(
        &self,
        package: &InstalledPackage,
    ) -> Vec<Entry> {
        let manifest = &package.manifest;
        let plugin = &manifest.plugin_id;
        let ready = self.state.runtime_discoverable(plugin)
            && !self.state.pending_uninstalls.contains_key(plugin);
        let mut rows = Vec::with_capacity(manifest.actions.len() + package.named_configs.len());
        for action in &manifest.actions {
            let target = TargetId::action(plugin, &action.action_id);
            // A shortcut to the script runner requires a specific named script.
            if target.is_script() {
                continue;
            }
            let blocked = self.shortcut_action_issue(package, action, ready, false);
            rows.push(Entry::new(
                target,
                manifest.action_title(action).into(),
                &manifest.name,
                zh!("host.catalog.action"),
                blocked,
            ));
        }
        // Named runs of one action have the same policy and dependencies.
        // A malformed configuration keeps its own error.
        let mut issues = BTreeMap::new();
        for config in package.named_configs.iter() {
            let target = TargetId {
                plugin: plugin.clone(),
                action: config.action.clone(),
                config: Some(config.id.clone()),
            };
            let action = manifest
                .actions
                .iter()
                .find(|a| a.action_id == config.action);
            let blocked = match (&config.parameters, action) {
                (Err(reason), _) => Some(reason.clone()),
                (_, None) => Some(zh!("invoke.actionRemoved").into()),
                (_, Some(a)) => issues
                    .entry(a.action_id.as_str())
                    .or_insert_with(|| self.shortcut_action_issue(package, a, ready, true))
                    .clone(),
            };
            let source = action.map_or(config.action.as_str(), |a| manifest.action_title(a));
            rows.push(Entry::new(
                target,
                config.name.clone(),
                &manifest.name,
                source,
                blocked,
            ));
        }
        rows
    }

    // A launcher index deliberately omits disabled, missing and hidden actions.
    // The catalog must keep those rows so people can repair their bindings.
    pub(super) fn catalog_entries(&self, registered: &BTreeSet<String>) -> Vec<Entry> {
        let state = &self.state;
        let mut rows: Vec<_> = state
            .packages
            .iter()
            .flat_map(|package| self.plugin_catalog_entries(package))
            .collect();

        let mut positions: BTreeMap<_, _> = rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.target.clone(), i))
            .collect();
        // Group only real configurations under their declared action. Scripts
        // are standalone, as are missing targets added below for binding repair.
        for index in 0..rows.len() {
            let target = &rows[index].target;
            if target.config.is_some()
                && !target.is_script()
                && let Some(&parent) =
                    positions.get(&TargetId::action(&target.plugin, &target.action))
            {
                rows[parent].configs.push(index);
                rows[index].grouped = true;
            }
        }
        let mut locate = |target: TargetId, rows: &mut Vec<Entry>| {
            *positions.entry(target.clone()).or_insert_with(|| {
                rows.push(Entry::orphan(state, target));
                rows.len() - 1
            })
        };
        // A deliberately switched-off entrypoint is paused. A plugin update
        // that withdraws support for an existing binding needs attention.
        let needs_check = |target: &TargetId, entry: ActionEntrypoint| {
            state
                .packages
                .iter()
                .find(|p| p.manifest.plugin_id == target.plugin)
                .and_then(|p| {
                    p.manifest
                        .actions
                        .iter()
                        .find(|a| a.action_id == target.action)
                })
                .is_none_or(|action| {
                    !action.supports_entrypoint(entry)
                        || state.action_entrypoint_enabled(target, action, entry)
                })
        };
        for binding in state.activity.bindings.iter() {
            let target = TargetId {
                plugin: binding.plugin.clone(),
                action: binding.action.clone(),
                config: binding.config.clone(),
            };
            let index = locate(target, &mut rows);
            let paused = self
                .desktop
                .as_ref()
                .is_some_and(|d| d.key_paused(&binding.key));
            rows[index].attach_binding(state, binding, registered, paused);
        }
        // Count explicit slots once. Inheritance must not multiply the total.
        for (scope, slots) in &state.wheel.slots {
            for (&slot, value) in slots {
                let Some(binding) = value else { continue };
                let index = locate(binding.target.clone(), &mut rows);
                let row = &mut rows[index];
                let failed = row.blocked.is_none()
                    && needs_check(&row.target, ActionEntrypoint::Wheel)
                    && state.wheel_target(binding).is_err();
                if row.slots.first.is_none() || (failed && !row.slots.invalid) {
                    row.slots.first = Some((scope.clone(), slot));
                }
                row.slots.invalid |= failed;
                row.slots.count += 1;
            }
        }
        for row in &mut rows {
            row.favorite = state.favorites.contains(&row.target);
            row.search = [
                row.title.as_str(),
                &row.source,
                &row.plugin,
                &row.target.plugin,
                &row.target.action,
                row.target.config.as_deref().unwrap_or_default(),
                row.key.as_deref().unwrap_or_default(),
            ]
            .join("\n")
            .to_lowercase();
        }
        rows
    }
}
