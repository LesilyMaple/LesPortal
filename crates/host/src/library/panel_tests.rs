use super::*;
use crate::catalog::activity::{PolicyChange, RiskPolicy};
use lesportal_protocol::ActionEntrypoint;
use rusqlite::params;
use serde_json::{Value, json};

mod entrypoint_tests;

const PLUGIN: &str = "org.lesportal.example";
fn catalog_fixture(risk: &str) -> (tempfile::TempDir, Catalog, Library) {
    let root = tempfile::tempdir().unwrap();
    let c = Catalog::open(root.path()).unwrap();
    let mut raw: Value = serde_json::from_slice(include_bytes!(
        "../../../../examples/process-plugin/package/manifest.json"
    ))
    .unwrap();
    raw["runtime"] = json!({"mode":"onDemand"});
    raw["requiredFeatures"]
        .as_array_mut()
        .unwrap()
        .push(json!("runtime.control"));
    raw["actions"][0]["risk"] = json!(risk);
    let manifest = serde_json::to_vec(&raw).unwrap();
    c.connection().unwrap().execute("INSERT INTO installations(plugin_id,manifest,content_hash,source,enabled) VALUES(?1,?2,'synthetic','local',1)",params![PLUGIN,manifest]).unwrap();
    let mut library = Library::default();
    library.refresh(&c).unwrap();
    (root, c, library)
}

impl SelectionPermit {
    pub(crate) fn for_test_panel() -> (Self, impl FnOnce()) {
        let (_root, _catalog, mut library) = catalog_fixture("readOnly");
        let mut permits = selection::SelectionPermits::default();
        let permit = permits
            .issue(&library.state, SelectionTrigger::Panel)
            .unwrap()
            .unwrap();
        (permit, move || {
            permits.suspend();
            library.state.activity.closing = true;
            permits.revalidate(&library.state);
        })
    }
}

fn set_test_risk(catalog: &Catalog, library: &mut Library, risk: RiskPolicy) {
    let package = &library.state.packages[0];
    catalog
        .set_activity_policy(
            PLUGIN,
            &package.content_hash,
            &package.source,
            &PolicyChange::Risk(risk),
        )
        .unwrap();
    library.read_activity(catalog).unwrap();
}

#[test]
fn cold_manager_and_panel_drafts_require_the_installation_seen_by_the_editor() {
    let (_root, catalog, mut lib) = catalog_fixture("destructive");
    let db = catalog.connection().unwrap();
    for (hash, source) in [("new-content", "local"), ("new-content", "new-source")] {
        let contract = lib.state.packages[0].action_contract("echo").unwrap();
        db.execute(
            "UPDATE installations SET content_hash=?1,source=?2 WHERE plugin_id=?3",
            params![hash, source, PLUGIN],
        )
        .unwrap();
        lib.refresh(&catalog).unwrap();
        assert!(lib.live.is_empty());
        let input = json!({"text":"synthetic draft"});
        let commands = [
            Command::Invoke {
                plugin: PLUGIN.into(),
                action: "echo".into(),
                contract: contract.clone(),
                input: input.clone(),
            },
            Command::Save {
                plugin: PLUGIN.into(),
                action: "echo".into(),
                contract: contract.clone(),
                input: input.clone(),
            },
            Command::Panel(PanelCommand::Save {
                target: TargetId::action(PLUGIN, "echo"),
                contract,
                name: "draft".into(),
                input,
                reply: None,
            }),
        ];
        for command in commands {
            assert!(
                lib.apply(command, &catalog)
                    .unwrap_err()
                    .contains(lesportal_ui::zh!("invoke.replaced"))
            );
        }
        assert!(lib.state.activity.prompt.is_none());
        assert!(catalog.task_rows(None).unwrap().is_empty());
        assert!(catalog.list().unwrap()[0].named_configs.is_empty());
    }
    let current = lib.state.packages[0].action_contract("echo").unwrap();
    lib.apply(
        Command::Save {
            plugin: PLUGIN.into(),
            action: "echo".into(),
            contract: current,
            input: json!({"text":"current draft"}),
        },
        &catalog,
    )
    .unwrap();
    assert_eq!(
        catalog.list().unwrap()[0].configs["echo"]["text"],
        "current draft"
    );
}

