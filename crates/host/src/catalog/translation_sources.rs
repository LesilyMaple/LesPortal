use super::{Catalog, CatalogResult, InstalledPackage, upgrade};
use crate::plugin_process::host_log;
use lesportal_protocol::{
    TRANSLATION_EXTRA, TRANSLATION_PLUGIN, TRANSLATION_PUBLIC, TRANSLATION_UAPI,
};
use lesportal_translation_preferences::{ReadingPreferences, Source, Sources};
use rusqlite::TransactionBehavior;
use std::{
    io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

impl InstalledPackage {
    // Legacy plugins read a separate file. Show the upgrade hint until they can use these settings.
    pub(crate) fn uses_public_translation_sources(&self) -> bool {
        self.manifest
            .required_features
            .iter()
            .any(|f| f == TRANSLATION_PUBLIC)
    }

    pub(crate) fn supports_translation_settings(&self) -> bool {
        self.manifest.supports_translation_sources() && self.uses_public_translation_sources()
    }

    pub(crate) fn supports_translation_reading(&self) -> bool {
        self.supports_translation_settings()
            && semver::Version::parse(&self.manifest.version)
                .is_ok_and(|v| v >= semver::Version::new(0, 5, 24))
    }

    // Only offer settings understood by this installed plugin, including
    // during the interval between the Host and plugin updates.
    pub(crate) fn translation_providers(&self) -> impl Iterator<Item = Source> + Clone {
        let requires = |feature: &str| self.manifest.required_features.iter().any(|f| f == feature);
        let uapi = requires(TRANSLATION_UAPI);
        let extra = requires(TRANSLATION_EXTRA);
        Source::all(self.uses_public_translation_sources())
            .iter()
            .copied()
            .filter(move |source| match source {
                Source::Ai => true,
                Source::Uapi => uapi,
                Source::IndexTranslate | Source::Qq | Source::MyMemory => extra,
            })
    }
}

impl Catalog {
    fn translation_sources_error(
        &self,
        step: &str,
        error: &(dyn std::error::Error + 'static),
        message: &str,
        previous_message: Option<&str>,
    ) -> String {
        let io = error.downcast_ref::<io::Error>();
        let code = io.and_then(io::Error::raw_os_error);
        let message = match code {
            Some(code) => format!("{message}（系统错误码 {code}）"),
            None => message.to_owned(),
        };
        if previous_message != Some(message.as_str()) {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            let sqlite_code = error
                .downcast_ref::<rusqlite::Error>()
                .and_then(|e| e.sqlite_error())
                .map(|e| e.extended_code);
            let line = format!(
                "time_unix_ms={stamp} step={step} error_kind={:?} system_code={code:?} sqlite_code={sqlite_code:?}\n",
                io.map(io::Error::kind)
            );
            if let Err(log_error) = crate::platform_log::append(
                self.platform_dir(),
                "translation-sources.log",
                "translation-sources.log.1",
                b"LesPortal translation sources diagnostics v1\n",
                &line,
            ) {
                host_log(format_args!(
                    "event=translation_sources_diagnostic_write_failed step={step} system_code={:?}",
                    log_error.raw_os_error()
                ));
            }
        }
        message
    }

    pub(crate) fn translation_sources(
        &self,
        package: &InstalledPackage,
        previous_message: Option<&str>,
    ) -> Result<Sources, String> {
        let read = || -> CatalogResult<Sources> {
            let (directory, _guards) =
                self.installed_standard_data(&self.connection()?, package)?;
            Ok(Sources::load_for(
                &directory,
                package.uses_public_translation_sources(),
            )?)
        };
        read().map_err(|error| {
            self.translation_sources_error(
                "read",
                error.as_ref(),
                "读取翻译来源失败，请重新选择来源。",
                previous_message,
            )
        })
    }

    pub(crate) fn translation_reading(
        &self,
        package: &InstalledPackage,
        previous_message: Option<&str>,
    ) -> Result<ReadingPreferences, String> {
        let read = || -> CatalogResult<ReadingPreferences> {
            let (directory, _guards) =
                self.installed_standard_data(&self.connection()?, package)?;
            Ok(ReadingPreferences::load(&directory)?)
        };
        read().map_err(|error| {
            self.translation_sources_error(
                "reading_load",
                error.as_ref(),
                "读取翻译阅读设置失败，请重新选择配色。",
                previous_message,
            )
        })
    }

    fn write_translation_preferences(
        &self,
        package: &InstalledPackage,
        save: impl FnOnce(&Path) -> io::Result<()>,
    ) -> CatalogResult<()> {
        let mut db = self.connection()?;
        // Keep the installed generation stable until the atomic file replacement completes.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        upgrade::require_idle(&tx, TRANSLATION_PLUGIN)?;
        let (directory, _guards) = self.installed_standard_data(&tx, package)?;
        save(&directory)?;
        Ok(())
    }

    pub(crate) fn save_translation_sources(
        &self,
        package: &InstalledPackage,
        sources: Sources,
    ) -> Result<(), String> {
        self.write_translation_preferences(package, |directory| {
            sources.save_for(directory, package.uses_public_translation_sources())
        })
        .map_err(|error| {
            self.translation_sources_error("save", error.as_ref(), "保存翻译来源失败。", None)
        })
    }

    pub(crate) fn save_translation_reading(
        &self,
        package: &InstalledPackage,
        preferences: ReadingPreferences,
    ) -> Result<(), String> {
        self.write_translation_preferences(package, |directory| preferences.save(directory))
            .map_err(|error| {
                self.translation_sources_error(
                    "reading_save",
                    error.as_ref(),
                    "保存翻译阅读设置失败。",
                    None,
                )
            })
    }
}
