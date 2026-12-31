use super::*;
use crate::catalog::wheel::{WheelLayout, WheelScene};
use serde_json::json;
use std::time::Instant;

const PLUGIN: &str = "org.lesportal.example";
const APP: &str = "notepad.exe";

#[test]
fn wheel_save_conflict_publishes_committed_layout_for_discard() {
    let root = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(root.path()).unwrap();
    let mut library = Library::default();
    library.refresh(&catalog).unwrap();
    let mut draft = library.state.wheel.as_ref().clone();
    let mut external = draft.clone();
    external.scenes.push(WheelScene::legacy_app(APP));
    external
        .slots
        .entry(APP.into())
        .or_default()
        .insert(1, None);
    external.revision = catalog.save_wheel(&external).unwrap();
    draft.slots.entry(APP.into()).or_default().insert(2, None);

    let (reply, received) = async_channel::bounded(1);
    assert!(
        library
            .apply(
                Command::Wheel(WheelCommand::Save { draft, reply }),
                &catalog
            )
            .is_err()
    );
    assert!(received.recv_blocking().unwrap().is_err());
    assert_eq!(*library.state.wheel, external);
    assert_eq!(catalog.wheel_layout().unwrap(), external);
    let log = std::fs::read_to_string(catalog.platform_dir().join("wheel-config.log")).unwrap();
    assert!(log.contains("stage=revision_conflict"));
    assert!(!log.contains(APP));
}

#[test]
fn m4_wheel_rejects_synthetic_high_risk_write_before_dispatch() {
    use crate::catalog::activity::{PolicyChange, RiskPolicy};
    let root = tempfile::tempdir().unwrap();
    let c = Catalog::open(root.path()).unwrap();
    let mut manifest: Value = serde_json::from_slice(include_bytes!(
        "../../../../examples/process-plugin/package/manifest.json"
    ))
    .unwrap();
    let plugin = "org.lesportal.fixture.risk";
    manifest["pluginId"] = json!(plugin);
    manifest["runtime"] = json!({"mode":"onDemand"});
    manifest["requiredFeatures"]
        .as_array_mut()
        .unwrap()
        .push(json!("runtime.control"));
    let write = manifest["actions"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|a| a["actionId"] == "example-file")
        .unwrap();
    assert_eq!(write["risk"], "write");
    write["risk"] = json!("destructive");
    c.connection().unwrap().execute(
        "INSERT INTO installations(plugin_id,manifest,content_hash,source,enabled) VALUES(?1,?2,'synthetic-m4','fixture',1)",
        rusqlite::params![plugin,serde_json::to_vec(&manifest).unwrap()]).unwrap();
    c.set_activity_policy(
        plugin,
        "synthetic-m4",
        "fixture",
        &PolicyChange::Risk(RiskPolicy::Confirm),
    )
    .unwrap();
    let mut lib = Library::default();
    lib.refresh(&c).unwrap();
    let entry = lib
        .state
        .panel_entries()
        .into_iter()
        .find(|e| e.target.action == "example-file")
        .unwrap();
    let mut draft = lib.state.wheel.as_ref().clone();
    draft
        .slots
        .entry(String::new())
        .or_default()
        .insert(0, Some(entry.wheel_binding()));
    let (reply, saved) = async_channel::bounded(1);
    lib.apply(Command::Wheel(WheelCommand::Save { draft, reply }), &c)
        .unwrap();
    saved.recv_blocking().unwrap().unwrap();
    let before = c.task_rows(None).unwrap().len();
    let (cmd, rx) = wheel_request(&lib.state, "");
    lib.apply(cmd, &c).unwrap();
    let PanelReceipt::Confirmation(token) = rx.recv_blocking().unwrap().unwrap() else {
        panic!("高风险写入跳过了确认")
    };
    assert!(!lib.state.activity.prompt.as_ref().unwrap().is_panel());
    assert_eq!(c.task_rows(None).unwrap().len(), before);
    lib.apply(
        Command::Activity(ActivityCommand::Dismiss(token.clone())),
        &c,
    )
    .unwrap();
    let after = c.task_rows(None).unwrap().len();
    assert_eq!((before, after), (0, 0));
    assert!(lib.state.activity.prompt.is_none() && lib.live.is_empty());
    assert!(!root.path().join("data/plugins").join(plugin).exists());
    println!(
        "source=wheel/global fixture=synthetic-high-risk plugin={plugin} action=example-file risk=destructive confirmation={token} decision=dismiss before={before} after={after} plugin_processes=0 plugin_files=0"
    );
}

