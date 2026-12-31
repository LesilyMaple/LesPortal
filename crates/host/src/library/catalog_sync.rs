//! Catalog and preferences are one published view. A committed operation
//! may request a fresh read, but retries must never replay the operation.
use super::{Catalog, InstalledPackage, Library, Stage};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) const READ_BACKOFF: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];

enum RequiredInstallation<'a> {
    Import(&'a InstalledPackage),
    Restored { id: &'a str, committed: bool },
}

struct ReadRetry {
    at: Instant,
    attempt: u8,
    failure_step: &'static str,
}

#[derive(Default)]
pub(super) struct CatalogSync {
    retry: Option<ReadRetry>,
    // A newly installed package is disabled until its current grants, risk
    // policy and bindings have all been read. Survives exhausted retries.
    awaiting_preferences: BTreeSet<String>,
}

impl CatalogSync {
    pub(super) fn forget_import(&mut self, id: &str) {
        self.awaiting_preferences.remove(id);
    }
}

impl Library {
    pub(super) fn refresh_import(
        &mut self,
        catalog: &Catalog,
        package: InstalledPackage,
        installed: bool,
    ) -> bool {
        self.official.check_import(catalog, &package);
        let Err(error) = self.read_catalog(catalog, Some(RequiredInstallation::Import(&package)))
        else {
            return true;
        };
        crate::platform_log::record_failure("import_refresh", &error);
        // Publish only the proven installation. A repeat import must not
        // reset a running session, an existing pause or an enable choice.
        if installed {
            let id = &package.manifest.plugin_id;
            self.catalog_sync.awaiting_preferences.insert(id.clone());
            self.state.retained.retain(|p| p.manifest.plugin_id != *id);
            insert_package(&mut self.state.packages, package);
            self.state.reconcile_official(&self.official);
        }
        self.schedule_catalog_refresh("import_refresh_retry");
        false
    }

    pub(super) fn ensure_import_ready(
        &mut self,
        catalog: &Catalog,
        id: &str,
    ) -> Result<(), String> {
        if self.catalog_sync.awaiting_preferences.contains(id) {
            let expected = self.state.package_mut(id)?.clone();
            self.read_catalog(catalog, Some(RequiredInstallation::Import(&expected)))
                .map_err(|error| {
                    crate::platform_log::record_failure("import_refresh", &error);
                    "插件已安装，尚无法读取偏好，请稍后再启用。"
                })?;
        }
        Ok(())
    }

    pub(super) fn refresh(&mut self, catalog: &Catalog) -> Result<(), String> {
        self.read_catalog(catalog, None)
    }

    pub(super) fn refresh_restored(
        &mut self,
        catalog: &Catalog,
        id: &str,
        committed: bool,
    ) -> Result<(), String> {
        self.read_catalog(
            catalog,
            Some(RequiredInstallation::Restored { id, committed }),
        )
    }

    fn read_catalog(
        &mut self,
        catalog: &Catalog,
        required: Option<RequiredInstallation<'_>>,
    ) -> Result<(), String> {
        let _refresh = Stage::CatalogRefresh.timer();
        let choices: BTreeMap<_, _> = catalog
            .runtime_choices()?
            .into_iter()
            .map(|(p, k, v)| ((p, k), v))
            .collect();
        let mut packages = catalog.list()?;
        // list() deliberately skips unreadable rows. Check the operation's
        // own target before changing any published preference or session view.
        if let Some(required) = required {
            let found = packages
                .iter()
                .filter(|p| p.pending_uninstall.is_none())
                .any(|p| match required {
                    RequiredInstallation::Import(expected) => {
                        p.manifest.plugin_id == expected.manifest.plugin_id
                            && p.content_hash == expected.content_hash
                            && p.source == expected.source
                            && p.enabled == expected.enabled
                    }
                    RequiredInstallation::Restored { id, committed } => {
                        p.manifest.plugin_id == id
                            && self.state.upgrades[id].matches_restored(p, committed)
                    }
                });
            if !found {
                return Err("尚未读取到已安装的插件。".into());
            }
        }
        let retained = catalog.list_retained()?;
        crate::platform_log::import_step("catalog_listed");
        let entrypoints = catalog
            .entrypoint_preferences()
            .map_err(|e| e.to_string())?;
        let ai = catalog.ai_settings().map_err(|e| e.to_string())?;
        let (icons, history) = catalog.icon_preferences().map_err(|e| e.to_string())?;
        let favorites = catalog.favorites().map_err(|e| e.to_string())?;
        let wheel = catalog.wheel_layout().map_err(|e| e.to_string())?;
        let usage = catalog.usage().map_err(|e| e.to_string())?;
        crate::platform_log::import_step("preferences_loaded");
        // load_preferences stages its own reads. Publish no partial refresh on error.
        self.state.activity.load_preferences(catalog, &packages)?;
        crate::platform_log::import_step("bindings_loaded");
        // A bad row must not block a different plugin's import or upgrade.
        // Keep only its last known disabled state until a real read succeeds.
        self.catalog_sync
            .awaiting_preferences
            .retain(|id| !packages.iter().any(|p| p.manifest.plugin_id == *id));
        self.preserve_pending_imports(&mut packages);
        self.state.entrypoint_preferences = Arc::new(entrypoints);
        self.state.ai = ai;
        self.state.icons = Arc::new(icons);
        self.state.icon_history = Arc::new(history);
        self.state.favorites = Arc::new(favorites);
        self.state.wheel = Arc::new(wheel);
        self.state.usage = Arc::new(usage);
        let translation = packages
            .iter()
            .find(|p| p.supports_translation_settings() && p.pending_uninstall.is_none());
        self.state.translation_sources = translation.map(|p| {
            let previous_error = self
                .state
                .translation_sources
                .as_ref()
                .and_then(|saved| saved.as_ref().err())
                .map(String::as_str);
            catalog.translation_sources(p, previous_error)
        });
        self.state.translation_reading = translation
            .filter(|p| p.supports_translation_reading())
            .map(|p| {
                let previous_error = self
                    .state
                    .translation_reading
                    .as_ref()
                    .and_then(|saved| saved.as_ref().err())
                    .map(String::as_str);
                catalog.translation_reading(p, previous_error)
            });
        self.state.recording_tool = packages
            .iter()
            .find(|p| p.supports_recording_settings() && p.pending_uninstall.is_none())
            .and_then(|p| catalog.recording_tool(p).transpose());
        self.recovery
            .refresh(&mut self.state.runtime, &packages, choices);
        self.state.packages = packages;
        self.state.retained = retained;
        self.state
            .reconcile_imports(Some(&self.catalog_sync.awaiting_preferences));
        self.state.reconcile_official(&self.official);
        if self.catalog_sync.awaiting_preferences.is_empty() {
            self.catalog_sync.retry = None;
        }
        Ok(())
    }

    // The uninstall list alone does not load policy or resolve a pending import.
    pub(super) fn preserve_pending_imports(&self, packages: &mut Vec<InstalledPackage>) {
        for id in &self.catalog_sync.awaiting_preferences {
            if !packages.iter().any(|p| p.manifest.plugin_id == *id)
                && let Some(p) = self
                    .state
                    .packages
                    .iter()
                    .find(|p| p.manifest.plugin_id == *id && !p.enabled)
            {
                insert_package(packages, p.clone());
            }
        }
    }

    pub(super) fn schedule_catalog_refresh(&mut self, failure_step: &'static str) {
        self.catalog_sync.retry = Some(ReadRetry {
            at: Instant::now() + READ_BACKOFF[0],
            attempt: 1,
            failure_step,
        });
    }

    pub(super) fn catalog_refresh_at(&self) -> Option<Instant> {
        let retry = self.catalog_sync.retry.as_ref()?;
        (!self.exit.is_closing()
            && !self
                .advancing_upgrades()
                .any(|(_, flow)| flow.blocks_catalog_retry()))
        .then_some(retry.at)
    }

    pub(super) fn retry_catalog_refresh(&mut self, catalog: &Catalog) -> bool {
        if !self
            .catalog_refresh_at()
            .is_some_and(|at| at <= Instant::now())
        {
            return false;
        }
        let Some(mut retry) = self.catalog_sync.retry.take() else {
            return false;
        };
        // Refresh only the current view, leaving later commands' receipts alone.
        let result = self.refresh(&catalog.without_busy_wait());
        let published = result.is_ok();
        let error = match result {
            Ok(()) if self.catalog_sync.awaiting_preferences.is_empty() => return true,
            Ok(()) => "尚未读取到已安装的插件。".into(),
            Err(error) => error,
        };
        if let Some(delay) = READ_BACKOFF.get(usize::from(retry.attempt)) {
            retry.at = Instant::now() + *delay;
            retry.attempt += 1;
            self.catalog_sync.retry = Some(retry);
        } else {
            crate::platform_log::record_failure(retry.failure_step, &error);
        }
        published
    }
}

fn insert_package(packages: &mut Vec<InstalledPackage>, package: InstalledPackage) {
    match packages.binary_search_by(|p| p.manifest.plugin_id.cmp(&package.manifest.plugin_id)) {
        Ok(index) => packages[index] = package,
        Err(index) => packages.insert(index, package),
    }
}
