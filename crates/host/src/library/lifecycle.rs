//! Installation policy is independent of a particular process or upgrade candidate.
use super::{InstalledPackage, Library, LibraryState, RuntimeState};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RunPolicy {
    Disabled,
    Paused,
    OnDemand,
    Start,
}

impl RuntimeState {
    pub(crate) fn background_enabled(&self, package: &InstalledPackage) -> bool {
        let manifest = &package.manifest;
        manifest.runtime.is_some()
            && manifest
                .roles
                .iter()
                .any(|role| role == "backgroundServices")
            && self
                .choices
                .get(&(manifest.plugin_id.clone(), "background".into()))
                .is_none_or(|value| value == "true")
    }
}

impl LibraryState {
    // Restoration runs while the upgrade still owns the installation. Only ordinary
    // callers need the upgrade and dependency-drain gates in accepts_runtime().
    pub(super) fn run_policy(&self, package: &InstalledPackage) -> RunPolicy {
        let id = &package.manifest.plugin_id;
        if !package.enabled
            || package.pending_uninstall.is_some()
            || self.pending_uninstalls.contains_key(id)
            || self.pending_disables.contains(id)
        {
            RunPolicy::Disabled
        } else if self.runtime.blocked.contains(id) {
            RunPolicy::Paused
        } else if package.manifest.runtime.is_none() || self.runtime.background_enabled(package) {
            RunPolicy::Start
        } else {
            RunPolicy::OnDemand
        }
    }

    // A dependency drain prevents new submissions, but existing calls keep
    // their own permission checks until they finish.
    pub(super) fn maintains_runtime(&self, package: &InstalledPackage) -> bool {
        !self.upgrade_blocks(&package.manifest.plugin_id)
            && matches!(
                self.run_policy(package),
                RunPolicy::Start | RunPolicy::OnDemand
            )
    }

    pub(super) fn draining_dependencies(&self, id: &str) -> bool {
        // A cold plugin may just be waiting for a provider. The dependency
        // resolver can make it available as soon as the provider returns.
        self.waiting_dependencies.contains(id) && self.sessions.contains_key(id)
    }

    pub(super) fn accepts_runtime(&self, package: &InstalledPackage) -> bool {
        !self.draining_dependencies(&package.manifest.plugin_id) && self.maintains_runtime(package)
    }

    pub(crate) fn runtime_discoverable(&self, id: &str) -> bool {
        self.packages
            .iter()
            .find(|p| p.manifest.plugin_id == id)
            .is_some_and(|p| self.package_discoverable(p))
    }

    pub(super) fn package_discoverable(&self, package: &InstalledPackage) -> bool {
        !self.draining_dependencies(&package.manifest.plugin_id) && self.runtime_registered(package)
    }

    pub(super) fn runtime_registered(&self, package: &InstalledPackage) -> bool {
        self.maintains_runtime(package)
            && match self.sessions.get(&package.manifest.plugin_id) {
                Some(session) => session.ready_for_calls(),
                None => package.manifest.runtime.is_some(),
            }
    }
}

impl Library {
    // Also used to restart a dependent after its old session has drained.
    pub(super) fn start_on_enable(&self, id: &str) -> bool {
        !self.state.upgrade_blocks(id)
            && self
                .state
                .packages
                .iter()
                .any(|p| p.manifest.plugin_id == id && self.state.run_policy(p) == RunPolicy::Start)
    }
}