fn wait_state(conn: &Connection, check: impl Fn(&LibraryState) -> bool) -> Arc<LibraryState> {
    let started = Instant::now();
    let mut last = None;
    loop {
        match conn.updates.try_recv() {
            Ok(state) => {
                if check(&state) {
                    return state;
                }
                last = Some(state);
            }
            Err(async_channel::TryRecvError::Closed) => panic!("目录服务意外退出"),
            Err(async_channel::TryRecvError::Empty) => thread::sleep(Duration::from_millis(10)),
        }
        if started.elapsed() > Duration::from_secs(30) {
            panic!(
                "等待后台状态超时，最近消息 {:?}，插件问题 {:?}",
                last.as_ref().and_then(|s| s.notice.as_ref()),
                last.as_ref().map(|s| &s.issues)
            );
        }
    }
}

fn wheel_request(
    state: &LibraryState,
    source: &str,
) -> (
    Command,
    async_channel::Receiver<Result<PanelReceipt, String>>,
) {
    let binding = state.wheel.effective(source, 0).0.unwrap().clone();
    let contract = state.wheel_entry(&binding).unwrap().contract;
    let (reply, rx) = async_channel::bounded(1);
    (
        Command::Wheel(WheelCommand::Submit {
            trigger: WheelTrigger {
                wheel_revision: state.wheel.revision,
                source: source.into(),
                slot: 0,
                binding,
                contract,
            },
            context: PanelContext {
                app: Some(APP.into()),
                ..Default::default()
            },
            reply,
        }),
        rx,
    )
}

fn save(conn: &Connection, draft: WheelLayout) -> Arc<LibraryState> {
    let (reply, rx) = async_channel::bounded(1);
    conn.commands
        .send(Command::Wheel(WheelCommand::Save { draft, reply }))
        .unwrap();
    let revision = rx.recv_blocking().unwrap().unwrap();
    wait_state(conn, |s| s.wheel.revision == revision)
}

fn check_task(
    conn: &Connection,
    id: &str,
    target: &TargetId,
    expected: &str,
    source: &str,
) -> Arc<LibraryState> {
    let state = wait_state(conn, |s| {
        s.activity
            .tasks
            .iter()
            .any(|t| t.id == id && t.status == "已完成")
    });
    assert_eq!(state.notice, None, "正常提交动作后主页面应保持安静");
    let task = state.activity.tasks.iter().find(|t| t.id == id).unwrap();
    assert_eq!(
        (
            task.plugin.as_str(),
            task.action.as_str(),
            task.config.as_ref()
        ),
        (PLUGIN, "echo", target.config.as_ref())
    );
    let output = state.sessions[PLUGIN]
        .executions
        .iter()
        .find(|e| e.id == id)
        .unwrap();
    assert_eq!(
        output.state,
        ExecutionState::Succeeded(json!({"text":expected}).into())
    );
    assert!(task.detail.is_none());
    conn.commands
        .send(Command::Activity(ActivityCommand::TaskDetail(Some(
            id.into(),
        ))))
        .unwrap();
    let state = wait_state(conn, |s| {
        s.activity
            .tasks
            .iter()
            .any(|t| t.id == id && t.detail.is_some())
    });
    let task = state.activity.tasks.iter().find(|t| t.id == id).unwrap();
    assert!(task.detail.as_deref().unwrap().contains(expected));
    assert!(
        state
            .activity
            .tasks
            .iter()
            .filter(|t| t.id != id)
            .all(|t| t.detail.is_none())
    );
    println!(
        "source={source} plugin={PLUGIN} action=echo config={:?} execution={id} status={} result={expected} count={}",
        task.config,
        task.status,
        state.activity.tasks.len()
    );
    state
}

