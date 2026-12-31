use super::*;
use crate::catalog::{Catalog, TargetId};
use lesportal_protocol::{ActionEntrypoint, TRANSLATION_SOURCES};
use std::collections::BTreeSet;

#[test]
fn translation_upgrade_merges_shortcuts_and_entrypoints_once() -> CatalogResult<()> {
    const PACKAGE: &[u8] =
        include_bytes!("../../../../../plugins/translation/package/manifest.json");
    let accepted = Manifest::parse(PACKAGE)?;
    let mut previous = accepted.clone();
    previous.version = "0.3.1".into();
    previous
        .required_features
        .retain(|f| f != TRANSLATION_SOURCES);
    let mut youdao_action = previous.actions[0].clone();
    youdao_action.action_id = YOUDAO.into();
    previous.actions.push(youdao_action);

    let unified = TargetId::action(TRANSLATION_PLUGIN, UNIFIED);
    let youdao = TargetId::action(TRANSLATION_PLUGIN, YOUDAO);
    let ai_key = "Ctrl+Alt+A";
    let youdao_key = "Ctrl+Alt+Y";
    for (ai, legacy, expected_key) in [
        (Some(ai_key), Some(youdao_key), youdao_key),
        (Some(ai_key), None, ai_key),
        (None, Some(youdao_key), youdao_key),
    ] {
        let root = tempfile::tempdir()?;
        let catalog = Catalog::open(root.path())?;
        let mut db = catalog.connection()?;
        db.execute(
            "INSERT INTO installations(plugin_id,manifest,content_hash,source) VALUES(?1,?2,'old','local')",
            params![TRANSLATION_PLUGIN, serde_json::to_vec(&previous)?],
        )?;
        let old = catalog.list()?.pop().unwrap();
        catalog.bind_action(TRANSLATION_PLUGIN, UNIFIED, "1.0.0", None, false, ai)?;
        catalog.bind_action(TRANSLATION_PLUGIN, YOUDAO, "1.0.0", None, false, legacy)?;
        use ActionEntrypoint::{Palette, Shortcut, Wheel};
        for (target, entry) in [
            (&unified, Palette),
            (&youdao, Wheel),
            (&unified, Shortcut),
            (&youdao, Shortcut),
        ] {
            catalog.save_entrypoint(&old, target, entry, false)?;
        }

        let tx = db.transaction()?;
        tx.execute(
            "UPDATE installations SET manifest=?2,content_hash='new' WHERE plugin_id=?1",
            params![TRANSLATION_PLUGIN, PACKAGE],
        )?;
        on_upgrade(&tx, &old.manifest, &accepted)?;
        tx.commit()?;

        let bindings = catalog.bindings()?;
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].action, UNIFIED);
        assert_eq!(bindings[0].key, expected_key);
        let disabled = catalog.entrypoint_preferences()?;
        assert_eq!(disabled.len(), 1);
        assert_eq!(disabled[&unified], BTreeSet::from(["shortcut".to_owned()]));

        let current = catalog.list()?.pop().unwrap();
        catalog.save_entrypoint(&current, &unified, Wheel, false)?;
        drop(db);
        drop(catalog);
        let restarted = Catalog::open(root.path())?;
        assert_eq!(
            restarted.entrypoint_preferences()?[&unified],
            BTreeSet::from(["shortcut".to_owned(), "wheel".to_owned()])
        );
    }
    Ok(())
}
