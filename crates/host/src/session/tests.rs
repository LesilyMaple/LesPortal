use super::*;
use lesportal_protocol::pipe::{client_has_data, connect_client};
use serde_json::json;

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
                id: id.into(),
                action_id: action.into(),
                input,
                limit: 2,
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
        assert!(worker.join().unwrap().is_err());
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
