use super::{Catalog, CatalogResult, InstalledPackage, upgrade};
use crate::platform_log;
use lesportal_recording_tool::{Ffmpeg, FfmpegSettings, ToolError};
use rusqlite::TransactionBehavior;
use std::{error::Error, io, sync::Arc};

impl InstalledPackage {
    pub(crate) fn supports_recording_settings(&self) -> bool {
        // Earlier stages share the same ID. Only the fourth stage since
        // 0.4.14 reads a user-selected FFmpeg from recording-tool.json.
        self.manifest.plugin_id == "org.lesportal.screenshot"
            && semver::Version::parse(&self.manifest.version)
                .is_ok_and(|v| v.major == 0 && v.minor == 4 && v.patch >= 14 && v.pre.is_empty())
    }
}

fn data_error(error: Box<dyn Error + Send + Sync>) -> String {
    let code = error
        .downcast_ref::<io::Error>()
        .and_then(io::Error::raw_os_error);
    platform_log::record("FFMPEG_DATA_FAILED", None, code);
    "无法访问录屏设置，请检查截图插件状态和数据目录权限。".into()
}

fn tool_error(error: ToolError) -> String {
    platform_log::record_failure(error.code, &error.cause);
    error.message
}

impl Catalog {
    pub(crate) fn recording_tool(
        &self,
        package: &InstalledPackage,
    ) -> Result<Option<Arc<FfmpegSettings>>, String> {
        let (directory, _guards) = self
            .connection()
            .and_then(|db| self.installed_standard_data(&db, package))
            .map_err(data_error)?;
        FfmpegSettings::read(&directory)
            .map(|settings| settings.map(Arc::new))
            .map_err(tool_error)
    }

    pub(crate) fn save_recording_tool(
        &self,
        package: &InstalledPackage,
        tool: &Ffmpeg,
    ) -> Result<(), String> {
        let write = || -> CatalogResult<_> {
            let mut db = self.connection()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            upgrade::require_idle(&tx, &package.manifest.plugin_id)?;
            let (directory, _guards) = self.installed_standard_data(&tx, package)?;
            Ok(tool.save(&directory))
        };
        write().map_err(data_error)?.map_err(tool_error)
    }
}