#[test]
fn committed_policy_is_published_without_reloading_unrelated_preferences() {
    let (_root, catalog, mut library) = catalog_fixture("destructive");
    set_test_risk(&catalog, &mut library, RiskPolicy::Allow);
    let db = catalog.connection().unwrap();
    db.execute_batch("ALTER TABLE desktop_preferences RENAME TO offline_desktop_preferences")
        .unwrap();
    let policy = |change| ActivityCommand::SetPolicy {
        plugin: PLUGIN.into(),
        hash: "synthetic".into(),
        source: "local".into(),
        change,
    };
    library
        .activity_command(&catalog, policy(PolicyChange::Risk(RiskPolicy::Deny)))
        .unwrap();
    assert_eq!(library.state.activity.prefs[PLUGIN].risk, RiskPolicy::Deny);
    assert_eq!(
        catalog
            .activity_preferences(&library.state.packages)
            .unwrap()[PLUGIN]
            .risk,
        RiskPolicy::Deny
    );
    library
        .activity_command(&catalog, policy(PolicyChange::Retention(7)))
        .unwrap();
    assert_eq!(library.state.activity.prefs[PLUGIN].detail_days, 7);
}

#[test]
fn trusted_package_with_default_policy_reaches_runtime_admission_without_a_prompt() {
    let (_root, catalog, mut library) = catalog_fixture("destructive");
    library.state.runtime.blocked.insert(PLUGIN.into());
    let receipt = library.request_target(
        &catalog,
        TargetId::action(PLUGIN, "echo"),
        json!({"text":"synthetic", "delayMs":0}),
        Some(ActionEntrypoint::Palette),
        Default::default(),
    );
    assert!(matches!(receipt, Err(error) if error.starts_with("ACTION_UNAVAILABLE")));
    assert!(library.state.activity.prompt.is_none());
}

#[test]
fn delayed_history_handoff_keeps_feedback_permissions_at_completion() {
    let (_root, catalog, mut library) = catalog_fixture("readOnly");
    let executions = [
        Execution {
            id: "first".into(),
            action_id: "echo".into(),
            result: None,
            state: ExecutionState::Succeeded(Arc::new(json!("synthetic result"))),
        },
        Execution {
            id: "dismissed".into(),
            action_id: "echo".into(),
            result: None,
            state: ExecutionState::InteractionDismissed,
        },
    ];
    for execution in &executions {
        library.completion.track(execution.id.clone());
    }
    let id = &executions[0].id;
    catalog
        .set_feedback_mode(PLUGIN, "synthetic", "local", "copy")
        .unwrap();
    library.read_activity(&catalog).unwrap();
    let freeze = |library: &mut Library| {
        library.completion.freeze(
            &library.state.activity,
            &library.state.packages,
            PLUGIN,
            &executions,
        );
    };
    freeze(&mut library);
    // The terminal remains pinned and no delivery is exposed before the history handoff.
    assert!(library.completion.pinned().contains(id));
    assert!(library.state.activity.feedback.is_empty());
    catalog
        .set_feedback_mode(PLUGIN, "synthetic", "local", "task")
        .unwrap();
    // Opting in after completion must not send a notification for the older task.
    catalog.set_feedback_notify(PLUGIN, true).unwrap();
    catalog
        .set_feedback_mode(PLUGIN, "synthetic", "local", "copy")
        .unwrap();
    library.read_activity(&catalog).unwrap();
    freeze(&mut library);
    for _ in 0..2 {
        library
            .completion
            .handoff(&mut library.state.activity, PLUGIN, &executions);
    }
    assert!(library.completion.pinned().is_empty());
    assert!(!library.completion.has_frozen_plans());
    let [item] = library.state.activity.feedback.as_slice() else {
        panic!("one handoff expected")
    };
    assert_eq!(&item.execution.id, id);
    assert_eq!(item.sequence, 1);
    assert!(!item.plan.notify);
    assert!(
        item.plan
            .permit
            .present(|access| !access.copy && access.notification)
            == Ok(true)
    );
}

