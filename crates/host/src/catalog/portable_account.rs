//! The owner proof authenticates previous grants, never access to ordinary data.
use super::{Catalog, CatalogResult, Manifest, package_files};
use crate::{installation, platform_log, private_data};
use rusqlite::{TransactionBehavior, params, types::ValueRef};

const PROOF: &[u8] = b"LesPortal ZIP profile owner v1";

pub(super) fn readable(value: ValueRef<'_>) -> bool {
    let Ok(bytes) = value.as_blob() else {
        return false;
    };
    let Ok(mut clear) = private_data::open(bytes) else {
        return false;
    };
    let available = !clear.is_empty();
    clear.fill(0);
    available
}

impl Catalog {
    pub(super) fn prepare_portable(&mut self) -> CatalogResult<()> {
        let mut notices = Vec::new();
        let marker = self.platform_dir().join("zip-owner.bin");
        let present = marker.try_exists()?;
        let known = present
            && private_data::open(&installation::read_profile_file(&marker)?)
                .is_ok_and(|bytes| bytes == PROOF);
        if !known {
            // Commit revocation first. An interrupted marker update may repeat
            // this check but can never leave the next account with old grants.
            let reset = self.reset_portable_grants()?;
            if present || reset {
                platform_log::record("portable_grants_reset", None, None);
                notices.push(
                    "请在本机重新确认后台、高权限窗口和模拟复制设置。无法读取的密钥已保留，请按提示重填。",
                );
            }
            if let Err(e) = private_data::seal(PROOF)
                .and_then(|bytes| installation::atomic_write(&marker, &bytes))
            {
                platform_log::record("portable_owner_save", None, e.raw_os_error());
                notices.push("未能记录当前账户，下次启动会重新核对授权。");
            }
        }
        if self.relocate_clipboard().is_err() {
            platform_log::record("clipboard_relocate", None, None);
            notices.push("部分剪贴板录屏路径未能更新，请退出后重试。");
        }
        if !notices.is_empty() {
            self.portable_notice = Some(notices.join(" "));
        }
        Ok(())
    }

    fn reset_portable_grants(&self) -> CatalogResult<bool> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut changes = tx.execute("DELETE FROM ai_background", [])?;
        changes += tx.execute(
            "UPDATE desktop_preferences SET value='false'
             WHERE name IN ('elevated_wheel','selection_copy') AND value='true'",
            [],
        )?;
        // Keep the current values and any pending rollback snapshot in sync.
        changes += tx.execute(
            "UPDATE plugin_settings SET trusted_hash=NULL,trusted_source=NULL WHERE sealed IS NOT NULL",
            [],
        )?;
        tx.execute(
            "UPDATE upgrade_settings SET trusted_hash=NULL,trusted_source=NULL
             WHERE sealed IS NOT NULL AND operation IN (SELECT operation FROM upgrade_operations
               WHERE phase NOT IN ('committed','rolled_back'))",
            [],
        )?;

        let installed = tx
            .prepare(
                "SELECT plugin_id,content_hash,manifest FROM installations WHERE state='installed'",
            )?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // The library's official_content table travelled with the files. Use
        // the signed catalog and verify the installed bytes, even if the
        // redundant ZIP is gone. A failed check never authorizes autostart.
        let signed = crate::official::bundled().unwrap_or_default();
        for (id, hash, bytes) in installed {
            let manifest = Manifest::parse(&bytes).ok();
            let managed = manifest.as_ref().is_some_and(|m| m.runtime.is_some());
            if managed
                && !manifest
                    .as_ref()
                    .is_some_and(|m| m.roles.iter().any(|role| role == "backgroundServices"))
            {
                continue;
            }
            if signed
                .iter()
                .any(|entry| entry.plugin_id == id && entry.content_hash == hash)
                && package_files::verified_program(&self.packages, &bytes, &hash)
                    .is_ok_and(|(_, m, _)| m.plugin_id == id)
            {
                continue;
            }
            if managed {
                changes += tx.execute(
                    "INSERT INTO runtime_choices(plugin_id,choice_key,choice_value,trusted_hash)
                     VALUES(?1,'background','false',?2) ON CONFLICT(plugin_id,choice_key)
                     DO UPDATE SET choice_value='false',trusted_hash=excluded.trusted_hash
                     WHERE choice_value!='false'",
                    params![id, hash],
                )?;
            } else {
                // Older plugins without a runtime policy start on enable.
                changes += tx.execute(
                    "UPDATE installations SET enabled=0 WHERE plugin_id=?1 AND enabled=1",
                    [&id],
                )?;
                changes += tx.execute(
                    "UPDATE upgrade_operations SET was_enabled=0 WHERE plugin_id=?1
                     AND was_enabled=1 AND phase NOT IN ('committed','rolled_back')",
                    [&id],
                )?;
            }
        }
        tx.commit()?;
        Ok(changes != 0)
    }
}
