use super::*;
use lesportal_protocol::pipe::{client_has_data, connect_client};
use serde_json::json;

#[test]
fn process_exit_diagnostic_preserves_the_windows_code_and_verified_stop_cause() {
    use std::os::windows::process::ExitStatusExt;

    for (raw, requested, cleanup, explicit, category, level) in [
        (0, false, false, false, "PLUGIN_EXITED_0x00000000", "info"),
        (0, true, false, false, "PLUGIN_STOPPED_0x00000000", "info"),
        (1, false, false, false, "PLUGIN_EXIT_ERROR_0x00000001", "error"),
        (1, true, true, false, "PLUGIN_HOST_TERMINATED_0x00000001", "warn"),
        (0xC0000409, false, false, false, "PLUGIN_EXIT_ERROR_0xC0000409", "error"),
        (0xC0000409, true, true, false, "PLUGIN_STOP_ERROR_0xC0000409", "error"),
        (0x4C500001, true, false, true, "PLUGIN_FORCE_STOPPED_0x4C500001", "warn"),
    ] {
        let exit = ExitContext {
            stop_requested: requested,
            cleanup_terminated: cleanup,
        }
        .diagnostic(ExitStatus::from_raw(raw), explicit)
        .unwrap();
        assert_eq!((exit.category.as_str(), exit.level), (category, level));
    }
}

