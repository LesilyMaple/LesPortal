use super::*;
use std::fs;

fn installed_fixture() -> (tempfile::TempDir, Catalog, Library, String) {
    let root = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(root.path()).unwrap();
    let source = root.path().join("source");
    fs::create_dir(&source).unwrap();
    let manifest = include_bytes!("../../../../../examples/process-plugin/package/manifest.json");
    fs::write(source.join("manifest.json"), manifest).unwrap();
    // A header-only fixture passes package inspection and cannot launch a Windows process.
    let mut header = [0_u8; 90];
    header[..2].copy_from_slice(b"MZ");
    header[60] = 64;
    header[64..68].copy_from_slice(b"PE\0\0");
    header[68..70].copy_from_slice(&0x8664u16.to_le_bytes());
    header[86] = 2;
    header[88..90].copy_from_slice(&0x20bu16.to_le_bytes());
    fs::write(source.join("lesportal-example.exe"), header).unwrap();
    let staged = catalog.stage_install(&source).unwrap();
    let installed = catalog.install_staged(staged).unwrap();
    let id = installed.manifest.plugin_id.as_str();
    catalog.set_enabled(id, true).unwrap();
    let mut library = Library {
        activity_store: Some(catalog.clone()),
        ..Library::default()
    };
    library.refresh(&catalog).unwrap();
    (root, catalog, library, id.into())
}

#[test]
fn session_worker_checks_the_pinned_image_before_spawning() {
    let (root, catalog, mut library, plugin) = installed_fixture();
    let pkg = &library.state.packages[0];
    let entry = root
        .path()
        .join("plugins")
        .join(&pkg.content_hash)
        .join(&pkg.manifest.entrypoint);
    fs::write(&entry, b"synthetic mismatched checksum").unwrap();

    // Admission does not run the image hash. The session must reject the image
    // before obtaining a process identity, including when there is no caller to wait for it.
    library.start(&catalog, &plugin).unwrap();
    let session = library.live.get_mut(&plugin).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !session.is_finished() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let snapshot = session.snapshot();
    assert!(snapshot.process.is_none());
    assert!(
        matches!(snapshot.phase, SessionPhase::Failed(ref reason) if reason.contains("SHA-256"))
    );
    library.advance_runtime(&catalog);
    assert!(library.state.runtime.blocked.contains(&plugin));
    assert!(!library.recovery.attempts.contains_key(&plugin));
}

fn old_session(id: &str) -> Session {
    Session::finished_for_recovery(
        id,
        Execution {
            id: "old-task".into(),
            action_id: "echo".into(),
            result: None,
            state: ExecutionState::Interrupted,
        },
    )
}

#[test]
fn ai_privacy_follows_declared_action_scope_and_private_parent_receipts() {
    let (_temp, catalog, mut library, plugin) = installed_fixture();
    let manifest = &mut library.state.packages[0].manifest;
    manifest.dependencies.push(
        serde_json::from_value(serde_json::json!({
            "dependencyId":"summary","kind":"capability","targetId":"ai.chat",
            "versionRange":{"minInclusive":"1.0.0","maxExclusive":"2.0.0"},
            "required":false, "affectedActionIds":["echo"]
        }))
        .unwrap(),
    );
    assert!(library.state.action_uses_ai(&plugin, "echo"));
    assert!(!library.state.action_uses_ai(&plugin, "open-window"));
    let pkg = &library.state.packages[0];
    catalog
        .set_activity_policy(
            &plugin,
            &pkg.content_hash,
            &pkg.source,
            &crate::catalog::activity::PolicyChange::Retention(7),
        )
        .unwrap();
    let definition = pkg
        .manifest
        .actions
        .iter()
        .find(|a| a.action_id == "echo")
        .unwrap();
    let input = serde_json::json!({"text":"unique sensitive input"});
    let protected = library.state.action_uses_ai(&plugin, "echo");
    let (_, receipt) = catalog
        .record_submission(
            &mut None,
            &plugin,
            definition,
            "private",
            "private",
            None,
            None,
            (!protected).then_some(&input),
        )
        .unwrap();
    let session = Session::finished_for_recovery(
        &plugin,
        Execution {
            id: "private".into(),
            action_id: "echo".into(),
            result: Some(receipt),
            state: ExecutionState::Succeeded(Arc::new(
                serde_json::json!({"text":"unique sensitive reply"}),
            )),
        },
    );
    catalog
        .observe_executions(&plugin, &session.snapshot())
        .unwrap();
    let metadata_only:bool=catalog.connection().unwrap().query_row(
        "SELECT finished IS NOT NULL AND detail_input IS NULL AND detail_output IS NULL AND expires IS NULL FROM task_history WHERE id='private'",
        [],|row|row.get(0)).unwrap();
    assert!(metadata_only);
}

