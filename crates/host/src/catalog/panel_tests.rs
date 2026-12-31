use super::activity::RiskPolicy;
use super::*;
use serde_json::json;

const MANIFEST: &[u8] = include_bytes!("../../../../examples/process-plugin/package/manifest.json");
const PLUGIN: &str = "org.lesportal.example";

#[test]
fn feedback_revocation_expiry_and_permanent_copy_receipts() -> CatalogResult<()> {
    use super::activity::{FeedbackChannel, FeedbackStatus, PolicyChange};
    let root = tempfile::tempdir()?;
    let catalog = Catalog::open(root.path())?;
    let db = catalog.connection()?;
    db.execute(
        "INSERT INTO installations(plugin_id,manifest,content_hash,source) VALUES(?1,?2,'example-hash','local')",
        params![PLUGIN, MANIFEST],
    )?;
    let packages = catalog.list()?;
    let policy = |change| catalog.set_activity_policy(PLUGIN, "example-hash", "local", &change);
    let permit = || -> CatalogResult<_> {
        Ok(catalog
            .activity_preferences(&packages)?
            .remove(PLUGIN)
            .unwrap()
            .permit)
    };
    assert!(!catalog.activity_preferences(&packages)?[PLUGIN].notify);
    catalog.set_feedback_mode(PLUGIN, "example-hash", "local", "copy")?;
    assert!(!catalog.activity_preferences(&packages)?[PLUGIN].notify);
    assert!(
        catalog
            .set_feedback_mode(PLUGIN, "older-hash", "local", "copy")
            .is_err()
    );
    assert!(
        catalog
            .set_feedback_mode(PLUGIN, "example-hash", "old-source", "copy")
            .is_err()
    );
    db.execute(
        "UPDATE installations SET content_hash='replacement' WHERE plugin_id=?1",
        [PLUGIN],
    )?;
    catalog.set_feedback_notify(PLUGIN, false)?;
    let replaced = catalog.activity_preferences(&catalog.list()?)?;
    assert_eq!(replaced[PLUGIN].feedback, "auto");
    assert!(!replaced[PLUGIN].notify);
    db.execute(
        "UPDATE installations SET content_hash='example-hash' WHERE plugin_id=?1",
        [PLUGIN],
    )?;
    catalog.set_feedback_notify(PLUGIN, true)?;
    let first = permit()?;
    assert!(first.present(|access| access.copy && access.notification) == Ok(true));
    catalog.set_feedback_notify(PLUGIN, false)?;
    catalog.set_feedback_notify(PLUGIN, true)?;
    policy(PolicyChange::Risk(RiskPolicy::Deny))?;
    policy(PolicyChange::Retention(1))?;
    assert!(first.present(|access| access.copy && !access.notification) == Ok(true));
    policy(PolicyChange::Risk(RiskPolicy::Confirm))?;
    policy(PolicyChange::Retention(0))?;
    catalog.set_feedback_mode(PLUGIN, "example-hash", "local", "task")?;
    assert!(first.present(|access| access.copy) == Ok(false));
    catalog.set_feedback_mode(PLUGIN, "example-hash", "local", "copy")?;
    assert!(first.present(|access| access.copy) == Ok(false));
    let second = permit()?;
    catalog.clear_history(PLUGIN, Default::default())?;
    assert!(
        second
            .present(|_| panic!("cleared first delivery"))
            .is_err()
    );

    let definition = &packages[0].manifest.actions[0];
    let mut connection = None;
    let mut submit = || {
        let id = uuid::Uuid::new_v4().to_string();
        catalog
            .record_submission(
                &mut connection,
                PLUGIN,
                definition,
                &id,
                &id,
                None,
                None,
                &json!({}),
            )
            .map(|(_, result)| (id, result))
    };
    let (session_id, session_only) = submit()?;
    policy(PolicyChange::Retention(1))?;
    let (retained_id, retained) = submit()?;
    let (_, another) = submit()?;
    db.execute(
        "UPDATE task_history SET status='已完成',finished=unixepoch()",
        [],
    )?;
    assert!(retained.current());
    policy(PolicyChange::Retention(0))?;
    policy(PolicyChange::Retention(30))?;
    assert!(!retained.current());
    assert!(!another.current());
    assert!(session_only.current());
    let (_, newest) = submit()?;
    assert!(newest.current());
    assert!(
        !catalog
            .task_rows(Some(PLUGIN))?
            .into_iter()
            .find(|row| row.id == retained_id)
            .unwrap()
            .session_feedback_current()
    );
    let value = json!("synthetic result");
    assert!(
        catalog
            .deliver(&retained_id, Some((root.path(), &value)))
            .is_err()
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM delivery_outbox", [], |row| row
            .get::<_, i64>(0))?,
        0
    );
    assert!(
        catalog
            .deliver(&session_id, Some((root.path(), &value)))?
            .is_file()
    );

    let key = (session_id.clone(), FeedbackChannel::Copy);
    catalog.write_feedback_outcomes(
        &BTreeMap::from([(key.clone(), FeedbackStatus::Retryable)]),
        false,
    )?;
    assert!(catalog.feedback_task(PLUGIN, &key.0, key.1).is_ok());
    catalog.write_feedback_outcomes(
        &BTreeMap::from([(key.clone(), FeedbackStatus::ClearedWithoutCopy)]),
        false,
    )?;
    let (cleared, _) = catalog.feedback_task(PLUGIN, &key.0, key.1)?;
    assert_eq!(cleared.copy_status, FeedbackStatus::ClearedWithoutCopy);
    assert!(cleared.channel_failed(FeedbackChannel::Copy));
    catalog.write_feedback_outcomes(
        &BTreeMap::from([(key.clone(), FeedbackStatus::UnsupportedText)]),
        false,
    )?;
    let failed = catalog.task_page(&db, Some(PLUGIN), Some(0))?.0;
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].copy_status, FeedbackStatus::UnsupportedText);
    assert!(catalog.feedback_task(PLUGIN, &key.0, key.1).is_err());
    catalog.clear_history(PLUGIN, Default::default())?;
    assert!(!session_only.current());
    assert!(!newest.current());
    Ok(())
}