fn submit_wheel(
    conn: &Connection,
    state: &LibraryState,
    source: &str,
    target: &TargetId,
    expected: &str,
) -> Arc<LibraryState> {
    let (cmd, rx) = wheel_request(state, source);
    conn.commands.send(cmd).unwrap();
    let PanelReceipt::Submitted(id) = rx.recv_blocking().unwrap().unwrap() else {
        panic!("回显意外要求风险确认")
    };
    check_task(
        conn,
        &id,
        target,
        expected,
        if source.is_empty() {
            "wheel/global"
        } else {
            source
        },
    )
}

fn isolated_case_directory(prefix: &str) -> PathBuf {
    let base = PathBuf::from(std::env::var_os("LESPORTAL_M4_CASE_DIR").unwrap());
    tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(base)
        .unwrap()
        .keep()
}

fn check_fixture_path(entry: &std::path::Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    let units = entry.as_os_str().encode_wide().count();
    if units >= 260 {
        return Err(format!(
            "验收插件启动路径过长（{units} 个 UTF-16 单元）：{}。请通过 --case-root 指定较短目录。",
            entry.display()
        ));
    }
    Ok(())
}

fn check_installed_fixture(root: &std::path::Path, staged: &crate::catalog::StagedPackage) {
    let entry = root
        .canonicalize()
        .unwrap()
        .join("plugins")
        .join(&staged.hash)
        .join(&staged.manifest.entrypoint);
    check_fixture_path(&entry).unwrap();
}

#[test]
fn fixture_path_limit_uses_the_actual_utf16_launch_path() {
    let short = PathBuf::from("a".repeat(259));
    assert!(check_fixture_path(&short).is_ok());
    let long = PathBuf::from(format!("{}🦀", "a".repeat(258)));
    let error = check_fixture_path(&long).unwrap_err();
    assert!(
        error.contains("260")
            && error.contains(long.to_str().unwrap())
            && error.contains("--case-root")
    );
}