#[test]
fn background_follows_explicit_choice_across_versions_and_requires_service_role() {
    let (_temp, catalog, mut library, plugin) = installed_fixture();
    catalog
        .set_runtime_choice(&plugin, "background", "false")
        .unwrap();
    catalog
        .set_runtime_choice(&plugin, "recoveryPaused", "true")
        .unwrap();
    catalog
        .connection()
        .unwrap()
        .execute(
            "UPDATE runtime_choices SET trusted_hash='previous' WHERE plugin_id=?1",
            [&plugin],
        )
        .unwrap();
    library.refresh(&catalog).unwrap();
    assert!(!library.state.runtime.blocked.contains(&plugin));
    let manifest = &mut library.state.packages[0].manifest;
    manifest.runtime =
        Some(serde_json::from_value(serde_json::json!({"mode":"onDemand"})).unwrap());
    manifest.roles.push("backgroundServices".into());
    assert!(!library.start_on_enable(&plugin));
    library.state.runtime.choices.clear();
    assert!(library.start_on_enable(&plugin));
    library.state.packages[0]
        .manifest
        .roles
        .retain(|role| role != "backgroundServices");
    assert!(!library.start_on_enable(&plugin));
}

#[test]
fn background_default_does_not_grant_ai() {
    let (_temp, _catalog, mut library, plugin) = installed_fixture();
    let mut caller = library.state.packages[0].clone();
    caller.manifest.roles.push("backgroundServices".into());
    caller.manifest.runtime =
        Some(serde_json::from_value(serde_json::json!({"mode":"onDemand"})).unwrap());
    assert!(library.state.runtime.background_enabled(&caller));
    assert!(!library.state.ai_background_granted(&caller, true));
    library.state.ai.background.insert(
        plugin.clone(),
        (caller.content_hash.clone(), caller.source.clone()),
    );
    assert!(!library.state.ai_background_granted(&caller, false));
    assert!(library.state.ai_background_granted(&caller, true));
    let key = (plugin.clone(), "background".into());
    library
        .state
        .runtime
        .choices
        .insert(key.clone(), "false".into());
    assert!(!library.state.ai_background_granted(&caller, true));
    library.state.runtime.choices.remove(&key);
    library
        .state
        .ai
        .background
        .insert(plugin.clone(), ("old hash".into(), caller.source.clone()));
    assert!(!library.state.ai_background_granted(&caller, true));
}

#[test]
fn system_session_ending_retries_a_known_terminal_until_the_shared_deadline() {
    let (_root, catalog, mut library, id) = installed_fixture();
    let db = catalog.connection().unwrap();
    library.live.insert(id.clone(), old_session(&id));
    db.execute("INSERT INTO task_history(id,plugin_id,action_id,root,status) VALUES('old-task',?1,'echo','old-task','执行中')", [&id]).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        db.execute_batch("ROLLBACK").unwrap();
    });
    let (updates, _receiver) = async_channel::bounded(1);
    let saved = library.end_system_session(catalog.clone(), &updates);
    release.join().unwrap();
    saved.unwrap();

    catalog.reopen_tasks().unwrap();
    let (status, code): (String, String) = catalog
        .connection()
        .unwrap()
        .query_row(
            "SELECT status, code FROM task_history WHERE id='old-task' AND finished IS NOT NULL",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        (status.as_str(), code.as_str()),
        ("异常中断", "PROCESS_EXITED")
    );
}