#[test]
fn stale_settings_cannot_cross_installations_or_overwrite_other_policies() -> CatalogResult<()> {
    use super::activity::PolicyChange::{Retention, Risk};
    let root = tempfile::tempdir()?;
    let catalog = Catalog::open(root.path())?;
    let db = catalog.connection()?;
    db.execute(
        "INSERT INTO installations(plugin_id,manifest,content_hash,source) VALUES(?1,?2,'hash1','local')",
        params![PLUGIN, MANIFEST],
    )?;
    let set = |change| catalog.set_activity_policy(PLUGIN, "hash1", "local", &change);
    set(Risk(RiskPolicy::Deny))?;
    set(Retention(7))?;
    let packages = catalog.list()?;
    assert_eq!(
        catalog.activity_preferences(&packages)?[PLUGIN].risk,
        RiskPolicy::Deny
    );
    set(Retention(0))?;
    set(Risk(RiskPolicy::Confirm))?;
    assert_eq!(
        catalog.activity_preferences(&packages)?[PLUGIN].detail_days,
        0
    );
    db.execute(
        "UPDATE installations SET content_hash='hash2' WHERE plugin_id=?1",
        [PLUGIN],
    )?;
    assert!(set(Risk(RiskPolicy::Allow)).is_err());
    assert!(set(Retention(30)).is_err());
    let prefs = catalog.activity_preferences(&catalog.list()?)?;
    assert_eq!(prefs[PLUGIN].risk, RiskPolicy::Confirm);
    assert_eq!(prefs[PLUGIN].detail_days, 0);
    Ok(())
}