#[test]
fn failed_event_read_waits_across_publications_but_resync_reads_immediately() {
    let (_root, catalog, mut library) = catalog_fixture("readOnly");
    let db = catalog.connection().unwrap();
    catalog
        .write_diagnostics(&[(
            PLUGIN.into(),
            crate::catalog::activity::DiagnosticEvent::Host("PLUGIN_READY"),
        )])
        .unwrap();
    db.execute_batch("ALTER TABLE diagnostic_events RENAME TO held_events")
        .unwrap();
    assert!(
        library
            .history
            .read_tasks(&catalog, &mut library.state)
            .is_some()
    );
    assert!(library.state.activity.events.is_empty());

    db.execute_batch("ALTER TABLE held_events RENAME TO diagnostic_events")
        .unwrap();
    catalog
        .write_diagnostics(&[(
            PLUGIN.into(),
            crate::catalog::activity::DiagnosticEvent::Host("PLUGIN_EXITED"),
        )])
        .unwrap();
    library.state.activity.failed_feedback_page = Some(0);
    assert!(
        library
            .history
            .read_tasks(&catalog, &mut library.state)
            .is_some()
    );
    assert!(library.state.activity.events.is_empty());

    library
        .runtime_command(&catalog, RuntimeCommand::Resync)
        .unwrap();
    assert!(
        library
            .history
            .read_tasks(&catalog, &mut library.state)
            .is_none()
    );
    assert!(
        library
            .state
            .activity
            .events
            .iter()
            .any(|event| event.code == "PLUGIN_EXITED")
    );
}

#[test]
fn m3_panel_three_instances_and_definition_keep_identity_after_rename_and_restart() {
    let (root, c, mut library) = catalog_fixture("readOnly");
    for text in ["甲", "乙", "丙"] {
        c.store_config(
            PLUGIN,
            "echo",
            &library.state.packages[0].action_contract("echo").unwrap(),
            &json!({"text":text}),
            Some(&format!("回显{text}")),
        )
        .unwrap();
    }
    library.refresh(&c).unwrap();
    let entries: Vec<_> = library
        .state
        .panel_entries()
        .into_iter()
        .filter(|e| e.target.action == "echo")
        .collect();
    assert_eq!(entries.len(), 4);
    let a = entries
        .iter()
        .find(|e| e.title == "回显甲")
        .unwrap()
        .target
        .clone();
    let b = entries
        .iter()
        .find(|e| e.title == "回显乙")
        .unwrap()
        .target
        .clone();
    assert_ne!(a, b);
    c.favorite(&a, true).unwrap();
    c.rename_config(&library.state.packages[0], &a, "新的显示名")
        .unwrap();
    let package = library
        .state
        .packages
        .iter()
        .find(|p| p.manifest.plugin_id == PLUGIN)
        .unwrap();
    let definition = package
        .manifest
        .actions
        .iter()
        .find(|a| a.action_id == "echo")
        .unwrap();
    c.record_submission(
        &mut library.submission_db,
        PLUGIN,
        definition,
        "synthetic-run",
        "synthetic-run",
        None,
        a.config.as_deref(),
        &json!({"text":"甲"}),
    )
    .unwrap();
    drop(library);
    drop(c);
    let reopened = Catalog::open(root.path()).unwrap();
    let mut library = Library::default();
    library.refresh(&reopened).unwrap();
    let a_entry = library
        .state
        .panel_entries()
        .into_iter()
        .find(|e| e.target == a)
        .unwrap();
    assert_eq!(a_entry.title, "新的显示名");
    assert!(a_entry.favorite);
    assert_eq!(a_entry.uses, 1);
    assert_eq!(library.state.panel_input(&a).unwrap()["text"], "甲");
    assert_eq!(library.state.panel_input(&b).unwrap()["text"], "乙");
    assert!(
        library
            .state
            .panel_input(&TargetId::action(PLUGIN, "echo"))
            .unwrap()["text"]
            != "甲"
    );
    assert_eq!(reopened.task_rows(None).unwrap()[0].config, a.config);
    library.state.packages[0].enabled = false;
    assert!(library.state.panel_entries().is_empty());
    assert!(library.state.panel_input(&a).is_err());
}