#[test]
#[ignore = "需要独立的 M4 发行示例 ZIP 和后台证据目录"]
fn m4_release_echo_wheel_identity_and_lifecycle() {
    let zip = PathBuf::from(std::env::var_os("LESPORTAL_M4_EXAMPLE_ZIP").unwrap());
    let root = isolated_case_directory("e-");
    println!("case={} zip={}", root.display(), zip.display());
    let catalog = Catalog::open(&root).unwrap();
    check_installed_fixture(&root, &catalog.stage_install(&zip).unwrap());
    drop(catalog);
    let (service, conn) = LibraryService::open(root.clone()).unwrap();
    let empty = wait_state(&conn, |s| s.writable);
    assert!(empty.wheel.slots.is_empty() && empty.panel_entries().is_empty());
    conn.commands.send(Command::Import(zip.clone())).unwrap();
    let state = wait_state(&conn, |s| s.runtime_discoverable(PLUGIN));
    assert!(state.packages[0].enabled);
    let original = state
        .panel_entries()
        .into_iter()
        .find(|e| e.target.action == "echo")
        .unwrap();
    conn.commands
        .send(Command::Activity(ActivityCommand::SetPolicy {
            plugin: PLUGIN.into(),
            hash: state.packages[0].content_hash.clone(),
            source: state.packages[0].source.clone(),
            change: crate::catalog::activity::PolicyChange::Retention(1),
        }))
        .unwrap();
    for name in ["甲", "乙"] {
        let (reply, rx) = async_channel::bounded(1);
        conn.commands
            .send(Command::Panel(PanelCommand::Save {
                target: original.target.clone(),
                contract: original.contract.clone(),
                name: format!("回显{name}"),
                input: json!({"text":name}),
                reply: Some(reply),
            }))
            .unwrap();
        rx.recv_blocking().unwrap().unwrap();
    }
    let state = wait_state(&conn, |s| {
        s.panel_entries().iter().any(|e| e.title == "回显乙")
    });
    let entry = |name: &str| {
        state
            .panel_entries()
            .into_iter()
            .find(|e| e.title == name)
            .unwrap()
    };
    let a = entry("回显甲");
    let b = entry("回显乙");
    assert_ne!(a.target, b.target);
    let mut draft = state.wheel.as_ref().clone();
    draft.scenes.push(WheelScene::legacy_app(APP));
    draft
        .slots
        .entry(String::new())
        .or_default()
        .insert(0, Some(a.wheel_binding()));
    draft
        .slots
        .entry(APP.into())
        .or_default()
        .insert(0, Some(b.wheel_binding()));
    let state = save(&conn, draft);
    assert_eq!(
        state.wheel.effective("write.exe", 0),
        (Some(&a.wheel_binding()), false)
    );
    let state = submit_wheel(&conn, &state, APP, &b.target, "乙");
    let state = submit_wheel(&conn, &state, "", &a.target, "甲");
    assert_eq!(state.activity.tasks.len(), 2);
    let (stale, rx) = wheel_request(&state, APP);
    let Command::Wheel(WheelCommand::Submit { trigger, .. }) = &stale else {
        unreachable!()
    };
    let check_selection = || {
        let (reply, response) = mpsc::sync_channel(1);
        conn.commands
            .send(Command::SelectionNeeded {
                trigger: SelectionTrigger::Wheel(trigger.clone()),
                reply,
            })
            .unwrap();
        response.recv_timeout(Duration::from_secs(5)).unwrap()
    };
    assert!(check_selection().unwrap().is_none());
    let mut draft = state.wheel.as_ref().clone();
    draft.slots.get_mut(APP).unwrap().remove(&0);
    save(&conn, draft);
    assert!(check_selection().unwrap_err().contains("已改变"));
    conn.commands.send(stale).unwrap();
    let reason = rx.recv_blocking().unwrap().unwrap_err();
    assert!(reason.contains("已改变"));
    println!("stale_slot_reason={reason} count_before=2");
    let (reply, rx) = async_channel::bounded(1);
    conn.commands
        .send(Command::Panel(PanelCommand::Rename {
            target: a.target.clone(),
            name: "甲的新名称".into(),
            reply: Some(reply),
        }))
        .unwrap();
    rx.recv_blocking().unwrap().unwrap();
    service.shutdown().unwrap();

    // 只写入合成键位；不向桌面模块发送注册或探测请求。
    let c = Catalog::open(&root).unwrap();
    assert_eq!(c.task_rows(None).unwrap().len(), 2);
    c.bind_action(
        PLUGIN,
        "echo",
        "1.0.0",
        b.target.config.as_deref(),
        false,
        Some("Ctrl+Alt+Q"),
    )
    .unwrap();
    drop(c);
    let (service, conn) = LibraryService::open(root.clone()).unwrap();
    let state = wait_state(&conn, |s| s.runtime_discoverable(PLUGIN));
    assert_eq!(
        state.wheel_entry(&a.wheel_binding()).unwrap().title,
        "甲的新名称"
    );
    assert_eq!(
        state.wheel.effective(APP, 0),
        (Some(&a.wheel_binding()), false)
    );
    let state = submit_wheel(&conn, &state, APP, &a.target, "甲");
    let key = state.activity.bindings[0].clone();
    let (contract, _) = state.binding_context(&key).unwrap();
    conn.commands
        .send(Command::Activity(ActivityCommand::HotkeyWithContext(
            key,
            contract,
            PanelContext::default(),
        )))
        .unwrap();
    let state = wait_state(&conn, |s| {
        s.activity.tasks.len() == 4 && s.activity.tasks[0].status == "已完成"
    });
    let task = &state.activity.tasks[0];
    assert_eq!(task.config, b.target.config);
    assert!(
        state.sessions[PLUGIN]
            .executions
            .iter()
            .any(|e| e.id == task.id
                && e.state == ExecutionState::Succeeded(json!({"text":"乙"}).into()))
    );
    println!(
        "source=synthetic-hotkey plugin={PLUGIN} action=echo config={:?} execution={} result=乙 count=4",
        task.config, task.id
    );
    let (reply, rx) = async_channel::bounded(1);
    conn.commands
        .send(Command::Panel(PanelCommand::Submit {
            target: a.target.clone(),
            contract: a.contract.clone(),
            input: Some(json!({"text":"仅本次"})),
            context: PanelContext::default(),
            reply,
        }))
        .unwrap();
    let PanelReceipt::Submitted(id) = rx.recv_blocking().unwrap().unwrap() else {
        panic!("意外确认")
    };
    let state = check_task(&conn, &id, &a.target, "仅本次", "panel");
    assert_eq!(state.panel_input(&a.target).unwrap()["text"], "甲");
    assert_eq!(
        state.panel_input(&original.target).unwrap()["text"],
        "你好，LesPortal"
    );
    let (stale, rx) = wheel_request(&state, APP);
    conn.commands.send(Command::Disable(PLUGIN.into())).unwrap();
    conn.commands.send(stale).unwrap();
    let reason = rx.recv_blocking().unwrap().unwrap_err();
    println!("disabled_target_reason={reason} count_before=5");
    service.shutdown().unwrap();
    let c = Catalog::open(&root).unwrap();
    assert_eq!(c.task_rows(None).unwrap().len(), 5);
    c.begin_uninstall(PLUGIN, false).unwrap();
    c.uninstall(PLUGIN, false).unwrap();
    assert_eq!(
        c.wheel_layout().unwrap().effective(APP, 0).0,
        Some(&a.wheel_binding())
    );
    let staged = c.stage_install(&zip).unwrap();
    let restored = c.install_staged(staged).unwrap();
    assert!(!restored.enabled);
    assert!(
        restored
            .named_configs
            .iter()
            .any(|x| Some(&x.id) == a.target.config.as_ref() && x.name == "甲的新名称")
    );
    drop(c);
    let (service, conn) = LibraryService::open(root.clone()).unwrap();
    let disabled = wait_state(&conn, |s| s.writable);
    assert!(disabled.wheel_entry(&a.wheel_binding()).is_err());
    conn.commands.send(Command::Import(zip)).unwrap();
    let unchanged = wait_state(&conn, |s| s.imported.is_some());
    assert!(!unchanged.packages[0].enabled);
    conn.commands
        .send(Command::Governance(GovernanceCommand::Enable {
            plugin: PLUGIN.into(),
            hash: restored.content_hash,
            source: restored.source,
        }))
        .unwrap();
    let ready = wait_state(&conn, |s| s.runtime_discoverable(PLUGIN));
    let state = submit_wheel(&conn, &ready, APP, &a.target, "甲");
    assert_eq!(state.activity.tasks.len(), 6);
    let action = state
        .panel_entries()
        .into_iter()
        .find(|e| e.target.action == "print-selection")
        .unwrap();
    let mut draft = state.wheel.as_ref().clone();
    draft
        .slots
        .entry(String::new())
        .or_default()
        .insert(1, Some(action.wheel_binding()));
    let state = save(&conn, draft);
    let pinned = state.wheel.effective("", 1).0.unwrap().clone();
    let context = PanelContext {
        app: Some(APP.into()),
        selection: Some("起手时的合成选区".into()),
        ..Default::default()
    };
    let (reply, rx) = async_channel::bounded(1);
    conn.commands
        .send(Command::Wheel(WheelCommand::Submit {
            trigger: WheelTrigger {
                wheel_revision: state.wheel.revision,
                source: String::new(),
                slot: 1,
                contract: state.wheel_entry(&pinned).unwrap().contract,
                binding: pinned,
            },
            context,
            reply,
        }))
        .unwrap();
    let PanelReceipt::Submitted(id) = rx.recv_blocking().unwrap().unwrap() else {
        panic!("意外确认")
    };
    let state = wait_state(&conn, |s| {
        s.activity
            .tasks
            .iter()
            .any(|t| t.id == id && t.status == "已完成")
    });
    let execution = state.sessions[PLUGIN]
        .executions
        .iter()
        .find(|e| e.id == id)
        .unwrap();
    let expected = json!({"text":"起手时的合成选区","sourceApp":APP});
    assert_eq!(
        execution.state,
        ExecutionState::Succeeded(expected.clone().into())
    );
    assert_eq!(state.activity.tasks.len(), 7);
    println!(
        "source=wheel/global origin_app={APP} plugin={PLUGIN} action=print-selection execution={id} result={expected} count=7"
    );
    service.shutdown().unwrap();
    let c = Catalog::open(&root).unwrap();
    c.begin_uninstall(PLUGIN, true).unwrap();
    c.uninstall(PLUGIN, true).unwrap();
    assert!(c.wheel_layout().unwrap().effective(APP, 0).0.is_none());
    assert!(c.task_rows(None).unwrap().is_empty());
    assert!(c.bindings().unwrap().is_empty());
    println!(
        "disabled_count_after=5 retained_wheel=restored repeat_import_enabled=false direct_enable=true permanently_removed=plugin_slots,history,hotkeys"
    );
}