#[test]
fn temporary_writer_preserves_generation_and_restart_budget_then_persists_pause() {
    let (_root, catalog, mut library, plugin) = installed_fixture();
    let id = plugin.as_str();
    let old = old_session(id);
    let original = old.snapshot().runtime_id;
    library.live.insert(id.into(), old);
    let db = catalog.connection().unwrap();
    db.execute("INSERT INTO task_history(id,plugin_id,action_id,root,status) VALUES('old-task',?1,'echo','old-task','执行中')", [id]).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = Instant::now();
    library.advance_runtime(&catalog);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(!library.state.runtime.blocked.contains(id));
    assert_eq!(library.live[id].snapshot().runtime_id, original);
    assert!(library.recovery.attempts[id].is_empty());
    assert!(library.recovery.retries.contains_key(id));
    db.execute_batch("ROLLBACK").unwrap();
    library.advance_runtime(&catalog);
    assert_eq!(library.live[id].snapshot().runtime_id, original);
    library.recovery.retries.get_mut(id).unwrap().at = Instant::now();
    library.advance_runtime(&catalog);
    assert_ne!(library.live[id].snapshot().runtime_id, original);
    assert_eq!(library.recovery.attempts[id].len(), 1);
    let status: String = db
        .query_row(
            "SELECT status FROM task_history WHERE id='old-task'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(status, "异常中断");
    assert!(library.recovery.retries.is_empty());

    let deadline = Instant::now() + Duration::from_secs(5);
    while !library.live[id].is_finished() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    library
        .recovery
        .attempts
        .get_mut(id)
        .unwrap()
        .push_back(Instant::now());
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = Instant::now();
    library.advance_runtime(&catalog);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(library.recovery.retries[id].pause);
    assert!(!library.state.runtime.blocked.contains(id));
    // A lock can outlive the restart rate-limit window. Preserve the pause decision.
    library.recovery.attempts.get_mut(id).unwrap().clear();
    db.execute_batch("ROLLBACK").unwrap();
    library.recovery.retries.get_mut(id).unwrap().at = Instant::now();
    library.advance_runtime(&catalog);
    assert!(library.state.runtime.blocked.contains(id));
    assert!(library.recovery.retries.is_empty());
    assert!(catalog.runtime_choices().unwrap().contains(&(
        id.into(),
        "recoveryPaused".into(),
        "true".into()
    )));
}

#[test]
fn disable_and_uninstall_keep_the_pending_operation_under_writer_contention() {
    let (_root, catalog, mut library, id) = installed_fixture();
    let db = catalog.connection().unwrap();
    library.live.insert(id.clone(), old_session(&id));
    db.execute("INSERT INTO task_history(id,plugin_id,action_id,root,status) VALUES('old-task',?1,'echo','old-task','执行中')", [&id]).unwrap();
    library
        .apply(Command::Disable(id.clone()), &catalog)
        .unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(!library.advance_stops(&catalog));
    assert!(library.state.pending_disables.contains(&id));
    assert!(library.live.contains_key(&id));
    assert!(!library.state.issues.contains_key(&id));
    db.execute_batch("ROLLBACK").unwrap();
    library.lifecycle_retries.remove(&id);
    assert!(library.advance_stops(&catalog));
    assert!(!library.state.pending_disables.contains(&id));
    assert!(!library.live.contains_key(&id));
    assert_eq!(library.state.previous[&id].len(), 1);

    library
        .apply(
            Command::Uninstall {
                plugin: id.clone(),
                delete_data: true,
            },
            &catalog,
        )
        .unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let now = Instant::now();
    assert!(!library.advance_stops(&catalog));
    assert!(now.elapsed() < Duration::from_secs(2));
    assert_eq!(library.state.pending_uninstalls.get(&id), Some(&true));
    assert!(library.state.previous.contains_key(&id));
    db.execute_batch("ROLLBACK").unwrap();
    library.lifecycle_retries.remove(&id);
    assert!(library.advance_stops(&catalog));
    assert!(!library.state.pending_uninstalls.contains_key(&id));
    assert!(!library.state.previous.contains_key(&id));
    assert!(catalog.list().unwrap().is_empty());
    assert!(catalog.task_rows(Some(&id)).unwrap().is_empty());
}

#[test]
fn upgrade_waits_for_the_old_generations_history_without_entering_rollback() {
    let (root, catalog, mut library, id) = installed_fixture();
    let source = root.path().join("source");
    let manifest_path = source.join("manifest.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest["version"] = "0.2.0".into();
    fs::write(manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    library.live.insert(id.clone(), old_session(&id));
    let db = catalog.connection().unwrap();
    db.execute("INSERT INTO task_history(id,plugin_id,action_id,root,status) VALUES('old-task',?1,'echo','old-task','执行中')", [&id]).unwrap();

    let wait_phase = |lib: &mut Library, phase: UpgradePhase| {
        let deadline = Instant::now() + Duration::from_secs(8);
        while lib.state.upgrades[&id].phase != phase {
            assert!(
                Instant::now() < deadline,
                "{}",
                lib.state.upgrades[&id].detail
            );
            lib.advance_upgrades(&catalog);
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    library
        .apply(
            Command::PrepareUpgrade {
                plugin: id.clone(),
                source,
            },
            &catalog,
        )
        .unwrap();
    wait_phase(&mut library, UpgradePhase::Draining);

    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let now = Instant::now();
    assert!(!library.advance_upgrades(&catalog));
    assert!(now.elapsed() < Duration::from_secs(2));
    assert_eq!(library.state.upgrades[&id].phase, UpgradePhase::Draining);
    assert!(library.live.contains_key(&id));
    db.execute_batch("ROLLBACK").unwrap();
    library.lifecycle_retries.remove(&id);
    assert!(library.advance_upgrades(&catalog));
    assert!(!library.live.contains_key(&id));
    assert_eq!(library.state.previous[&id].len(), 1);
    let status: String = db
        .query_row(
            "SELECT status FROM task_history WHERE id='old-task'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(status, "异常中断");
    library.close_upgrade_workers();
}

#[test]
fn both_cancel_and_failed_candidate_resume_the_same_rollback_after_a_writer() {
    for cancel in [true, false] {
        let (root, catalog, mut library, id) = installed_fixture();
        let source = root.path().join("source");
        let path = source.join("manifest.json");
        let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        manifest["version"] = "0.2.0".into();
        fs::write(path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let drive_until = |lib: &mut Library, done: &dyn Fn(&Library) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(8);
            while !done(lib) {
                assert!(
                    Instant::now() < deadline,
                    "{}",
                    lib.state.upgrades[&id].detail
                );
                lib.advance_upgrades(&catalog);
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        library
            .apply(
                Command::PrepareUpgrade {
                    plugin: id.clone(),
                    source,
                },
                &catalog,
            )
            .unwrap();
        drive_until(&mut library, &|lib| {
            lib.state.upgrades[&id].phase == UpgradePhase::Draining
        });
        let operation = catalog.pending_upgrades().unwrap().remove(&id).unwrap();
        if cancel {
            let token = library.state.upgrades[&id].token.clone();
            library
                .apply(
                    Command::CancelUpgrade {
                        plugin: id.clone(),
                        token,
                    },
                    &catalog,
                )
                .unwrap();
        }
        // The header-only candidate in the other case cannot start a Windows process.
        drive_until(&mut library, &|lib| {
            lib.state.upgrades[&id].phase == UpgradePhase::RollingBack
        });
        let db = catalog.connection().unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        drive_until(&mut library, &|lib| lib.lifecycle_retries.contains_key(&id));
        assert_eq!(library.state.upgrades[&id].phase, UpgradePhase::RollingBack);
        db.execute_batch("ROLLBACK").unwrap();
        drive_until(&mut library, &|lib| {
            lib.state.upgrades[&id].phase == UpgradePhase::Restoring
        });
        let restored: bool = db.query_row(
            "SELECT phase='rolled_back' AND enabled FROM upgrade_operations JOIN installations USING(plugin_id) WHERE operation=?1",
            [&operation], |row| row.get(0),
        ).unwrap();
        assert!(restored, "原操作应恢复升级前的启用选择");
        library.close_upgrade_workers();
    }
}
