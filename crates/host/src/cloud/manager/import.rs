use super::{AGAIN, Manager, STATE, capture, local};
use crate::{
    catalog::Catalog,
    cloud::{Config, Items, Result, Row, exchange::Space},
};
use std::collections::BTreeSet;

impl Manager {
    pub(super) fn inspect(&mut self, catalog: &Catalog, items: Items, before: Items) {
        self.previous_rows = std::mem::take(&mut self.view.rows);
        let config = Config::default();
        self.view.rows = items
            .values()
            .map(|item| {
                let mut row = config.scope(item).0;
                row.selected = false;
                if let Err(reason) = catalog.check_cloud_item(item) {
                    row.status = reason;
                    row.blocked = true;
                } else {
                    row.status = match before.get(&row.key) {
                        Some(v) if v.hash() == item.hash() => "已一致",
                        Some(_) => "将替换本机版本",
                        None => "将添加到本机",
                    }
                    .into();
                }
                row
            })
            .collect();
        self.view.rows.sort_by(|a, b| a.group.cmp(&b.group));
        self.view.restoring = true;
        self.view.status = "备份已解密，请选择需要恢复的条目。".into();
        self.restore = Some((items, before));
    }

    pub(super) fn inspect_versions(
        &mut self,
        catalog: &Catalog,
        versions: Vec<(String, String, crate::cloud::Item)>,
        before: Items,
    ) {
        self.previous_rows = std::mem::take(&mut self.view.rows);
        let mut items = Items::new();
        for (id, label, item) in versions {
            let mut row = self.view.config.scope(&item).0;
            row.selected = false;
            row.key = id.clone();
            row.label = format!("{label} · {}", item.label);
            if let Err(reason) = catalog.check_cloud_item(&item) {
                row.blocked = true;
                row.status = reason;
            } else {
                row.status = if before.get(&item.key()) == Some(&item) {
                    "与本机一致".into()
                } else {
                    let summary = item.value.to_string();
                    summary.chars().take(160).collect()
                };
            }
            self.view.rows.push(row);
            items.insert(id, item);
        }
        self.view.restoring = true;
        self.view.versions = true;
        self.view.status = "列出当前版本和近 30 天的历史，最多 128 项。时间仅供参考。".into();
        self.restore = Some((items, before));
    }

    pub(super) fn close_restore(&mut self) {
        self.restore = None;
        self.view.versions = false;
        self.view.restoring = false;
        self.view.rows = std::mem::take(&mut self.previous_rows);
    }

    pub(super) fn restore_selected(
        &mut self,
        catalog: &Catalog,
        keys: BTreeSet<String>,
    ) -> Result<()> {
        let (items, before) = self.restore.as_ref().ok_or(AGAIN)?;
        if keys.is_empty()
            || self.view.versions && keys.len() != 1
            || *before != capture(catalog)?
            || keys.iter().any(|k| !items.contains_key(k))
            || self
                .view
                .rows
                .iter()
                .any(|r| r.blocked && keys.contains(&r.key))
        {
            return Err(AGAIN.into());
        }
        let selected = items
            .iter()
            .filter(|(k, _)| keys.contains(*k))
            .map(|(_, v)| (v.key(), v.clone()))
            .collect();
        let mut rows: Vec<Row> = self
            .view
            .rows
            .iter()
            .filter(|r| keys.contains(&r.key))
            .cloned()
            .collect();
        for row in &mut rows {
            row.key = items[&row.key].key();
        }
        let (n, skipped) = self.import(catalog, &before.clone(), &selected, &mut rows, None)?;
        self.close_restore();
        self.view.error = skipped > 0;
        self.view.status = format!("已恢复 {n} 项，跳过 {skipped} 项。");
        Ok(())
    }

    pub(super) fn import(
        &mut self,
        catalog: &Catalog,
        before: &Items,
        items: &Items,
        rows: &mut [Row],
        mut space: Option<&mut Space>,
    ) -> Result<(usize, usize)> {
        let mut applied = 0;
        if !items.is_empty() {
            let now = capture(catalog)?;
            let dir = self.dir.as_ref().ok_or(STATE)?;
            local::save(dir, "before-import.bin", &(dir, &now))?;
            self.view.has_checkpoint = true;
            for row in rows.iter_mut() {
                let Some(item) = items.get(&row.key) else {
                    continue;
                };
                let result = if now.get(&row.key) != before.get(&row.key) {
                    Err("本机内容已变化，请重新预览。".into())
                } else {
                    catalog
                        .check_cloud_item(item)
                        .and_then(|_| catalog.apply_cloud_item(item))
                };
                match result {
                    Ok(()) => {
                        if let Some(space) = space.as_deref_mut() {
                            space.accept(&row.key, item.hash());
                        }
                        self.imported = true;
                        applied += 1;
                        row.status = "已应用".into();
                        row.conflict = false;
                    }
                    Err(reason) => {
                        row.status = reason;
                        row.blocked = true;
                    }
                }
            }
        }
        let skipped = if space.is_some() {
            rows.iter()
                .filter(|r| {
                    r.conflict
                        || r.blocked
                        || r.status.starts_with("需要重新")
                        || r.status.starts_with("新增插件")
                })
                .count()
        } else {
            items.len() - applied
        };
        Ok((applied, skipped))
    }
}