#[test]
fn pipe_backpressure_closes_admission_and_cancel_but_drains_the_first_result() {
    let dir = tempfile::tempdir().unwrap();
    let mut manifest = Manifest::parse(include_bytes!(
        "../../../../examples/process-plugin/package/manifest.json"
    ))
    .unwrap();
    let identity = Instance {
        probe_from: None,
        standby: false,
        plugin_id: manifest.plugin_id.clone(),
        runtime_id: Uuid::new_v4().to_string(),
        generation: 1,
    };
    let (requests, receiver) = mpsc::sync_channel(8);
    let mut session = Session {
        state: Arc::new(Mutex::new(SessionSnapshot::starting(&identity))),
        actions: manifest.actions.clone(),
        modern: false,
        requests,
        stopping: Arc::default(),
        worker: None,
    };
    let enqueue = |id: &str, action: &str, input: Value| {
        session.state.lock().unwrap().executions.push(Execution {
            id: id.into(),
            action_id: action.into(),
            result: None,
            state: ExecutionState::Queued,
        });
        session
            .requests
            .send(Invocation {
                timing: CallTiming::default(),
                origin: Default::default(),
                foreground: None,
                id: id.into(),
                action_id: action.into(),
                input,
                limit: 2,
                risk: None,
            })
            .unwrap();
    };
    enqueue("first", "echo", json!({"text": "返回"}));
    enqueue(
        "large",
        "print-selection",
        json!({"selectedText": "界".repeat(65_000)}),
    );
    enqueue("local", "echo", json!({"text": "取消本地排队"}));
    {
        let mut snapshot = session.state.lock().unwrap();
        snapshot.set_phase(SessionPhase::Ready { pid: process::id() });
        assert!(snapshot.ready_for_calls());
        snapshot.executions[0].state = ExecutionState::Running;
    }
    assert!(
        session
            .cancel("first")
            .unwrap_err()
            .contains("CANCEL_UNSUPPORTED")
    );
    assert!(
        session
            .stopping
            .pending_cancellations
            .lock()
            .unwrap()
            .is_empty()
    );
    session.state.lock().unwrap().executions[0].state = ExecutionState::Queued;
    for action in [&mut manifest.actions, &mut session.actions] {
        action
            .iter_mut()
            .find(|a| a.action_id == "echo")
            .unwrap()
            .cancellation = "cooperative".into();
    }

    let package = RuntimePackage::test_package(manifest, dir.path());
    let name = format!("{PIPE_PREFIX}{}", Uuid::new_v4());
    let server = Server::create(&name).unwrap();
    let mut client = connect_client(&name, process::id()).unwrap();
    assert!(server.connected_to(process::id()).unwrap());
    let state = session.state.clone();
    let stopping = session.stopping.clone();
    thread::scope(|scope| {
        let worker_identity = &identity;
        let worker = scope.spawn(move || {
            dispatch::drive(
                &package,
                worker_identity,
                &server,
                || Ok(false),
                &receiver,
                &state,
                &stopping,
                &[],
            )
        });
        let deadline = Instant::now() + ACK * 3;
        while !client_has_data(&client).unwrap() {
            assert!(Instant::now() < deadline, "未收到首个动作");
            thread::sleep(POLL);
        }
        assert!(matches!(read_frame(&mut client).unwrap().message,
            Message::Invoke { execution_id, .. } if execution_id == "first"));
        while !session.state.lock().unwrap().write_closed {
            assert!(Instant::now() < deadline, "未观察到写侧背压");
            thread::sleep(POLL);
        }
        assert!(!session.snapshot().ready_for_calls());
        assert!(!session.allow_new_executions());
        assert!(
            session
                .cancel("first")
                .unwrap_err()
                .contains("IPC_WRITE_CLOSED")
        );
        assert_eq!(
            session.execution_state("first"),
            Some(ExecutionState::Pending)
        );
        assert!(
            session
                .stopping
                .pending_cancellations
                .lock()
                .unwrap()
                .is_empty()
        );
        session.cancel("local").unwrap();
        assert_eq!(
            session.execution_state("local"),
            Some(ExecutionState::Cancelled)
        );
        assert!(
            session
                .submit(
                    "new",
                    "echo",
                    json!({"text": "新请求"}),
                    "rejectDuplicate",
                    false,
                    Default::default(),
                    0,
                    &Default::default(),
                    |_, _| panic!("写侧关闭后不应创建任务记录")
                )
                .is_err()
        );
        for message in [
            Message::Accepted {
                execution_id: "first".into(),
            },
            Message::Result {
                execution_id: "first".into(),
                output: json!({"text": "返回"}),
            },
        ] {
            write_frame(&mut client, &identity.frame(message)).unwrap();
        }
        let failure = worker.join().unwrap().unwrap_err();
        use std::os::windows::process::ExitStatusExt;
        let pid = process::id();
        let message = failure.to_string();
        assert_eq!(
            unexpected_exit_phase(
                &session.snapshot().phase,
                Err(failure),
                pid,
                ExitStatus::from_raw(1),
                false
            ),
            SessionPhase::Failed(message),
        );
        let unregistered = unexpected_exit_phase(
            &SessionPhase::Handshaking { pid },
            Err(io::Error::new(io::ErrorKind::TimedOut, "握手超时")),
            pid,
            ExitStatus::from_raw(1),
            false,
        );
        assert!(
            matches!(unregistered, SessionPhase::Failed(reason) if reason.contains("握手或注册失败"))
        );
    });
    assert_eq!(
        session.execution_state("first"),
        Some(ExecutionState::Succeeded(Arc::new(json!({"text": "返回"}))))
    );
    assert!(
        matches!(session.execution_state("large"), Some(ExecutionState::Failed { code, .. }) if code == "ACTION_UNAVAILABLE")
    );
}

impl Session {
    pub(crate) fn finished_for_recovery(plugin: &str, execution: Execution) -> Self {
        let mut snapshot = SessionSnapshot::starting(&Instance {
            probe_from: None,
            standby: false,
            plugin_id: plugin.into(),
            runtime_id: Uuid::new_v4().to_string(),
            generation: 0,
        });
        snapshot.set_phase(SessionPhase::Failed("fixture exit".into()));
        snapshot.executions.push(execution);
        Self {
            state: Arc::new(Mutex::new(snapshot)),
            actions: Vec::new(),
            modern: false,
            requests: mpsc::sync_channel(1).0,
            stopping: Arc::default(),
            worker: None,
        }
    }
}

