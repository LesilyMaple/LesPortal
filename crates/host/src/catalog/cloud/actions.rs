//! References to public, unconfigured actions. A binding must not carry a named
//! configuration, user-defined title, command, script, application name or source path.
use super::{Catalog, HOST, INVALID, Item, Package, item, read_error, write_error};
use crate::{
    catalog::{
        EntrypointPreferences, TargetId,
        wheel::{
            DESKTOP_SCENE, TASKBAR_SCENE, WheelAppearance, WheelBinding, WheelSlot, WheelSlotChange,
        },
    },
    desktop::{self, KeyUse},
};
use lesportal_protocol::{ActionEntrypoint, SCRIPT_PLUGIN};
use lesportal_ui::{IconAppearance, ScriptIcon};
use serde_json::json;
use std::collections::BTreeMap;

const SCENES: [(&str, &str, &str); 3] = [
    ("", "global", "全局"),
    (DESKTOP_SCENE, "desktop", "桌面"),
    (TASKBAR_SCENE, "taskbar", "任务栏"),
];
const OCCUPIED: &str = "本机已保留其他绑定或自定义内容，请先在本机调整。";

enum Kind {
    Favorite,
    Icon(IconAppearance),
    Shortcut(String),
    Wheel(&'static str, u8),
}

fn manual_icon(icon: &IconAppearance) -> ScriptIcon {
    ScriptIcon {
        choice: icon.choice.clone(),
        style: icon.style,
        ..Default::default()
    }
}

fn plain_icon(icon: &ScriptIcon) -> bool {
    icon.automatic.is_none() && icon.source_icon.is_none() && icon.fallback.is_none()
}

// Rendering again at import time also validates the exact shape, label, target and contract.
// The stored invocation contract may include a path. Always use the manifest version alone.
fn project(
    package: &Package,
    disabled: &EntrypointPreferences,
    target: &TargetId,
    kind: &Kind,
) -> Result<Item, String> {
    if target.config.is_some()
        || target.plugin == SCRIPT_PLUGIN
        || package.manifest.plugin_id != target.plugin
    {
        return Err(INVALID.into());
    }
    let action = package
        .manifest
        .actions
        .iter()
        .find(|a| a.action_id == target.action && a.visibility == "public")
        .ok_or("当前插件版本没有对应的公开动作。")?;
    let entry = match kind {
        Kind::Favorite => Some(ActionEntrypoint::Palette),
        Kind::Icon(_) => None,
        Kind::Shortcut(_) => Some(ActionEntrypoint::Shortcut),
        Kind::Wheel(_, _) => Some(ActionEntrypoint::Wheel),
    };
    if !package.enabled
        || entry.is_some_and(|entry| {
            !action.supports_entrypoint(entry)
                || disabled
                    .get(target)
                    .is_some_and(|set| set.contains(entry.as_str()))
        })
    {
        return Err("请先在本机启用插件和对应的动作入口。".into());
    }
    let id = format!("{}/{}", target.plugin, target.action);
    let label = package.manifest.action_title(action);
    let mut value = json!({"target": id, "contract": action.contract_version});
    Ok(match kind {
        Kind::Favorite => item(HOST, "favorites", &id, label, value),
        Kind::Icon(icon) => {
            if *icon == IconAppearance::default() {
                return Err(INVALID.into());
            }
            manual_icon(icon).validate()?;
            value["icon"] = json!(icon);
            item(HOST, "icons", &id, label, value)
        }
        Kind::Shortcut(key) => {
            if desktop::parse_key(key, KeyUse::Action)?.0 != *key {
                return Err(INVALID.into());
            }
            value["key"] = json!(key);
            item(HOST, "shortcuts", &id, &format!("{key} · {label}"), value)
        }
        Kind::Wheel(source, slot) => {
            let (_, name, title) = SCENES
                .iter()
                .find(|(s, ..)| s == source && *slot < 24)
                .ok_or(INVALID)?;
            item(
                HOST,
                "wheel",
                &format!("{name}/{slot}"),
                &format!("{title}第 {} 槽 · {label}", slot + 1),
                value,
            )
        }
    })
}

pub(super) fn collect(
    catalog: &Catalog,
    packages: &BTreeMap<String, Package>,
    out: &mut Vec<Item>,
) -> Result<(), String> {
    let disabled = catalog.entrypoint_preferences().map_err(read_error)?;
    let mut add = |target: &TargetId, contract: Option<&str>, kind: Kind| {
        if let Some(package) = packages.get(&target.plugin)
            && let Ok(entry) = project(package, &disabled, target, &kind)
            && contract.is_none_or(|v| entry.value["contract"].as_str() == Some(v))
        {
            out.push(entry);
        }
    };
    for target in catalog.favorites().map_err(read_error)? {
        add(&target, None, Kind::Favorite);
    }
    for (target, icon) in catalog.icon_preferences().map_err(read_error)?.0 {
        if plain_icon(&icon) {
            add(
                &target,
                None,
                Kind::Icon(IconAppearance {
                    choice: icon.choice,
                    style: icon.style,
                }),
            );
        }
    }
    for binding in catalog.bindings().map_err(read_error)? {
        if binding.config.is_none() && !binding.use_saved {
            let target = TargetId::action(&binding.plugin, &binding.action);
            add(
                &target,
                Some(&binding.contract),
                Kind::Shortcut(binding.key),
            );
        }
    }
    let layout = catalog.wheel_layout().map_err(read_error)?;
    for (source, ..) in SCENES {
        if let Some(slots) = layout.slots.get(source) {
            for (&slot, binding) in slots {
                if let Some(binding) = binding {
                    add(
                        &binding.target,
                        Some(&binding.contract),
                        Kind::Wheel(source, slot),
                    );
                }
            }
        }
    }
    Ok(())
}

fn parse_kind(entry: &Item) -> Result<Kind, String> {
    Ok(match entry.category.as_str() {
        "favorites" => Kind::Favorite,
        "icons" => {
            Kind::Icon(serde_json::from_value(entry.value["icon"].clone()).map_err(|_| INVALID)?)
        }
        "shortcuts" => Kind::Shortcut(entry.value["key"].as_str().ok_or(INVALID)?.into()),
        "wheel" => {
            let (name, index) = entry.id.split_once('/').ok_or(INVALID)?;
            let &(source, ..) = SCENES.iter().find(|(_, n, _)| *n == name).ok_or(INVALID)?;
            Kind::Wheel(source, index.parse().map_err(|_| INVALID)?)
        }
        _ => return Err(INVALID.into()),
    })
}

pub(super) fn process(catalog: &Catalog, entry: &Item, apply: bool) -> Result<(), String> {
    let (plugin, action) = entry.value["target"]
        .as_str()
        .and_then(|s| s.split_once('/'))
        .ok_or(INVALID)?;
    let target = TargetId::action(plugin, action);
    let db = catalog.connection().map_err(read_error)?;
    let package = Package::get(&db, plugin)?;
    let disabled = catalog.entrypoint_preferences().map_err(read_error)?;
    let kind = parse_kind(entry)?;
    if project(&package, &disabled, &target, &kind)? != *entry {
        return Err("动作标识、标题或版本不一致，请核对本机插件。".into());
    }
    let contract = entry.value["contract"].as_str().ok_or(INVALID)?;
    match kind {
        Kind::Favorite => {
            if apply {
                catalog.favorite(&target, true).map_err(write_error)?;
            }
        }
        Kind::Icon(icon) => {
            let before = catalog
                .icon_preferences()
                .map_err(read_error)?
                .0
                .remove(&target)
                .unwrap_or_default();
            if !plain_icon(&before) {
                return Err(OCCUPIED.into());
            }
            if apply {
                let installed = package.installed(&db)?;
                catalog
                    .save_action_icon(&installed, &target, &before, &manual_icon(&icon), None)
                    .map_err(write_error)?;
            }
        }
        Kind::Shortcut(key) => {
            let bindings = catalog.bindings().map_err(read_error)?;
            let mut prefs = desktop::load_preferences(&db).map_err(read_error)?;
            prefs.resolve_navigation(&bindings);
            prefs.validate_plugin_chord(&key)?;
            for existing in &bindings {
                let same = existing.plugin == plugin
                    && existing.action == action
                    && existing.config.is_none();
                if (same && (existing.use_saved || existing.contract != contract))
                    || (!same && existing.key == key)
                {
                    return Err(OCCUPIED.into());
                }
            }
            if apply {
                if !bindings.iter().any(|b| b.key == key) {
                    let (_, mods, vk) = desktop::parse_key(&key, KeyUse::Action)?;
                    desktop::probe_system_chord(mods, vk)?;
                }
                catalog
                    .bind_action(plugin, action, contract, None, false, Some(&key))
                    .map_err(write_error)?;
            }
        }
        Kind::Wheel(source, slot) => {
            let layout = catalog.wheel_layout().map_err(read_error)?;
            if layout.scene(source).is_none() {
                return Err("本机缺少对应的内置轮盘场景。".into());
            }
            let mut appearance = WheelAppearance::default();
            if let Some(local) = layout.slots.get(source).and_then(|slots| slots.get(&slot)) {
                let Some(binding) = local else {
                    return Err(OCCUPIED.into());
                };
                // An unsupported local target was intentionally omitted from the preview.
                // Do not treat that absence as an empty slot.
                let previous = Package::get(&db, &binding.target.plugin).map_err(|_| OCCUPIED)?;
                let previous_item = project(
                    &previous,
                    &disabled,
                    &binding.target,
                    &Kind::Wheel(source, slot),
                )
                .map_err(|_| OCCUPIED)?;
                if previous_item.value["contract"].as_str() != Some(binding.contract.as_str()) {
                    return Err(OCCUPIED.into());
                }
                let current = layout.effective_slot(source, slot).ok_or(OCCUPIED)?;
                if binding.target == target {
                    appearance = current.appearance;
                } else if current.appearance != appearance {
                    return Err(OCCUPIED.into());
                }
            }
            if apply {
                let binding = WheelBinding {
                    target,
                    contract: contract.into(),
                };
                let change = WheelSlotChange {
                    slot,
                    value: Some(WheelSlot {
                        binding,
                        appearance,
                    }),
                };
                catalog
                    .save_wheel_slots_with_history(&layout, source, &[slot], &[change], None)
                    .map_err(write_error)?;
            }
        }
    }
    Ok(())
}
