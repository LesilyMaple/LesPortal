use super::*;
use wheel::{
    WheelAppearance, WheelBinding, WheelIcon, WheelLayout, WheelScene, WheelSlot, WheelSlotChange,
};

#[test]
fn v14_wheel_apps_keep_slots_and_split_explorer_surfaces() -> CatalogResult<()> {
    let temp = tempfile::tempdir()?;
    {
        let catalog = Catalog::open(temp.path())?;
        let db = catalog.connection()?;
        db.execute_batch(
            "DROP TABLE wheel_slot_appearance;
             DROP TABLE wheel_scene_apps;
             DROP TABLE wheel_scenes;
             INSERT INTO wheel_slots(source,slot) VALUES ('explorer.exe',23),('msedge.exe',7);
             PRAGMA user_version=14;",
        )?;
    }
    let catalog = Catalog::open(temp.path())?;
    let layout = catalog.wheel_layout()?;
    assert_eq!(layout.scene_for_app("MsEdge.EXE"), "msedge.exe");
    assert_eq!(layout.effective("msedge.exe", 7), (None, true));
    for id in ["explorer.exe", wheel::TASKBAR_SCENE, wheel::DESKTOP_SCENE] {
        assert_eq!(layout.effective(id, 23), (None, true));
        assert_eq!(layout.effective(id, 0), (None, false));
    }
    let cleared = catalog.save_wheel_slots(
        &layout,
        wheel::DESKTOP_SCENE,
        &[],
        &[WheelSlotChange {
            slot: 23,
            value: None,
        }],
    )?;
    assert_eq!(cleared.effective(wheel::DESKTOP_SCENE, 23), (None, false));
    assert_eq!(cleared.effective(wheel::TASKBAR_SCENE, 23), (None, true));
    Ok(())
}

#[test]
fn single_slot_commits_follow_global_and_compare_only_affected_positions() -> CatalogResult<()> {
    let directory = tempfile::tempdir()?;
    let catalog = Catalog::open(directory.path())?;
    let plugin = "org.lesportal.example";
    catalog.connection()?.execute(
        "INSERT INTO installations(plugin_id,manifest,source,content_hash)
         VALUES(?1,?2,'fixture','fixture')",
        params![
            plugin,
            &include_bytes!("../../../../examples/process-plugin/package/manifest.json")[..]
        ],
    )?;
    let desktop = wheel::DESKTOP_SCENE;
    let value = WheelSlot {
        binding: WheelBinding {
            target: TargetId::action(plugin, "echo"),
            contract: "1.0.0".into(),
        },
        appearance: WheelAppearance {
            title: Some("全局：标题".into()),
            icon: Some(WheelIcon::Uploaded(vec![1, 2, 3].into())),
            style: Default::default(),
        },
    };
    let write = |slot, value| WheelSlotChange { slot, value };
    let initial = catalog.wheel_layout()?;
    let base = catalog.save_wheel_slots(&initial, "", &[], &[write(4, Some(value.clone()))])?;
    assert_eq!(base.effective_slot(desktop, 4), Some(value.clone()));
    let unchanged = catalog.save_wheel_slots(&base, desktop, &[4], &[])?;
    assert_eq!(unchanged.revision, base.revision);
    assert!(unchanged.slots.get(desktop).is_none());

    let mut local = value.clone();
    local.appearance.title = Some("桌面".into());
    local.appearance.icon = Some(WheelIcon::Builtin("icons/bolt.svg".into()));
    catalog.save_wheel_slots(&base, desktop, &[], &[write(4, Some(local.clone()))])?;
    // Saving an unrelated slot from the same older snapshot still succeeds.
    let latest = catalog.save_wheel_slots(&base, desktop, &[], &[write(6, Some(value.clone()))])?;
    assert_eq!(latest.effective_slot(desktop, 4), Some(local.clone()));
    assert_eq!(latest.effective_slot(desktop, 6), Some(value.clone()));
    // A drag cannot copy its source after another window changed the source's effective contents.
    assert!(
        catalog
            .save_wheel_slots(&base, desktop, &[4], &[write(8, Some(value.clone()))])
            .is_err()
    );
    assert_eq!(catalog.wheel_layout()?, latest);
    let clean = catalog.save_wheel_slots(&latest, desktop, &[], &[write(4, None)])?;
    assert_eq!(clean.effective_slot(desktop, 4), Some(value.clone()));
    assert!(clean.slots[desktop].get(&4).is_none());
    let mut changed_global = value.clone();
    changed_global.appearance.title = None;
    let current =
        catalog.save_wheel_slots(&clean, "", &[], &[write(4, Some(changed_global.clone()))])?;
    assert!(
        catalog
            .save_wheel_slots(&clean, desktop, &[], &[write(4, Some(local))])
            .is_err()
    );
    assert_eq!(current.effective_slot(desktop, 4), Some(changed_global));
    drop(catalog);
    let reopened = Catalog::open(directory.path())?;
    assert_eq!(reopened.wheel_layout()?, current);
    let empty = reopened.save_wheel_slots(&current, "", &[], &[write(4, None)])?;
    assert_eq!(empty.effective_slot(desktop, 4), None);
    assert_eq!(empty.effective_slot(desktop, 6), Some(value));
    Ok(())
}

#[test]
fn scene_application_order_and_manual_name_survive_reopen() -> CatalogResult<()> {
    let temp = tempfile::tempdir()?;
    let edge = wheel::WheelApp {
        exe: "msedge.exe".into(),
        name: "Microsoft Edge".into(),
    };
    let excel = wheel::WheelApp {
        exe: "excel.exe".into(),
        name: "Excel".into(),
    };
    let scene = WheelScene::new(vec![edge.clone(), excel.clone()], None);
    let id = scene.id.clone();
    {
        let c = Catalog::open(temp.path())?;
        let mut layout = c.wheel_layout()?;
        layout.upsert_scene(scene)?;
        c.save_wheel(&layout)?;
    }
    let c = Catalog::open(temp.path())?;
    let mut layout = c.wheel_layout()?;
    let mut scene = layout.scene(&id).unwrap().clone();
    assert_eq!(scene.name(), "Microsoft Edge");
    assert_eq!(scene.manual_name, None);
    assert_eq!(layout.scene_for_app("MSedge.EXE"), id);
    assert_eq!(layout.scene_for_app("Excel.exe"), id);
    let conflict = WheelScene::new(vec![edge], Some("浏览器".into()));
    assert!(
        layout
            .upsert_scene(conflict)
            .unwrap_err()
            .contains("Microsoft Edge")
    );
    scene.apps.remove(0);
    assert_eq!(scene.name(), "Excel");
    scene.manual_name = Some("Excel".into());
    layout.upsert_scene(scene)?;
    c.save_wheel(&layout)?;
    let mut layout = c.wheel_layout()?;
    assert_eq!(
        layout.scene(&id).unwrap().manual_name.as_deref(),
        Some("Excel")
    );
    assert_eq!(layout.scene_for_app("msedge.exe"), "");
    let mut empty = layout.scene(&id).unwrap().clone();
    empty.apps.clear();
    assert_eq!(
        layout.upsert_scene(empty).unwrap_err(),
        "请至少选择一个关联程序"
    );
    assert_eq!(layout.scene(&id).unwrap().apps, vec![excel]);
    assert!(layout.remove_scene(wheel::DESKTOP_SCENE).is_err());
    Ok(())
}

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
    wheel.scenes.push(WheelScene::legacy_app("notepad.exe"));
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
    assert_eq!(columns, (17, "1.1.3".into(), "1.0.2".into()));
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
    both.scenes.push(WheelScene::legacy_app("write.exe"));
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