#[test]
fn v10_risk_migration_keeps_restrictions_and_defaults_allow_after_upgrade() -> CatalogResult<()> {
    for (old, expected) in [
        ("allow", RiskPolicy::Allow),
        ("confirm", RiskPolicy::Confirm),
        ("deny", RiskPolicy::Deny),
    ] {
        let root = tempfile::tempdir()?;
        {
            let catalog = Catalog::open(root.path())?;
            let db = catalog.connection()?;
            db.execute(
                "INSERT INTO installations(plugin_id,manifest,content_hash,source) VALUES(?1,?2,'old','local')",
                params![PLUGIN, MANIFEST],
            )?;
            db.execute_batch(
                "ALTER TABLE activity_preferences DROP COLUMN risk_override;
                 ALTER TABLE activity_preferences ADD COLUMN risk TEXT NOT NULL DEFAULT 'confirm';
                 ALTER TABLE activity_preferences ADD COLUMN risk_hash TEXT;
                 ALTER TABLE activity_preferences ADD COLUMN risk_source TEXT;
                 DROP TABLE ai_service;
                 DROP TRIGGER ai_revoke_after_replace;
                 DROP TABLE ai_background;
                 DROP TABLE ai_connections;
                 DROP TABLE ai_setup_failures;
                 DROP TABLE disabled_action_entrypoints;
                 DROP TABLE wheel_slot_appearance;
                 DROP TABLE wheel_scene_apps;
                 DROP TABLE wheel_scenes;
                 PRAGMA user_version=10;",
            )?;
            db.execute(
                "INSERT INTO activity_preferences(plugin_id,risk,detail_days,risk_hash,risk_source)
                    VALUES(?1,?2,7,CASE WHEN ?2='allow' THEN 'superseded' END,
                                   CASE WHEN ?2='allow' THEN 'old source' END)",
                params![PLUGIN, old],
            )?;
        }
        // Open once for migration and a second time with the migrated database.
        for _ in 0..2 {
            let catalog = Catalog::open(root.path())?;
            let packages = catalog.list()?;
            let prefs = catalog.activity_preferences(&packages)?;
            assert_eq!(prefs[PLUGIN].risk, expected);
            assert_eq!(prefs[PLUGIN].detail_days, 7);
            let version: i64 = catalog
                .connection()?
                .query_row("PRAGMA user_version", [], |r| r.get(0))?;
            assert_eq!(version, 17);
        }
    }
    Ok(())
}

#[test]
fn v12_plugin_notifications_require_opt_in_after_upgrade() -> CatalogResult<()> {
    let root = tempfile::tempdir()?;
    let catalog = Catalog::open(root.path())?;
    {
        let db = catalog.connection()?;
        db.execute_batch(
            "ALTER TABLE activity_preferences DROP COLUMN notify;
             ALTER TABLE activity_preferences ADD COLUMN notify INTEGER NOT NULL DEFAULT 1;
             DROP TABLE disabled_action_entrypoints;
             DROP TABLE wheel_slot_appearance;
             DROP TABLE wheel_scene_apps;
             DROP TABLE wheel_scenes;
             PRAGMA user_version=12;",
        )?;
        db.execute(
            "INSERT INTO installations(plugin_id,manifest,content_hash,source) VALUES(?1,?2,'hash','local')",
            params![PLUGIN, MANIFEST],
        )?;
        db.execute(
            "INSERT INTO activity_preferences(plugin_id,detail_days,feedback) VALUES(?1,7,'task')",
            [PLUGIN],
        )?;
    }
    drop(catalog);
    let catalog = Catalog::open(root.path())?;
    let prefs = catalog.activity_preferences(&catalog.list()?)?;
    assert!(!prefs[PLUGIN].notify);
    assert_eq!(prefs[PLUGIN].detail_days, 7);
    assert_eq!(prefs[PLUGIN].feedback, "task");
    catalog.set_feedback_notify(PLUGIN, true)?;
    drop(catalog);
    let reopened = Catalog::open(root.path())?;
    assert!(reopened.activity_preferences(&reopened.list()?)?[PLUGIN].notify);
    Ok(())
}

#[test]
fn calls_default_to_allow_and_keep_explicit_choices_across_replacements() -> CatalogResult<()> {
    use super::activity::PolicyChange::Risk;
    let root = tempfile::tempdir()?;
    let catalog = Catalog::open(root.path())?;
    let db = catalog.connection()?;
    db.execute("INSERT INTO installations(plugin_id,manifest,content_hash,source) VALUES(?1,?2,'hash1','local')", params![PLUGIN,MANIFEST])?;
    let policy = |p: &InstalledPackage, risk: RiskPolicy| {
        catalog.set_activity_policy(PLUGIN, &p.content_hash, &p.source, &Risk(risk))
    };
    let mut previous = catalog.list()?;
    assert_eq!(
        catalog.activity_preferences(&previous)?[PLUGIN].risk,
        RiskPolicy::Allow
    );
    catalog.set_feedback_notify(PLUGIN, false)?;
    assert_eq!(
        catalog.activity_preferences(&previous)?[PLUGIN].risk,
        RiskPolicy::Allow
    );
    for (hash, source, selected) in [
        ("hash2", "local", RiskPolicy::Confirm),
        ("hash2", "external", RiskPolicy::Deny),
    ] {
        policy(&previous[0], selected)?;
        db.execute(
            "UPDATE installations SET content_hash=?1,source=?2 WHERE plugin_id=?3",
            params![hash, source, PLUGIN],
        )?;
        let current = catalog.list()?;
        assert_eq!(
            catalog.activity_preferences(&current)?[PLUGIN].risk,
            selected
        );
        assert!(policy(&previous[0], RiskPolicy::Allow).is_err());
        policy(&current[0], RiskPolicy::Allow)?;
        previous = current;
    }
    drop(db);
    drop(catalog);
    let reopened = Catalog::open(root.path())?;
    assert_eq!(
        reopened.activity_preferences(&previous)?[PLUGIN].risk,
        RiskPolicy::Allow
    );
    reopened.set_activity_policy(
        PLUGIN,
        &previous[0].content_hash,
        &previous[0].source,
        &Risk(RiskPolicy::Deny),
    )?;
    reopened.connection()?.execute(
        "UPDATE installations SET source='other' WHERE plugin_id=?1",
        [PLUGIN],
    )?;
    let current = reopened.list()?;
    assert_eq!(
        reopened.activity_preferences(&current)?[PLUGIN].risk,
        RiskPolicy::Deny
    );
    Ok(())
}

