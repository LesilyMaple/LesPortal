use super::{Catalog, CatalogResult, TargetId};
use rusqlite::{Connection, TransactionBehavior, params};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct WheelBinding {
    pub target: TargetId,
    /// 保存绑定时的动作契约。次版本兼容时仍由调用服务验证当前输入。
    pub contract: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct WheelLayout {
    pub revision: i64,
    /// 空来源键为全局。应用没有该槽位表示继承，有该槽且值为空表示显式清空。
    pub slots: BTreeMap<String, BTreeMap<u8, Option<WheelBinding>>>,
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

impl Catalog {
    pub(crate) fn wheel_layout(&self) -> CatalogResult<WheelLayout> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let mut layout = WheelLayout {
            revision: tx.query_row(
                "SELECT revision FROM wheel_revision WHERE singleton=1",
                [],
                |r| r.get(0),
            )?,
            ..Default::default()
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
        tx.commit()?;
        Ok(layout)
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
        tx.execute("DELETE FROM wheel_slots", [])?;
        {
            let mut write = tx.prepare("INSERT INTO wheel_slots(source,slot,plugin_id,action_id,config_id,contract) VALUES(?1,?2,?3,?4,?5,?6)")?;
            for (source, slots) in &layout.slots {
                if source != &app_key(source) || source.chars().any(char::is_control) {
                    return Err("应用来源必须为规范的进程文件名。".into());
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
                }
            }
        }
        tx.commit()?;
        Ok(layout.revision + 1)
    }
}
