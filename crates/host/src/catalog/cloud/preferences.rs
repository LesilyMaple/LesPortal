//! Host-owned plugin settings. Never walk a plugin data directory or export a whole settings map.
use super::{Catalog, INVALID, Item, Package, item, read_error, write_error};
use lesportal_protocol::{PluginSetting, TRANSLATION_PLUGIN};
use lesportal_translation_preferences::ReadingPreferences;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

const PREVIEW: &str = "org.lesportal.quick-preview";
const SEARCH: &str = "org.lesportal.smart-search";
const PRIVATE: &str = "本机保留了自定义或受保护的设置，请先在插件中核对。";

fn allowed(owner: &str, key: &str) -> bool {
    match owner {
        // The Explorer and desktop activation flags stay local.
        PREVIEW => matches!(
            key,
            "images"
                | "audio"
                | "video"
                | "archives"
                | "pdf"
                | "office"
                | "text"
                | "markdown"
                | "close-on-blur"
                | "auto-size"
                | "keep-size"
        ),
        SEARCH => key == "engine",
        _ => false,
    }
}

fn builtin_engine(value: &str) -> Option<&'static str> {
    match value.trim() {
        v if v == "百度" || v.eq_ignore_ascii_case("baidu") => Some("百度"),
        v if v == "必应" || v.eq_ignore_ascii_case("bing") => Some("必应"),
        v if v.eq_ignore_ascii_case("google") => Some("Google"),
        _ => None,
    }
}

fn project(owner: &str, field: &PluginSetting, value: &Value) -> Option<Item> {
    if !allowed(owner, &field.key)
        || field.schema.has_sensitive_fields()
        || field.schema.validate(value).is_err()
    {
        return None;
    }
    let (label, value) = match owner {
        PREVIEW => (field.title.clone(), Value::Bool(value.as_bool()?)),
        SEARCH => {
            // Do not pass through URLs, even if they happen to target a built-in provider.
            let name = builtin_engine(value.as_str()?)?;
            (format!("搜索引擎 · {name}"), Value::String(name.into()))
        }
        _ => return None,
    };
    Some(item(owner, "preferences", &field.key, &label, value))
}

enum Current {
    Missing,
    Portable(Item),
    Private,
}

fn current(db: &Connection, owner: &str, field: &PluginSetting) -> Result<Current, String> {
    let stored: Option<Option<String>> = db
        .query_row(
            "SELECT CASE WHEN sealed IS NULL THEN plain_json END FROM plugin_settings
         WHERE plugin_id=?1 AND setting_key=?2",
            params![owner, field.key],
            |row| row.get(0),
        )
        .optional()
        .map_err(read_error)?;
    let value = match stored {
        Some(Some(raw)) => serde_json::from_str::<Value>(&raw).ok(),
        Some(None) => None,
        None if field.default.is_none() => return Ok(Current::Missing),
        None => field.default.clone(),
    };
    Ok(value
        .as_ref()
        .and_then(|v| project(owner, field, v))
        .map_or(Current::Private, Current::Portable))
}

pub(super) fn collect(
    catalog: &Catalog,
    db: &Connection,
    package: &Package,
    out: &mut Vec<Item>,
) -> Result<(), String> {
    let owner = package.manifest.plugin_id.as_str();
    if owner == TRANSLATION_PLUGIN {
        let installed = package.installed(db)?;
        if installed.supports_translation_reading() {
            let prefs = reading(catalog, db, &installed)?;
            out.extend(reading_items(prefs));
        }
        return Ok(());
    }
    for field in &package.manifest.settings {
        if allowed(owner, &field.key)
            && !field.schema.has_sensitive_fields()
            && let Current::Portable(entry) = current(db, owner, field)?
        {
            out.push(entry);
        }
    }
    Ok(())
}

pub(super) fn process(catalog: &Catalog, entry: &Item, apply: bool) -> Result<(), String> {
    let owner = entry.owner.as_str();
    if owner != TRANSLATION_PLUGIN && !allowed(owner, &entry.id) {
        return Err(INVALID.into());
    }
    let db = catalog.connection().map_err(read_error)?;
    let package = Package::get(&db, owner)?;
    if !package.enabled {
        return Err("插件已停用，偏好同步已暂停。".into());
    }
    if owner == TRANSLATION_PLUGIN {
        let installed = package.installed(&db)?;
        if !installed.supports_translation_reading() {
            return Err("请先更新翻译插件以支持阅读偏好。".into());
        }
        let before = reading(catalog, &db, &installed)?;
        let mut next = before;
        match entry.id.as_str() {
            "palette" => {
                next.palette = serde_json::from_value(entry.value.clone()).map_err(|_| INVALID)?
            }
            "focus" => next.focus = entry.value.as_bool().ok_or(INVALID)?,
            _ => return Err(INVALID.into()),
        }
        if !reading_items(next).contains(entry) {
            return Err(INVALID.into());
        }
        if apply && before != next {
            catalog
                .save_translation_reading(&installed, next)
                .map_err(write_error)?;
        }
        return Ok(());
    }
    let field = package
        .manifest
        .settings
        .iter()
        .find(|f| f.key == entry.id)
        .ok_or(INVALID)?;
    if project(owner, field, &entry.value).as_ref() != Some(entry) {
        return Err(INVALID.into());
    }
    match current(&db, owner, field)? {
        Current::Private => return Err(PRIVATE.into()),
        Current::Portable(local) if local == *entry => return Ok(()),
        _ => {}
    }
    if apply {
        catalog
            .save_setting(
                owner,
                &package.hash,
                &package.source,
                &field.key,
                &entry.value,
            )
            .map_err(write_error)?;
    }
    Ok(())
}

// Reading preferences are Host-managed and separate from translation providers and history.
fn reading(
    catalog: &Catalog,
    db: &Connection,
    package: &crate::catalog::InstalledPackage,
) -> Result<ReadingPreferences, String> {
    let (directory, _guards) = catalog
        .installed_standard_data(db, package)
        .map_err(read_error)?;
    ReadingPreferences::load(&directory).map_err(read_error)
}

fn reading_items(prefs: ReadingPreferences) -> [Item; 2] {
    [
        item(
            TRANSLATION_PLUGIN,
            "preferences",
            "palette",
            "阅读配色",
            json!(prefs.palette),
        ),
        item(
            TRANSLATION_PLUGIN,
            "preferences",
            "focus",
            "专注阅读",
            json!(prefs.focus),
        ),
    ]
}