#[test]
#[ignore = "需要隔离的发行示例 ZIP 和证据目录"]
fn release_manager_handles_cancel_exit_and_terminal_history_under_a_writer_lock() {
    let root = isolated_case_directory("m-");
    let zip = PathBuf::from(std::env::var_os("LESPORTAL_M4_EXAMPLE_ZIP").unwrap());
    let catalog = Catalog::open(&root).unwrap();
    let staged = catalog.stage_install(&zip).unwrap();
    check_installed_fixture(&root, &staged);
    let package = catalog.install_staged(staged).unwrap();
    catalog
        .set_enabled(&package.manifest.plugin_id, true)
        .unwrap();
    drop(catalog);

    let (service, conn) = LibraryService::open(root.clone()).unwrap();
    let state = wait_state(&conn, |s| s.runtime_discoverable(PLUGIN));
    let action = state
        .panel_entries()
        .into_iter()
        .find(|e| e.target.action == "echo")
        .unwrap();
    let (reply, rx) = async_channel::bounded(1);
    conn.commands
        .send(Command::Panel(PanelCommand::Submit {
            target: action.target,
            contract: action.contract,
            input: Some(json!({"text":"写锁验收","delayMs":2400})),
            context: PanelContext::default(),
            reply,
        }))
        .unwrap();
    let PanelReceipt::Submitted(id) = rx.recv_blocking().unwrap().unwrap() else {
        panic!("合成回显应被受理");
    };
    wait_state(&conn, |s| {
        s.sessions[PLUGIN]
            .executions
            .iter()
            .any(|e| e.id == id && e.state == ExecutionState::Running)
    });
    let db = rusqlite::Connection::open(root.join("data/platform/platform.sqlite")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let cancel_at = Instant::now();
    conn.commands
        .send(Command::Runtime(RuntimeCommand::Cancel {
            plugin: PLUGIN.into(),
            execution: id.clone(),
        }))
        .unwrap();
    wait_state(&conn, |s| {
        s.runtime
            .force_review
            .get(PLUGIN)
            .is_some_and(|(_, e)| e == &id)
    });
    let cancel = cancel_at.elapsed();
    let exit_at = Instant::now();
    conn.commands
        .send(Command::Activity(ActivityCommand::RequestExit))
        .unwrap();
    wait_state(&conn, |s| s.activity.choosing_exit);
    let exit = exit_at.elapsed();
    conn.commands
        .send(Command::Activity(ActivityCommand::KeepRunning))
        .unwrap();
    wait_state(&conn, |s| !s.activity.closing);
    wait_state(&conn, |s| {
        s.sessions[PLUGIN]
            .executions
            .iter()
            .any(|e| e.id == id && matches!(e.state, ExecutionState::Succeeded(_)))
    });
    let before: Option<i64> = db
        .query_row(
            "SELECT finished FROM task_history WHERE id=?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(before.is_none());
    let (reply, rx) = mpsc::sync_channel(1);
    let ping = Instant::now();
    conn.commands
        .send(Command::SelectionNeeded {
            trigger: SelectionTrigger::Panel,
            reply,
        })
        .unwrap();
    rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
    let ping = ping.elapsed();
    db.execute_batch("ROLLBACK").unwrap();
    wait_state(&conn, |s| {
        s.activity
            .tasks
            .iter()
            .any(|t| t.id == id && t.status == "已完成")
    });
    service.shutdown().unwrap();
    let finished: i64 = db
        .query_row(
            "SELECT count(*) FROM task_history WHERE id=?1 AND finished IS NOT NULL",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(finished, 1);
    assert!(cancel < Duration::from_secs(2) && exit < Duration::from_secs(2));
    println!(
        "execution={id} writer_lock=true cancel_ms={} exit_ms={} terminal_query_ms={} persisted_terminal_rows={finished}",
        cancel.as_millis(),
        exit.as_millis(),
        ping.as_millis()
    );
}