#[test]
fn m3_panel_v5_records_remain_editable_and_keep_the_original_contract() -> CatalogResult<()> {
    let root = tempfile::tempdir()?;
    let platform = root.path().join("data/platform");
    fs::create_dir_all(&platform)?;
    {
        let db = Connection::open(platform.join("platform.sqlite"))?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON; CREATE TABLE installations (
            plugin_id TEXT PRIMARY KEY NOT NULL, manifest BLOB NOT NULL, content_hash TEXT NOT NULL,
            source TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE action_configs(plugin_id TEXT NOT NULL REFERENCES installations(plugin_id),
            action_id TEXT NOT NULL, parameters TEXT NOT NULL, PRIMARY KEY(plugin_id,action_id));",
        )?;
        migrate_uninstall_schema(&db)?;
        db.execute_batch("CREATE TABLE uninstall_processes(plugin_id TEXT PRIMARY KEY NOT NULL REFERENCES installations(plugin_id),pid INTEGER NOT NULL,creation_time INTEGER NOT NULL);")?;
        upgrade::migrate(&db)?;
        activity::migrate(&db)?;
        governance::migrate(&db)?;
        db.execute("INSERT INTO installations(plugin_id,manifest,content_hash,source) VALUES(?1,?2,'m3-fixture','local')",params![PLUGIN,MANIFEST])?;
        db.execute(
            "INSERT INTO action_configs VALUES(?1,'echo',?2,'1.2.3')",
            params![PLUGIN, json!({"text":"旧参数"}).to_string()],
        )?;
        db.execute(
            "INSERT INTO action_configs VALUES(?1,'open-window','{}','7.0.0')",
            [PLUGIN],
        )?;
        db.execute(
            "INSERT INTO action_bindings VALUES(?1,'echo','1.0.0','Ctrl+Alt+Q')",
            [PLUGIN],
        )?;
        db.execute_batch("PRAGMA user_version=5;")?;
    }
    let catalog = Catalog::open(root.path())?;
    let pkg = catalog.list()?.pop().unwrap();
    assert_eq!(pkg.configs["echo"], json!({"text":"旧参数"}));
    assert!(
        pkg.unavailable_configs["open-window"]
            .reason
            .contains("7.0.0")
    );
    let old_contract: String = catalog.connection()?.query_row(
        "SELECT contract_version FROM action_configs WHERE plugin_id=?1 AND action_id='echo'",
        [PLUGIN],
        |r| r.get(0),
    )?;
    assert_eq!(old_contract, "1.2.3");
    let old = catalog.bindings()?.pop().unwrap();
    assert!(old.config.is_none() && old.use_saved);
    let mut legacy = TargetId::action(PLUGIN, "echo");
    legacy.config = Some("saved".into());
    catalog.rename_config(&pkg, &legacy, "旧配置")?;
    let contract = catalog.list()?[0].action_contract("echo").unwrap();
    catalog.save_config(PLUGIN, "echo", &contract, &json!({"text":"更新"}))?;
    let package = catalog.list()?.pop().unwrap();
    let item = package
        .named_configs
        .iter()
        .find(|x| x.id == "saved" && x.action == "echo")
        .unwrap();
    assert_eq!(item.name, "旧配置");
    assert_eq!(item.parameters.as_ref().unwrap(), &json!({"text":"更新"}));
    drop(catalog);
    let reopened = Catalog::open(root.path())?;
    assert_eq!(
        reopened.list()?.pop().unwrap().configs["echo"],
        json!({"text":"更新"})
    );
    Ok(())
}
