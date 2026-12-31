//! Explicit projections only. No serialized installation, launcher entry, named configuration,
//! invocation contract (which includes the local source), or private plugin store goes on the wire.
mod actions;
mod platform;
mod preferences;

use super::{Catalog, InstalledPackage, installed, upgrade};
use crate::cloud::Item;
use lesportal_protocol::Manifest;
use rusqlite::Connection;
use serde_json::Value;
use std::collections::BTreeMap;

const HOST: &str = "host";
const INVALID: &str = "同步条目的类型、标识或内容不受支持。";
const MISSING: &str = "请先在本机安装对应的官方插件并核对版本。";

fn read_error<E>(_: E) -> String {
    "无法读取本机同步条目，请稍后重试。".into()
}

fn write_error<E>(_: E) -> String {
    "本机配置已变化或暂时无法写入，请重新预览。".into()
}

fn item(owner: &str, category: &str, id: &str, label: &str, value: Value) -> Item {
    Item {
        owner: owner.into(),
        category: category.into(),
        id: id.into(),
        label: label.into(),
        value,
    }
}

/// Match the official catalog by content, ID and version, including verified local ZIPs.
/// Do not read action parameters or account-protected settings to build the inventory.
struct Package {
    manifest: Manifest,
    hash: String,
    source: String,
    enabled: bool,
}

impl Package {
    fn load(db: &Connection, plugin: Option<&str>) -> Result<BTreeMap<String, Self>, String> {
        let mut query = db
            .prepare(
                "SELECT i.plugin_id,i.manifest,i.content_hash,i.source,i.enabled,c.version
             FROM installations i JOIN official_content c
             ON c.plugin_id=i.plugin_id AND c.content_hash=i.content_hash
             WHERE i.state='installed' AND (?1 IS NULL OR i.plugin_id=?1)
             ORDER BY i.plugin_id",
            )
            .map_err(read_error)?;
        let mut rows = query.query([plugin]).map_err(read_error)?;
        let mut packages = BTreeMap::new();
        while let Some(row) = rows.next().map_err(read_error)? {
            let id: String = row.get(0).map_err(read_error)?;
            let bytes: Vec<u8> = row.get(1).map_err(read_error)?;
            let manifest = Manifest::parse(&bytes).map_err(read_error)?;
            if manifest.plugin_id != id
                || manifest.version != row.get::<_, String>(5).map_err(read_error)?
            {
                return Err(MISSING.into());
            }
            upgrade::require_idle(db, &id).map_err(|_| "插件正在升级或恢复，请稍后重试。")?;
            packages.insert(
                id,
                Self {
                    manifest,
                    hash: row.get(2).map_err(read_error)?,
                    source: row.get(3).map_err(read_error)?,
                    enabled: row.get(4).map_err(read_error)?,
                },
            );
        }
        Ok(packages)
    }

    fn get(db: &Connection, plugin: &str) -> Result<Self, String> {
        Self::load(db, Some(plugin))?
            .remove(plugin)
            .ok_or_else(|| MISSING.into())
    }

    fn installed(&self, db: &Connection) -> Result<InstalledPackage, String> {
        let package = installed(db, &self.manifest.plugin_id).map_err(read_error)?;
        if package.content_hash != self.hash
            || package.source != self.source
            || !package.enabled
            || package.pending_uninstall.is_some()
        {
            return Err(MISSING.into());
        }
        Ok(package)
    }

    fn inventory_item(&self) -> Item {
        item(
            HOST,
            "plugins",
            &self.manifest.plugin_id,
            &self.manifest.name,
            Value::String(self.manifest.version.clone()),
        )
    }
}

impl Catalog {
    pub(crate) fn cloud_items(&self) -> Result<Vec<Item>, String> {
        let db = self.connection().map_err(read_error)?;
        let packages = Package::load(&db, None)?;
        let mut items = Vec::new();
        platform::collect(self, &db, &mut items)?;
        for package in packages.values() {
            items.push(package.inventory_item());
            if package.enabled {
                preferences::collect(self, &db, package, &mut items)?;
            }
        }
        actions::collect(self, &packages, &mut items)?;
        Ok(items)
    }

    pub(crate) fn check_cloud_item(&self, item: &Item) -> Result<(), String> {
        self.process_cloud_item(item, false)
    }

    pub(crate) fn apply_cloud_item(&self, item: &Item) -> Result<(), String> {
        self.process_cloud_item(item, true)
    }

    // Preview and commit re-resolve the local dependency and use the same validation path.
    fn process_cloud_item(&self, item: &Item, apply: bool) -> Result<(), String> {
        match (
            item.owner.as_str(),
            item.category.as_str(),
            item.id.as_str(),
        ) {
            (HOST, "appearance" | "panel", _) | (HOST, "shortcuts", "panel") => {
                platform::process(self, item, apply)
            }
            (HOST, "favorites" | "icons" | "wheel" | "shortcuts", _) => {
                actions::process(self, item, apply)
            }
            (HOST, "plugins", id) => {
                // An installation list is a checklist only. Never install, update or enable.
                let db = self.connection().map_err(read_error)?;
                if Package::get(&db, id)?.inventory_item() != *item {
                    return Err(MISSING.into());
                }
                Ok(())
            }
            (_, "preferences", _) => preferences::process(self, item, apply),
            _ => Err(INVALID.into()),
        }
    }
}