#[test]
fn selection_preflight_rechecks_denial_binding_and_installation() {
    let (_root, catalog, mut library) = catalog_fixture("readOnly");
    let action = "print-selection";
    catalog
        .bind_action(PLUGIN, action, "1.0.0", None, false, Some("Ctrl+Alt+Q"))
        .unwrap();
    library.read_activity(&catalog).unwrap();
    library.state.packages[0]
        .manifest
        .actions
        .iter_mut()
        .find(|def| def.action_id == action)
        .unwrap()
        .risk = "destructive".into();
    let key = library.state.activity.bindings[0].clone();
    let entry = library
        .state
        .panel_entries()
        .into_iter()
        .find(|entry| entry.target.action == action)
        .unwrap();
    let binding = entry.wheel_binding();
    Arc::make_mut(&mut library.state.wheel)
        .slots
        .entry(String::new())
        .or_default()
        .insert(0, Some(binding.clone()));
    let hotkey = SelectionTrigger::Hotkey(key, entry.contract.clone());
    let wheel = SelectionTrigger::Wheel(WheelTrigger {
        wheel_revision: library.state.wheel.revision,
        source: String::new(),
        slot: 0,
        binding,
        contract: entry.contract.clone(),
    });
    for trigger in [&hotkey, &wheel] {
        assert!(trigger.selection_needed(&library.state).unwrap());
    }
    let mut permits = selection::SelectionPermits::default();
    let permit = permits
        .issue(&library.state, hotkey.clone())
        .unwrap()
        .unwrap();
    assert!(permit.ready_now());
    permits.suspend();
    assert!(!permit.ready_now());
    permits.revalidate(&library.state);
    assert!(permit.ready_now());
    permits.suspend();
    set_test_risk(&catalog, &mut library, RiskPolicy::Deny);
    permits.revalidate(&library.state);
    assert!(!permit.ready_now());
    for trigger in [&hotkey, &wheel] {
        assert_eq!(
            trigger.selection_needed(&library.state).unwrap_err(),
            activity::RISK_DENIED
        );
    }
    assert_eq!(
        library
            .prepare_target(
                &catalog,
                entry.target,
                Some(&entry.contract),
                None,
                PanelContext::default(),
                ActionEntrypoint::Wheel
            )
            .unwrap_err(),
        activity::RISK_DENIED
    );
    set_test_risk(&catalog, &mut library, RiskPolicy::Allow);
    permits.revalidate(&library.state);
    assert!(!permit.ready_now());
    Arc::make_mut(&mut library.state.activity.bindings).clear();
    assert!(
        hotkey
            .selection_needed(&library.state)
            .unwrap_err()
            .contains("绑定已改变")
    );
    library.state.packages[0].content_hash = "replacement".into();
    assert_eq!(
        wheel.selection_needed(&library.state).unwrap_err(),
        lesportal_ui::zh!("invoke.replaced")
    );
}

#[test]
fn panel_selection_stops_when_its_last_eligible_consumer_is_denied() {
    let (_root, catalog, mut library) = catalog_fixture("readOnly");
    let trigger = SelectionTrigger::Panel;
    let mut permits = selection::SelectionPermits::default();
    let permit = permits
        .issue(&library.state, trigger.clone())
        .unwrap()
        .unwrap();
    let action = library.state.packages[0]
        .manifest
        .actions
        .iter_mut()
        .find(|action| action.action_id == "print-selection")
        .unwrap();
    action.risk = "destructive".into();
    permits.suspend();
    set_test_risk(&catalog, &mut library, RiskPolicy::Deny);
    permits.revalidate(&library.state);
    assert!(!permit.ready_now());
    assert!(!library.state.panel_context_fields().selection);
    assert!(
        permits
            .issue(&library.state, trigger.clone())
            .unwrap()
            .is_none()
    );
    set_test_risk(&catalog, &mut library, RiskPolicy::Allow);
    assert!(
        permits
            .issue(&library.state, trigger)
            .unwrap()
            .unwrap()
            .ready_now()
    );
    assert!(!permit.ready_now());
}

#[test]
fn queued_hotkey_rejects_replacement_with_compatible_action_version() {
    let (_root, c, mut lib) = catalog_fixture("readOnly");
    c.bind_action(PLUGIN, "echo", "1.0.0", None, false, Some("Ctrl+Alt+Q"))
        .unwrap();
    lib.read_activity(&c).unwrap();
    let key = lib.state.activity.bindings[0].clone();
    let (contract, _) = lib.state.binding_context(&key).unwrap();
    lib.state.packages[0].content_hash = "replacement".into();
    let result = lib.apply(
        Command::Activity(ActivityCommand::HotkeyWithContext(
            key,
            contract,
            PanelContext::default(),
        )),
        &c,
    );
    assert_eq!(result.unwrap_err(), lesportal_ui::zh!("invoke.replaced"));
    assert!(c.task_rows(None).unwrap().is_empty());
}