#[test]
fn remote_cancel_requires_a_live_dispatcher_and_each_terminal_releases_its_own_hold() {
    let running = |id: &str| Execution {
        id: id.to_owned(),
        action_id: "checkpoint".into(),
        result: None,
        state: ExecutionState::Running,
    };
    let manifest = Manifest::parse(include_bytes!(
        "../../../../examples/process-plugin/package-runtime-a/manifest.json"
    ))
    .unwrap();
    let mut session = Session::finished_for_recovery(&manifest.plugin_id, running("first"));
    session.actions = manifest.actions;
    // The read loop can already have failed while the still-live process is being reaped.
    assert!(!session.snapshot().write_closed);
    assert!(session.cancel("first").is_err());
    assert_eq!(
        session.execution_state("first"),
        Some(ExecutionState::Running)
    );
    {
        let mut s = session.state.lock().unwrap();
        s.set_phase(SessionPhase::Ready { pid: process::id() });
        s.executions.push(running("second"));
    }
    session.cancel("first").unwrap();
    session.cancel("second").unwrap();
    record_state(
        &session.state,
        &session.stopping,
        "first",
        ExecutionState::Cancelled,
    )
    .unwrap();
    {
        let held = session.stopping.pending_cancellations.lock().unwrap();
        assert_eq!(held.len(), 1);
        assert!(held.contains("second"));
    }
    record_state(
        &session.state,
        &session.stopping,
        "second",
        ExecutionState::Succeeded(Arc::new(json!({"text":"finished before cancellation"}))),
    )
    .unwrap();
    assert!(
        session
            .stopping
            .pending_cancellations
            .lock()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn safe_replace_holds_only_dispatched_calls_until_their_terminal_receipts() {
    let manifest = Manifest::parse(include_bytes!(
        "../../../../examples/process-plugin/package-runtime-a/manifest.json"
    ))
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    let catalog = crate::catalog::Catalog::open(root.path()).unwrap();
    catalog.connection().unwrap().execute(
        "INSERT INTO installations(plugin_id,manifest,content_hash,source) VALUES(?1,?2,'hash','local')",
        rusqlite::params![manifest.plugin_id, serde_json::to_vec(&manifest).unwrap()],
    ).unwrap();
    let old_call = |id: &str, state| Execution {
        id: id.into(),
        action_id: "checkpoint".into(),
        result: None,
        state,
    };
    let mut session = Session::finished_for_recovery(
        &manifest.plugin_id,
        old_call("running", ExecutionState::Running),
    );
    session.actions = manifest.actions;
    let (sender, _receiver) = mpsc::sync_channel(1);
    session.requests = sender;
    {
        let mut snapshot = session.state.lock().unwrap();
        snapshot.set_phase(SessionPhase::Ready { pid: process::id() });
        snapshot
            .executions
            .push(old_call("queued", ExecutionState::Queued));
    }
    session
        .submit(
            "replacement",
            "checkpoint",
            json!({}),
            "safeReplace",
            false,
            Default::default(),
            0,
            &Default::default(),
            |action, input| {
                catalog.record_submission(
                    &mut None,
                    &manifest.plugin_id,
                    action,
                    "replacement",
                    "replacement",
                    None,
                    None,
                    input,
                )
            },
        )
        .unwrap();
    assert_eq!(
        session.execution_state("queued"),
        Some(ExecutionState::Cancelled)
    );
    assert_eq!(
        session.execution_state("running"),
        Some(ExecutionState::CancelRequested)
    );
    assert_eq!(
        session.execution_state("replacement"),
        Some(ExecutionState::Queued)
    );
    {
        let held = session.stopping.pending_cancellations.lock().unwrap();
        assert!(
            held.contains("running"),
            "safe replacement must wait for the running call"
        );
        assert!(!held.contains("queued"));
    }
    record_state(
        &session.state,
        &session.stopping,
        "running",
        ExecutionState::Cancelled,
    )
    .unwrap();
    assert!(
        session
            .stopping
            .pending_cancellations
            .lock()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn dispatch_checks_queued_risk_receipts_before_writing_the_invoke_frame() {
    let mut manifest = Manifest::parse(include_bytes!(
        "../../../../examples/process-plugin/package/manifest.json"
    ))
    .unwrap();
    let action = manifest
        .actions
        .iter_mut()
        .find(|a| a.action_id == "echo")
        .unwrap();
    action.risk = "privileged".into();
    action.concurrency = "queue".into();
    let dir = tempfile::tempdir().unwrap();
    let catalog = crate::catalog::Catalog::open(dir.path()).unwrap();
    catalog.connection().unwrap().execute(
        "INSERT INTO installations(plugin_id,manifest,content_hash,source,enabled) VALUES(?1,?2,'hash','local',1)",
        rusqlite::params![manifest.plugin_id, serde_json::to_vec(&manifest).unwrap()],
    ).unwrap();
    let identity = Instance {
        probe_from: None,
        standby: false,
        plugin_id: manifest.plugin_id.clone(),
        runtime_id: Uuid::new_v4().to_string(),
        generation: 1,
    };
    let (requests, receiver) = mpsc::sync_channel(8);
    let mut session = Session {
        state: Arc::new(Mutex::new(SessionSnapshot::starting(&identity))),
        actions: manifest.actions.clone(),
        modern: false,
        requests,
        stopping: Arc::default(),
        worker: None,
    };
    let queue = |session: &mut Session, id: &str, confirmed| {
        session
            .submit(
                id,
                "echo",
                json!({"text":"synthetic","delayMs":0}),
                "queue",
                confirmed,
                Default::default(),
                0,
                &Default::default(),
                |action, input| {
                    catalog.record_submission(
                        &mut None,
                        &manifest.plugin_id,
                        action,
                        id,
                        id,
                        None,
                        None,
                        input,
                    )
                },
            )
            .unwrap();
    };
    queue(&mut session, "previous-confirmation", true);
    session
        .commit_risk_change("deny", || Ok::<_, ()>(()))
        .unwrap();
    session
        .commit_risk_change("allow", || Ok::<_, ()>(()))
        .unwrap();
    queue(&mut session, "previous-allow", false);
    queue(&mut session, "explicit", true);
    assert!(
        session
            .commit_risk_change("deny", || Err::<(), _>("busy"))
            .is_err()
    );
    session
        .commit_risk_change("confirm", || Ok::<_, ()>(()))
        .unwrap();
    let package = RuntimePackage::test_package(manifest, dir.path());
    let name = format!("{PIPE_PREFIX}{}", Uuid::new_v4());
    let server = Server::create(&name).unwrap();
    let mut client = connect_client(&name, process::id()).unwrap();
    assert!(server.connected_to(process::id()).unwrap());
    thread::scope(|scope| {
        let state = session.state.clone();
        let stopping = session.stopping.clone();
        let worker = scope.spawn(move || {
            dispatch::drive(
                &package,
                &identity,
                &server,
                || Ok(false),
                &receiver,
                &state,
                &stopping,
                &[],
            )
        });
        let deadline = Instant::now() + ACK;
        while !client_has_data(&client).unwrap() && Instant::now() < deadline {
            thread::sleep(POLL);
        }
        // Always release the worker before an assertion can unwind the scoped thread.
        let first = client_has_data(&client)
            .unwrap()
            .then(|| read_frame(&mut client).unwrap());
        session.request_stop();
        let _ = worker.join().unwrap();
        assert!(
            matches!(first.map(|f| f.message), Some(Message::Invoke { execution_id, .. }) if execution_id == "explicit")
        );
    });
    for id in ["previous-allow", "previous-confirmation"] {
        assert!(
            matches!(session.execution_state(id), Some(ExecutionState::Failed { code, .. }) if code == "RISK_REVOKED")
        );
    }
}
