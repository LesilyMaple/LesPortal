use super::{
    Catalog, CatalogResult, WheelAppearance, WheelIcon, WheelLayout, WheelRevisionConflict,
    WheelSlotChange,
};
use rusqlite::{Connection, TransactionBehavior, params};
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::catalog) fn migrate_appearance(db: &Connection) -> CatalogResult<()> {
    db.execute_batch(
        "CREATE TABLE wheel_slot_appearance(
            source TEXT NOT NULL, slot INTEGER NOT NULL, title TEXT, builtin_icon TEXT, png BLOB,
            PRIMARY KEY(source,slot),
            FOREIGN KEY(source,slot) REFERENCES wheel_slots(source,slot) ON DELETE CASCADE,
            CHECK(builtin_icon IS NULL OR png IS NULL),
            CHECK(title IS NOT NULL OR builtin_icon IS NOT NULL OR png IS NOT NULL));
         PRAGMA user_version=16;",
    )?;
    Ok(())
}

pub(super) fn load_appearances(
    db: &Connection,
) -> CatalogResult<BTreeMap<String, BTreeMap<u8, WheelAppearance>>> {
    let mut result = BTreeMap::<String, BTreeMap<u8, WheelAppearance>>::new();
    let mut query =
        db.prepare("SELECT source,slot,title,builtin_icon,png FROM wheel_slot_appearance")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let icon = match row.get::<_, Option<String>>(3)? {
            Some(name) => Some(WheelIcon::Builtin(name)),
            None => row
                .get::<_, Option<Vec<u8>>>(4)?
                .map(|bytes| WheelIcon::Uploaded(bytes.into())),
        };
        result.entry(row.get(0)?).or_default().insert(
            row.get(1)?,
            WheelAppearance {
                title: row.get(2)?,
                icon,
                ..Default::default()
            },
        );
    }
    let mut styles = db.prepare("SELECT source,slot,style FROM wheel_slot_style_v1")?;
    let mut rows = styles.query([])?;
    while let Some(row) = rows.next()? {
        let style = crate::catalog::icons::read_style(row.get(2)?);
        result
            .entry(row.get(0)?)
            .or_default()
            .entry(row.get(1)?)
            .or_default()
            .style = style;
    }
    Ok(result)
}

pub(super) fn write_appearance(
    db: &Connection,
    source: &str,
    slot: u8,
    appearance: &WheelAppearance,
) -> CatalogResult<()> {
    if appearance
        .title
        .as_ref()
        .is_some_and(|title| title.trim().is_empty())
    {
        return Err("请输入标题".into());
    }
    if !appearance.style.is_default() {
        appearance.style.validate()?;
        db.execute(
            "INSERT INTO wheel_slot_style_v1(source,slot,style) VALUES(?1,?2,?3)",
            params![source, slot, serde_json::to_string(&appearance.style)?],
        )?;
    }
    let (builtin, png) = match &appearance.icon {
        Some(WheelIcon::Builtin(name)) => (Some(name.as_str()), None),
        Some(WheelIcon::Uploaded(bytes)) => (None, Some(bytes.as_ref())),
        None if appearance.title.is_none() => return Ok(()),
        None => (None, None),
    };
    db.execute(
        "INSERT INTO wheel_slot_appearance(source,slot,title,builtin_icon,png) VALUES(?1,?2,?3,?4,?5)",
        params![source, slot, appearance.title, builtin, png],
    )?;
    Ok(())
}

impl Catalog {
    /// Compare both ownership and inherited content under the same write lock as the changes.
    /// Read-only inputs (e.g. the source of a copy) belong to `checked` too.
    #[cfg(test)]
    pub(crate) fn save_wheel_slots(
        &self,
        base: &WheelLayout,
        source: &str,
        checked: &[u8],
        changes: &[WheelSlotChange],
    ) -> CatalogResult<WheelLayout> {
        self.save_wheel_slots_with_history(base, source, checked, changes, None)
    }

    pub(crate) fn save_wheel_slots_with_history(
        &self,
        base: &WheelLayout,
        source: &str,
        checked: &[u8],
        changes: &[WheelSlotChange],
        history: Option<&lesportal_ui::IconHistory>,
    ) -> CatalogResult<WheelLayout> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = Self::read_wheel_layout(&tx)?;
        if base.scene(source).is_none() || current.scene(source).is_none() {
            return Err(WheelRevisionConflict.into());
        }
        let changed: BTreeSet<_> = changes.iter().map(|c| c.slot).collect();
        if changed.len() != changes.len() {
            return Err("同一次操作不能重复写入同一个轮盘位置。".into());
        }
        for &slot in changed.iter().chain(checked) {
            if slot >= 24 {
                return Err("无效的轮盘位置。".into());
            }
            if base.slots.get(source).and_then(|s| s.get(&slot))
                != current.slots.get(source).and_then(|s| s.get(&slot))
                || base.effective_slot(source, slot) != current.effective_slot(source, slot)
            {
                return Err(WheelRevisionConflict.into());
            }
        }
        let mut dirty = false;
        for change in changes {
            let slot = change.slot;
            let local = current.slots.get(source).and_then(|s| s.get(&slot));
            match &change.value {
                None if local.is_none() => continue,
                Some(value)
                    if matches!(local, Some(Some(_)))
                        && current.effective_slot(source, slot).as_ref() == Some(value) =>
                {
                    continue;
                }
                _ => {}
            }
            // Also clears the previous presentation and any owned bitmap through the foreign key.
            tx.execute(
                "DELETE FROM wheel_slots WHERE source=?1 AND slot=?2",
                params![source, slot],
            )?;
            if let Some(value) = &change.value {
                let binding = &value.binding;
                tx.execute(
                    "INSERT INTO wheel_slots(source,slot,plugin_id,action_id,config_id,contract)
                     VALUES(?1,?2,?3,?4,?5,?6)",
                    params![
                        source,
                        slot,
                        binding.target.plugin,
                        binding.target.action,
                        binding.target.config,
                        binding.contract
                    ],
                )?;
                write_appearance(&tx, source, slot, &value.appearance)?;
            }
            dirty = true;
        }
        let layout = if dirty {
            if let Some(history) = history {
                crate::catalog::icons::save_history(&tx, history)?;
            }
            tx.execute(
                "UPDATE wheel_revision SET revision=revision+1 WHERE singleton=1",
                [],
            )?;
            Self::read_wheel_layout(&tx)?
        } else {
            current
        };
        tx.commit()?;
        Ok(layout)
    }
}
