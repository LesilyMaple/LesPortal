use super::*;
use lesportal_protocol::ActionEntrypoint::{self, Palette, Shortcut, Wheel};

fn listed_entries(state: &LibraryState, target: &TargetId) -> [bool; 3] {
    [Palette, Wheel, Shortcut].map(|entry| {
        state
            .entries_for(entry)
            .iter()
            .any(|candidate| &candidate.target == target)
    })
}

#[test]
fn plugin_declaration_limits_user_choices_and_panel_submission() {
    let (_root, catalog, mut library) = catalog_fixture("destructive");
    library.state.writable = true;
    set_test_risk(&catalog, &mut library, RiskPolicy::Confirm);
    let mut manifest = serde_json::to_value(&library.state.packages[0].manifest).unwrap();
    let action = manifest["actions"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|a| a["actionId"] == "echo")
        .unwrap();
    action["supportedEntrypoints"] = json!(["wheel"]);
    catalog
        .connection()
        .unwrap()
        .execute(
            "UPDATE installations SET manifest=?1 WHERE plugin_id=?2",
            params![serde_json::to_vec(&manifest).unwrap(), PLUGIN],
        )
        .unwrap();
    library.refresh(&catalog).unwrap();
    let target = TargetId::action(PLUGIN, "echo");
    let contract = library.state.packages[0].action_contract("echo").unwrap();
    assert_eq!(
        listed_entries(&library.state, &target),
        [false, true, false]
    );
    assert!(
        library
            .set_entrypoint(&catalog, &target, Palette, true, &contract)
            .is_err()
    );
    let (reply, receipt) = async_channel::bounded(1);
    let submit = PanelCommand::Submit {
        target,
        contract,
        input: Some(json!({"text": "draft"})),
        context: PanelContext::default(),
        reply,
    };
    assert!(library.apply(Command::Panel(submit), &catalog).is_err());
    assert!(receipt.try_recv().unwrap().is_err());
    assert!(library.state.activity.prompt.is_none());
    assert!(catalog.task_rows(None).unwrap().is_empty());
}

#[test]
fn entrypoint_choices_isolate_named_configs_and_keep_their_existing_bindings() {
    let (root, catalog, mut library) = catalog_fixture("readOnly");
    library.state.writable = true;
    let contract = library.state.packages[0].action_contract("echo").unwrap();
    for name in ["甲", "乙"] {
        catalog
            .store_config(
                PLUGIN,
                "echo",
                &contract,
                &json!({"text": name}),
                Some(name),
            )
            .unwrap();
    }
    library.refresh(&catalog).unwrap();
    let entries = library.state.panel_entries();
    let first = entries.iter().find(|entry| entry.title == "甲").unwrap();
    let second = entries.iter().find(|entry| entry.title == "乙").unwrap();
    let base = TargetId::action(PLUGIN, "echo");
    let mut layout = catalog.wheel_layout().unwrap();
    let wheel = first.wheel_binding();
    layout
        .slots
        .entry(String::new())
        .or_default()
        .insert(0, Some(wheel.clone()));
    catalog.save_wheel(&layout).unwrap();
    catalog
        .bind_action(
            PLUGIN,
            "echo",
            "1.0.0",
            first.target.config.as_deref(),
            false,
            Some("Ctrl+Alt+Q"),
        )
        .unwrap();
    library.refresh(&catalog).unwrap();
    let key = catalog.bindings().unwrap().pop().unwrap();
    let gesture = WheelTrigger {
        wheel_revision: library.state.wheel.revision,
        source: String::new(),
        slot: 0,
        binding: wheel.clone(),
        contract: first.contract.clone(),
    };
    let change = |library: &mut Library, c: &Catalog, entry: ActionEntrypoint, enabled| {
        library
            .apply(
                Command::Panel(PanelCommand::SetEntrypoint {
                    target: first.target.clone(),
                    entry,
                    enabled,
                    expected_contract: contract.clone(),
                    reply: None,
                }),
                c,
            )
            .unwrap();
    };

    for (entry, expected) in [
        (Palette, [false, true, true]),
        (Wheel, [false, false, true]),
        (Shortcut, [false, false, false]),
    ] {
        change(&mut library, &catalog, entry, false);
        assert_eq!(listed_entries(&library.state, &first.target), expected);
        assert_eq!(gesture.resolve(&library.state).is_ok(), expected[1]);
        assert_eq!(library.state.binding_context(&key).is_some(), expected[2]);
        assert_eq!(listed_entries(&library.state, &second.target), [true; 3]);
        assert_eq!(listed_entries(&library.state, &base), [true; 3]);
    }

    drop(library);
    drop(catalog);
    let reopened = Catalog::open(root.path()).unwrap();
    let mut library = Library::default();
    library.state.writable = true;
    library.refresh(&reopened).unwrap();
    assert_eq!(listed_entries(&library.state, &first.target), [false; 3]);
    assert_eq!(listed_entries(&library.state, &second.target), [true; 3]);
    assert_eq!(library.state.wheel.effective("", 0).0, Some(&wheel));
    assert!(reopened.bindings().unwrap().contains(&key));

    change(&mut library, &reopened, Shortcut, true);
    assert_eq!(
        listed_entries(&library.state, &first.target),
        [false, false, true]
    );
    assert!(library.state.binding_context(&key).is_some());
    assert!(gesture.resolve(&library.state).is_err());
    change(&mut library, &reopened, Wheel, true);
    let (_, _, input) = gesture.resolve(&library.state).unwrap();
    assert_eq!(input["text"], "甲");
}