#[test]
fn m3_panel_changed_target_and_revoked_grant_cannot_be_submitted() {
    let (_root, c, mut lib) = catalog_fixture("destructive");
    set_test_risk(&c, &mut lib, RiskPolicy::Confirm);
    let entry = lib
        .state
        .panel_entries()
        .into_iter()
        .find(|e| e.target.action == "echo")
        .unwrap();
    let stale = lib.prepare_target(
        &c,
        entry.target.clone(),
        Some("changed"),
        None,
        PanelContext::default(),
        ActionEntrypoint::Palette,
    );
    assert!(stale.is_err());
    assert!(lib.state.activity.prompt.is_none());
    let receipt = lib
        .prepare_target(
            &c,
            entry.target,
            Some(&entry.contract),
            None,
            PanelContext::default(),
            ActionEntrypoint::Palette,
        )
        .unwrap();
    let PanelReceipt::Confirmation(token) = receipt else {
        panic!("风险动作未经确认即提交")
    };
    lib.state.packages[0].enabled = false;
    assert!(lib.confirm_request(&c, &token).is_err());
    assert!(c.task_rows(None).unwrap().is_empty());
}

#[test]
fn m3_panel_index_keeps_five_thousand_configuration_inputs_lazy() {
    let (_root, c, mut lib) = catalog_fixture("readOnly");
    let db = c.connection().unwrap();
    db.execute("WITH RECURSIVE seq(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM seq WHERE i<5000)
        INSERT INTO named_configs(id,plugin_id,action_id,name,contract_version,parameters)
        SELECT printf('local-%06d',i),?1,'echo',printf('合成-%06d',i),'1.0.0',json_object('text',printf('值%d',i)) FROM seq",[PLUGIN]).unwrap();
    lib.refresh(&c).unwrap();
    let entries = lib.state.panel_entries();
    let selected = entries
        .iter()
        .find(|e| e.title == "合成-004997")
        .unwrap()
        .target
        .clone();
    assert_eq!(
        entries.iter().filter(|e| e.target.config.is_some()).count(),
        5000
    );
    let mut updated = lib.state.clone();
    updated.revision += 1;
    assert!(!updated.panel_index_changed(&lib.state));
    assert!(!updated.panel_ranking_changed(&lib.state));
    Arc::make_mut(&mut updated.favorites).insert(selected.clone());
    Arc::make_mut(&mut updated.usage).insert(selected.clone(), (1, 42));
    assert!(updated.panel_ranking_changed(&lib.state));
    assert!(!updated.panel_index_changed(&lib.state));
    assert_eq!(updated.panel_input(&selected).unwrap()["text"], "值4997");
}

fn script_catalog_fixture() -> (tempfile::TempDir, Catalog, Library) {
    let root = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(root.path()).unwrap();
    let manifest = include_bytes!("../../../../plugins/script-actions/package/manifest.json");
    catalog.connection().unwrap().execute(
        "INSERT INTO installations(plugin_id,manifest,content_hash,source,enabled) VALUES(?1,?2,'synthetic','local',1)",
        params![lesportal_protocol::SCRIPT_PLUGIN,manifest.as_slice()]
    ).unwrap();
    let mut lib = Library::default();
    lib.refresh(&catalog).unwrap();
    (root, catalog, lib)
}

#[test]
fn script_chord_is_pinned_to_the_listed_revision_and_needs_an_external_trigger() {
    use lesportal_protocol::{SCRIPT_PLUGIN, SCRIPT_RUN, ScriptCatalogItem};
    let (_root, catalog, mut lib) = script_catalog_fixture();
    let mut item = ScriptCatalogItem {
        script_id: uuid::Uuid::new_v4().to_string(),
        source_icon: None,
        name: "编辑".into(),
        revision: 1,
        chord: Some("Ctrl+S".parse().unwrap()),
    };
    let target = TargetId {
        plugin: SCRIPT_PLUGIN.into(),
        action: SCRIPT_RUN.into(),
        config: Some(item.script_id.clone()),
    };
    catalog
        .sync_script_configs(&lib.state.packages[0], std::slice::from_ref(&item))
        .unwrap();
    lib.refresh(&catalog).unwrap();
    let old_contract = lib
        .state
        .panel_entries()
        .into_iter()
        .find(|e| e.target == target)
        .unwrap()
        .contract;
    assert!(lib.state.panel_context_fields().foreground_target);
    let mut input = lib.state.panel_input(&target).unwrap().clone();
    assert!(
        lib.request_target(
            &catalog,
            target.clone(),
            input.clone(),
            Some(ActionEntrypoint::Palette),
            Default::default()
        )
        .unwrap_err()
        .contains("NO_TRIGGER_TARGET")
    );
    input["chord"] = json!("Ctrl+W");
    assert!(lib.validate_script_run(&target, &input).is_err());

    item.chord = None;
    assert!(
        catalog
            .sync_script_configs(&lib.state.packages[0], std::slice::from_ref(&item))
            .is_err()
    );
    item.revision = 2;
    catalog
        .sync_script_configs(&lib.state.packages[0], std::slice::from_ref(&item))
        .unwrap();
    lib.refresh(&catalog).unwrap();
    assert!(!lib.state.panel_context_fields().foreground_target);
    assert!(
        lib.prepare_target(
            &catalog,
            target,
            Some(&old_contract),
            None,
            Default::default(),
            ActionEntrypoint::Palette
        )
        .is_err()
    );
    assert!(lib.live.is_empty());
}

#[test]
fn script_management_navigates_without_running_and_named_scripts_remain_governed() {
    use lesportal_protocol::{SCRIPT_MANAGE, SCRIPT_PLUGIN, SCRIPT_RUN, ScriptCatalogItem};
    let (_root, catalog, mut lib) = script_catalog_fixture();
    let id = uuid::Uuid::new_v4().to_string();
    catalog
        .sync_script_configs(
            &lib.state.packages[0],
            &[ScriptCatalogItem {
                script_id: id.clone(),
                source_icon: None,
                name: "Example script".into(),
                revision: 3,
                chord: None,
            }],
        )
        .unwrap();
    catalog
        .set_activity_policy(
            SCRIPT_PLUGIN,
            "synthetic",
            "local",
            &PolicyChange::Risk(RiskPolicy::Deny),
        )
        .unwrap();
    lib.refresh(&catalog).unwrap();
    let submit = |lib: &mut Library, target: TargetId, entry| {
        lib.prepare_target(&catalog, target, None, None, PanelContext::default(), entry)
    };
    for action in [SCRIPT_MANAGE, SCRIPT_RUN] {
        let target = TargetId::action(SCRIPT_PLUGIN, action);
        let previous = lib.state.activity.script_settings_request;
        assert!(matches!(
            submit(&mut lib, target.clone(), ActionEntrypoint::Palette),
            Ok(PanelReceipt::ScriptSettings)
        ));
        assert_eq!(lib.state.activity.script_settings_request, previous);
        assert!(matches!(
            submit(&mut lib, target, ActionEntrypoint::Wheel),
            Ok(PanelReceipt::ScriptSettings)
        ));
        assert_ne!(lib.state.activity.script_settings_request, previous);
    }
    let named = TargetId {
        plugin: SCRIPT_PLUGIN.into(),
        action: SCRIPT_RUN.into(),
        config: Some(id),
    };
    assert!(submit(&mut lib, named.clone(), ActionEntrypoint::Wheel).is_err());
    assert!(lib.state.activity.prompt.is_none());
    catalog
        .set_activity_policy(
            SCRIPT_PLUGIN,
            "synthetic",
            "local",
            &PolicyChange::Risk(RiskPolicy::Confirm),
        )
        .unwrap();
    lib.read_activity(&catalog).unwrap();
    assert!(matches!(
        submit(&mut lib, named, ActionEntrypoint::Palette),
        Ok(PanelReceipt::Confirmation(_))
    ));
    assert!(lib.live.is_empty());
    assert!(catalog.task_rows(None).unwrap().is_empty());
}
