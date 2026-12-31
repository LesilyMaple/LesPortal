//! The CLI shares the offline catalog with the Host, without linking GPUI.
use super::invalid;
use lesportal_protocol::Manifest;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    io::{self, Write},
};

const CATALOG: &str = include_str!("../../ui/resources/action-icons.json");
const FIELD: &str = "/extensions/lesportal.actionIcons";

fn catalog() -> io::Result<Vec<Value>> {
    serde_json::from_str(CATALOG).map_err(io::Error::other)
}

pub(super) fn list(query: &str) -> io::Result<()> {
    let query = query.trim().to_lowercase();
    let mut output = io::stdout().lock();
    for row in catalog()? {
        let fields =
            ["id", "name", "category", "keywords"].map(|key| row[key].as_str().unwrap_or_default());
        let searchable = fields.join(" ").to_lowercase();
        if query
            .split_whitespace()
            .all(|word| searchable.contains(word))
        {
            writeln!(output, "{}\t{}\t{}", fields[0], fields[1], fields[2])?;
        }
    }
    Ok(())
}

/// A mistyped suggestion is actionable at authoring time. Installed packages
/// still load on Hosts whose bundled catalog is older than the author's SDK.
pub(super) fn check(manifest: &Manifest) -> io::Result<()> {
    let public: BTreeSet<_> = manifest
        .actions
        .iter()
        .filter(|a| a.visibility == "public")
        .map(|a| a.action_id.as_str())
        .collect();
    if let Some(raw) = manifest.action_icons() {
        let assignments = raw.as_object().ok_or_else(|| {
            invalid(format!(
                "MANIFEST_INVALID {FIELD}：需要公开动作 ID 到内置图标 ID 的对象"
            ))
        })?;
        let catalog = catalog()?;
        let known: BTreeSet<_> = catalog
            .iter()
            .filter_map(|row| row["id"].as_str())
            .collect();
        for (id, value) in assignments {
            if !public.contains(id.as_str()) {
                return Err(invalid(format!(
                    "MANIFEST_INVALID {FIELD}/{id}：需要本插件的公开动作 ID"
                )));
            }
            if !value.as_str().is_some_and(|icon| known.contains(icon)) {
                return Err(invalid(format!(
                    "MANIFEST_INVALID {FIELD}/{id}：需要有效的内置图标 ID，请用 lesportal-sdk icons 查询"
                )));
            }
        }
    }
    if public.len() > 1 {
        let missing: Vec<_> = public
            .into_iter()
            .filter(|id| manifest.action_icon(id).is_none())
            .collect();
        if !missing.is_empty() {
            eprintln!(
                "提示：建议在 {FIELD} 中为以下公开动作补充默认图标，可用 lesportal-sdk icons 查询。{}",
                missing.join("、")
            );
        }
    }
    Ok(())
}
