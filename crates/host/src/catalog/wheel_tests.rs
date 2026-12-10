use super::*;
use wheel::{WheelBinding, WheelLayout};

#[test]
fn m4_v6_upgrade_transaction_and_reopen() -> CatalogResult<()> {
    let temp = tempfile::tempdir()?;
    let platform = temp.path().join("data/platform");
    fs::create_dir_all(&platform)?;
    let db = Connection::open(platform.join("platform.sqlite"))?;
    db.execute_batch(
        "PRAGMA foreign_keys=ON;
        CREATE TABLE installations(plugin_id TEXT PRIMARY KEY NOT NULL,manifest BLOB NOT NULL,
            content_hash TEXT NOT NULL,source TEXT NOT NULL,enabled INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE action_configs(plugin_id TEXT NOT NULL REFERENCES installations(plugin_id),
            action_id TEXT NOT NULL, parameters TEXT NOT NULL, PRIMARY KEY(plugin_id,action_id));",
    )?;
    migrate_uninstall_schema(&db)?;
    db.execute_batch("CREATE TABLE uninstall_processes(plugin_id TEXT PRIMARY KEY NOT NULL REFERENCES installations(plugin_id),pid INTEGER NOT NULL,creation_time INTEGER NOT NULL);")?;
    upgrade::migrate(&db)?;
    activity::migrate(&db)?;
    governance::migrate(&db)?;
    panel::migrate(&db)?;
    presentation::migrate(&db)?;
    crate::desktop::migrate(&db)?;
    db.execute_batch("PRAGMA user_version=6;")?;
    let manifest: &[u8] =
        include_bytes!("../../../../examples/process-plugin/package/manifest.json");
    let id = "org.lesportal.example";
    db.execute("INSERT INTO installations(plugin_id,manifest,source,content_hash) VALUES(?1,?2,'fixture','v6')", params![id,manifest])?;
    db.execute(
        "INSERT INTO action_configs(plugin_id,action_id,parameters,contract_version,display_name)
        VALUES(?1,'echo','{\"text\":\"旧参数\"}','1.1.3','旧保存')",
        [id],
    )?;
    db.execute(
        "INSERT INTO named_configs(id,plugin_id,action_id,name,parameters,contract_version)
        VALUES('v6-A',?1,'echo','回显甲','{\"text\":\"甲\"}','1.0.2')",
        [id],
    )?;
    db.execute(
        "INSERT INTO action_bindings(plugin_id,action_id,contract,chord,config_id)
        VALUES(?1,'echo','1.0.2','Ctrl+Alt+Q','v6-A')",
        [id],
    )?;
    db.execute(
        "INSERT INTO task_history(id,plugin_id,action_id,root,status,config_id)
        VALUES('v6-run',?1,'echo','v6-run','已完成','v6-A')",
        [id],
    )?;
    drop(db);
    let c = Catalog::open(temp.path())?;
    let mut wheel = c.wheel_layout()?;
    assert_eq!(wheel, WheelLayout::default());
    let binding = WheelBinding {
        target: TargetId {
            plugin: id.into(),
            action: "echo".into(),
            config: Some("v6-A".into()),
        },
        contract: "1.0.2".into(),
    };
    wheel
        .slots
        .entry(String::new())
        .or_default()
        .insert(0, Some(binding.clone()));
    wheel
        .slots
        .entry("notepad.exe".into())
        .or_default()
        .insert(0, None);
    let revision = c.save_wheel(&wheel)?;
    assert!(c.save_wheel(&WheelLayout::default()).is_err());
    wheel.revision = revision;
    let mut broken = wheel.clone();
    broken
        .slots
        .entry("notepad.exe".into())
        .or_default()
        .insert(24, Some(binding.clone()));
    assert!(c.save_wheel(&broken).is_err());
    drop(c);
    let c = Catalog::open(temp.path())?;
    let reopened = c.wheel_layout()?;
    assert_eq!(reopened, wheel);
    assert_eq!(reopened.effective("notepad.exe", 0), (None, true));
    assert_eq!(reopened.effective("other.exe", 0), (Some(&binding), false));
    let db = c.connection()?;
    let columns: (i64,String,String) = db.query_row("SELECT (SELECT user_version FROM pragma_user_version),
        (SELECT contract_version FROM action_configs), (SELECT contract_version FROM named_configs)",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    assert_eq!(columns, (14, "1.1.3".into(), "1.0.2".into()));
    let old_task = c.task_rows(Some(id))?.pop().unwrap();
    assert_eq!(old_task.id, "v6-run");
    assert_eq!(old_task.copy_status, activity::FeedbackStatus::NoFailure);
    assert!(!old_task.window_failed && !old_task.notification_failed);
    let pkg = c.list()?.pop().unwrap();
    assert_eq!(pkg.configs["echo"]["text"], "旧参数");
    assert!(
        pkg.named_configs
            .iter()
            .any(|x| x.name == "回显甲" && x.id == "v6-A")
    );
    assert!(
        pkg.named_configs
            .iter()
            .any(|x| x.name == "旧保存" && x.id == "saved")
    );
    let key = c.bindings()?.pop().unwrap();
    assert_eq!(
        (
            key.key.as_str(),
            key.config.as_deref(),
            key.contract.as_str()
        ),
        ("Ctrl+Alt+Q", Some("v6-A"), "1.0.2")
    );
    let task = c.task_rows(None)?.pop().unwrap();
    assert_eq!(
        (task.id.as_str(), task.config.as_deref()),
        ("v6-run", Some("v6-A"))
    );
    println!(
        "v6->7 reopened wheel_revision={revision} named=v6-A legacy=saved legacy_contract=1.1.3 shortcut=Ctrl+Alt+Q history=v6-run stale_write=rejected invalid_slot=rolled_back"
    );
    // 删除一个插件的安装记录只应级联其引用，并使删除前的编辑器草稿过期。
    let other = "org.lesportal.fixture.peer";
    let mut peer_manifest: serde_json::Value = serde_json::from_slice(manifest)?;
    peer_manifest["pluginId"] = other.into();
    db.execute(
        "INSERT INTO installations(plugin_id,manifest,source,content_hash) VALUES(?1,?2,'fixture','peer')",
        params![other, serde_json::to_vec(&peer_manifest)?],
    )?;
    let peer = WheelBinding {
        target: TargetId::action(other, "echo"),
        contract: "1.0.0".into(),
    };
    let mut both = reopened;
    for slot in 0..24 {
        both.slots
            .entry("write.exe".into())
            .or_default()
            .insert(slot, Some(peer.clone()));
    }
    both.revision = c.save_wheel(&both)?;
    assert_eq!(c.wheel_layout()?, both);
    let tx = db.unchecked_transaction()?;
    tx.execute("DELETE FROM action_configs WHERE plugin_id=?1", [id])?;
    tx.execute("DELETE FROM installations WHERE plugin_id=?1", [id])?;
    tx.commit()?;
    let remaining = c.wheel_layout()?;
    assert_eq!(remaining.revision, both.revision + 1);
    assert!(remaining.effective("", 0).0.is_none());
    assert_eq!(remaining.effective("notepad.exe", 0), (None, true));
    for slot in 0..24 {
        assert_eq!(remaining.effective("write.exe", slot), (Some(&peer), true));
    }
    assert!(c.save_wheel(&both).is_err());
    println!(
        "delete_owner={id} remaining_peer={other} persisted_peer_slots=24 stale_reinsert=rejected"
    );
    Ok(())
}
