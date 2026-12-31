use super::{Catalog, CatalogResult, TargetId};
use rusqlite::{Connection, TransactionBehavior, params};
use std::{collections::BTreeMap, sync::Arc};

mod scenes;
mod slots;
pub(crate) use scenes::{DESKTOP_SCENE, TASKBAR_SCENE, WheelApp, WheelScene};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct WheelBinding {
    pub target: TargetId,
    /// 保存绑定时的动作契约。次版本兼容时仍由调用服务验证当前输入。
    pub contract: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub(crate) enum WheelIcon {
    Builtin(String),
    /// A bounded, normalized PNG owned by the profile, independent of the import path.
    Uploaded(Arc<[u8]>),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct WheelAppearance {
    /// None follows the current action or named configuration title.
    pub title: Option<String>,
    pub icon: Option<WheelIcon>,
    pub style: lesportal_ui::IconStyle,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WheelSlot {
    pub binding: WheelBinding,
    pub appearance: WheelAppearance,
}

#[derive(Clone, Debug)]
pub(crate) struct WheelSlotChange {
    pub slot: u8,
    /// None deletes the local record, including legacy suppression records.
    pub value: Option<WheelSlot>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WheelLayout {
    pub revision: i64,
    /// 场景按列表顺序保存。槽位使用稳定的场景 id，与名称或关联程序无关。
    pub scenes: Vec<WheelScene>,
    /// 空键为全局。场景没有该槽位表示继承，有该槽且值为空表示显式清空。
    pub slots: BTreeMap<String, BTreeMap<u8, Option<WheelBinding>>>,
    appearances: BTreeMap<String, BTreeMap<u8, WheelAppearance>>,
}

#[derive(Debug)]
pub(crate) struct WheelRevisionConflict;

impl std::fmt::Display for WheelRevisionConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("生效轮盘已改变，请重新载入布局后再保存。")
    }
}

impl std::error::Error for WheelRevisionConflict {}

pub(crate) fn app_key(exe: &str) -> String {
    exe.trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_lowercase()
}

impl WheelLayout {
    // Mirror the committed cascade if a full reload failed. Only a database
    // read can supply the new revision for optimistic editing.
    pub(crate) fn forget_plugin(&mut self, id: &str) {
        for (source, slots) in &mut self.slots {
            slots.retain(|slot, binding| {
                if binding.as_ref().is_some_and(|b| b.target.plugin == id) {
                    if let Some(items) = self.appearances.get_mut(source) {
                        items.remove(slot);
                    }
                    return false;
                }
                true
            });
        }
        self.slots.retain(|_, slots| !slots.is_empty());
        self.appearances.retain(|_, items| !items.is_empty());
    }

    pub(crate) fn effective(&self, source: &str, slot: u8) -> (Option<&WheelBinding>, bool) {
        if !source.is_empty()
            && let Some(local) = self.slots.get(source).and_then(|slots| slots.get(&slot))
        {
            return (local.as_ref(), true);
        }
        (
            self.slots
                .get("")
                .and_then(|slots| slots.get(&slot))
                .and_then(Option::as_ref),
            false,
        )
    }

    // An inherited binding takes its appearance from the same global record.
    // A local empty slot suppresses both, even if the global slot is bound.
    pub(crate) fn effective_with_appearance(
        &self,
        source: &str,
        slot: u8,
    ) -> (Option<&WheelBinding>, bool, Option<&WheelAppearance>) {
        let (binding, local) = self.effective(source, slot);
        let appearance =
            binding.and_then(|_| self.appearance(if local { source } else { "" }, slot));
        (binding, local, appearance)
    }

    pub(crate) fn effective_slot(&self, source: &str, slot: u8) -> Option<WheelSlot> {
        let (binding, _, appearance) = self.effective_with_appearance(source, slot);
        Some(WheelSlot {
            binding: binding?.clone(),
            appearance: appearance.cloned().unwrap_or_default(),
        })
    }

    fn appearance(&self, source: &str, slot: u8) -> Option<&WheelAppearance> {
        self.appearances.get(source)?.get(&slot)
    }
}

pub(super) fn migrate(db: &Connection) -> CatalogResult<()> {
    db.execute_batch(
        "CREATE TABLE wheel_revision(
            singleton INTEGER PRIMARY KEY CHECK(singleton=1), revision INTEGER NOT NULL);
         INSERT INTO wheel_revision VALUES(1,0);
         CREATE TABLE wheel_slots(
            source TEXT NOT NULL, slot INTEGER NOT NULL CHECK(slot BETWEEN 0 AND 23),
            plugin_id TEXT REFERENCES installations(plugin_id) ON DELETE CASCADE,
            action_id TEXT, config_id TEXT, contract TEXT,
            PRIMARY KEY(source,slot),
            CHECK((plugin_id IS NULL AND action_id IS NULL AND config_id IS NULL AND contract IS NULL)
               OR (plugin_id IS NOT NULL AND action_id IS NOT NULL AND contract IS NOT NULL)));
         CREATE INDEX wheel_slot_owner ON wheel_slots(plugin_id);
         CREATE TRIGGER wheel_forget_plugin BEFORE DELETE ON installations
            WHEN EXISTS(SELECT 1 FROM wheel_slots WHERE plugin_id=OLD.plugin_id)
            BEGIN UPDATE wheel_revision SET revision=revision+1 WHERE singleton=1; END;
         PRAGMA user_version=7;"
    )?;
    Ok(())
}

pub(super) use scenes::migrate_scenes;
pub(super) use slots::migrate_appearance;

impl Catalog {
    pub(crate) fn wheel_layout(&self) -> CatalogResult<WheelLayout> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let layout = Self::read_wheel_layout(&tx)?;
        tx.commit()?;
        Ok(layout)
    }

    fn read_wheel_layout(tx: &Connection) -> CatalogResult<WheelLayout> {
        let mut layout = WheelLayout {
            revision: tx.query_row(
                "SELECT revision FROM wheel_revision WHERE singleton=1",
                [],
                |r| r.get(0),
            )?,
            scenes: scenes::load(tx)?,
            slots: BTreeMap::new(),
            appearances: slots::load_appearances(tx)?,
        };
        {
            let mut q = tx.prepare(
                "SELECT source,slot,plugin_id,action_id,config_id,contract FROM wheel_slots",
            )?;
            let mut rows = q.query([])?;
            while let Some(row) = rows.next()? {
                let binding = if let Some(plugin) = row.get::<_, Option<String>>(2)? {
                    Some(WheelBinding {
                        target: TargetId {
                            plugin,
                            action: row.get(3)?,
                            config: row.get(4)?,
                        },
                        contract: row.get(5)?,
                    })
                } else {
                    None
                };
                layout
                    .slots
                    .entry(row.get(0)?)
                    .or_default()
                    .insert(row.get(1)?, binding);
            }
        }
        Ok(layout)
    }

    pub(super) fn clear_config_slots(
        tx: &rusqlite::Transaction<'_>,
        target: &TargetId,
        expected_revision: i64,
    ) -> CatalogResult<Option<WheelLayout>> {
        let revision: i64 = tx.query_row(
            "SELECT revision FROM wheel_revision WHERE singleton=1",
            [],
            |r| r.get(0),
        )?;
        if revision != expected_revision {
            return Err(WheelRevisionConflict.into());
        }
        // Clear explicit slots like a manual clear, including slot presentation.
        // A later save to the legacy id must not reactivate deleted bindings.
        let cleared = tx.execute(
            "DELETE FROM wheel_slots WHERE plugin_id=?1 AND action_id=?2 AND config_id=?3",
            params![target.plugin, target.action, target.config],
        )?;
        if cleared == 0 {
            return Ok(None);
        }
        tx.execute(
            "UPDATE wheel_revision SET revision=revision+1 WHERE singleton=1",
            [],
        )?;
        Self::read_wheel_layout(tx).map(Some)
    }

    pub(crate) fn save_wheel(&self, layout: &WheelLayout) -> CatalogResult<i64> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.execute(
            "UPDATE wheel_revision SET revision=revision+1 WHERE singleton=1 AND revision=?1",
            [layout.revision],
        )? != 1
        {
            return Err(WheelRevisionConflict.into());
        }
        scenes::save(&tx, layout)?;
        tx.execute("DELETE FROM wheel_slots", [])?;
        {
            let mut write = tx.prepare("INSERT INTO wheel_slots(source,slot,plugin_id,action_id,config_id,contract) VALUES(?1,?2,?3,?4,?5,?6)")?;
            for (source, slots) in &layout.slots {
                if layout.scene(source).is_none() {
                    return Err("轮盘位置所属的场景已移除，请重新载入。".into());
                }
                for (&slot, binding) in slots {
                    let target = binding.as_ref().map(|b| &b.target);
                    write.execute(params![
                        source,
                        slot,
                        target.map(|t| &t.plugin),
                        target.map(|t| &t.action),
                        target.and_then(|t| t.config.as_deref()),
                        binding.as_ref().map(|b| &b.contract)
                    ])?;
                    if binding.is_some()
                        && let Some(appearance) = layout.appearance(source, slot)
                    {
                        slots::write_appearance(&tx, source, slot, appearance)?;
                    }
                }
            }
        }
        tx.commit()?;
        Ok(layout.revision + 1)
    }
}
