use super::*;
use std::cell::Cell;
use std::{ptr::null_mut, sync::Weak, thread};
use windows_sys::Win32::UI::Controls::EM_SETSEL;

thread_local! { static GET_TEXT_CALLS: Cell<u32> = const { Cell::new(0) }; }

pub(super) fn note_get_text() {
    GET_TEXT_CALLS.set(GET_TEXT_CALLS.get() + 1);
}

struct HiddenEdit(HWND);

impl HiddenEdit {
    fn new() -> Self {
        Self::create(HWND_MESSAGE, 0)
    }

    fn create(parent: HWND, style: WINDOW_STYLE) -> Self {
        let class = "EDIT\0".encode_utf16().collect::<Vec<_>>();
        let text = "test fixture\0".encode_utf16().collect::<Vec<_>>();
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                text.as_ptr(),
                style,
                0,
                0,
                250,
                100,
                parent,
                null_mut(),
                null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!hwnd.is_null());
        unsafe { SendMessageW(hwnd, EM_SETSEL, 0, 4) };
        Self(hwnd)
    }
}

// The Windows UIA proxy for a standard EDIT needs a native window with a
// message loop. WS_POPUP without WS_VISIBLE keeps it off the interactive desktop.
struct PumpedEdit {
    hwnd: HWND,
    owner: Option<thread::JoinHandle<()>>,
}

impl PumpedEdit {
    fn new() -> Self {
        let (created, hwnd) = mpsc::sync_channel(1);
        let owner = thread::spawn(move || {
            let edit = HiddenEdit::create(null_mut(), WS_POPUP);
            created.send(edit.0 as usize).unwrap();
            let mut msg = MSG::default();
            while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 && msg.message != WM_APP {
                unsafe { DispatchMessageW(&msg) };
            }
        });
        Self {
            hwnd: hwnd.recv_timeout(Duration::from_secs(3)).unwrap() as HWND,
            owner: Some(owner),
        }
    }
}

impl Drop for PumpedEdit {
    fn drop(&mut self) {
        unsafe { PostMessageW(self.hwnd, WM_APP, 0, 0) };
        self.owner.take().unwrap().join().unwrap();
    }
}

#[test]
fn native_uia_get_text_runs_once_for_plain_text_and_never_after_revocation_or_masking() {
    let edit = PumpedEdit::new();
    let stamp = Stamp::for_test_window(edit.hwnd);
    let session = SelectionApi::open().unwrap();
    let reader = SelectionRead {
        api: &session.api,
        deadline: Instant::now() + Duration::from_secs(10),
    };
    let handle = windows::Win32::Foundation::HWND(edit.hwnd);
    let element = unsafe { reader.api.ElementFromHandle(handle) }.unwrap();
    let anchor = reader.anchor_element(element, stamp).unwrap();
    let (plain_permit, plain_manager) = SelectionPermit::for_test_panel();
    GET_TEXT_CALLS.set(0);
    assert_eq!(
        reader.text(&anchor, || true, false, plain_permit),
        Ok(Some("test".into()))
    );
    assert_eq!(GET_TEXT_CALLS.get(), 1);
    drop(plain_manager);

    let (permit, revoke) = SelectionPermit::for_test_panel();
    let (checking, entered) = mpsc::sync_channel(1);
    let (ack, revoked) = mpsc::sync_channel(1);
    let manager = thread::spawn(move || {
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        revoke();
        ack.send(()).unwrap();
    });
    let checks = Cell::new(0);
    let slow_source = || {
        checks.set(checks.get() + 1);
        if checks.get() == 1 {
            checking.send(()).unwrap();
            revoked.recv_timeout(Duration::from_secs(3)).unwrap();
        }
        true
    };
    assert_eq!(reader.text(&anchor, slow_source, false, permit), Ok(None));
    manager.join().unwrap();
    assert_eq!(GET_TEXT_CALLS.get(), 1);

    let (permit, _manager) = SelectionPermit::for_test_panel();
    let checks = Cell::new(0);
    let mask_before_read = || {
        checks.set(checks.get() + 1);
        // The two earlier native checks bracket UIA focus/range/password metadata.
        if checks.get() == 3 {
            let style = unsafe { GetWindowLongPtrW(edit.hwnd, GWL_STYLE) };
            unsafe { SetWindowLongPtrW(edit.hwnd, GWL_STYLE, style | ES_PASSWORD as isize) };
        }
        true
    };
    assert_eq!(
        reader.text(&anchor, mask_before_read, false, permit),
        Err(lesportal_ui::zh!("context.protected").into())
    );
    assert_eq!(GET_TEXT_CALLS.get(), 1);
}

impl Drop for HiddenEdit {
    fn drop(&mut self) {
        unsafe { DestroyWindow(self.0) };
    }
}

#[test]
fn native_password_enabled_after_anchor_prevents_body_read() {
    let edit = HiddenEdit::new();
    let stamp = Stamp::for_test_window(edit.0);
    assert!(matches!(
        TrayWatch::start(stamp).native_range(),
        NativeSelection::Range(0x40000)
    ));
    let reads = Cell::new(0);
    let read = || {
        reads.set(reads.get() + 1);
        Ok("fixture")
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    assert_eq!(
        read_body(stamp, || true, || true, deadline, read),
        Ok(Some("fixture"))
    );
    assert_eq!(
        read_body(stamp, || true, || false, deadline, read),
        Ok(None)
    );

    // A provider can still claim the range is readable after the HWND changes style.
    let style = unsafe { GetWindowLongPtrW(edit.0, GWL_STYLE) };
    unsafe { SetWindowLongPtrW(edit.0, GWL_STYLE, style | ES_PASSWORD as isize) };
    assert!(matches!(
        TrayWatch::start(stamp).native_range(),
        NativeSelection::Protected
    ));
    assert_eq!(
        read_body(stamp, || true, || true, deadline, read),
        Err(lesportal_ui::zh!("context.protected").into())
    );
    assert_eq!(reads.get(), 1);
}

fn tray_pin(stamp: Stamp, open_menu_by: Instant) -> (TrayPin, TraySource, Weak<TrayWatch>) {
    let (opened, opening) = mpsc::sync_channel(1);
    let (read, requests) = mpsc::sync_channel(1);
    let watch = TrayWatch::start(stamp);
    let weak = Arc::downgrade(&watch);
    (
        TrayPin {
            opened: opening,
            open_menu_by,
            watch,
            deadline: Instant::now() + CAPTURE_BUDGET,
            read: requests,
        },
        TraySource { opened, read },
        weak,
    )
}

#[test]
fn tray_worker_releases_missing_and_dismissed_menus_but_keeps_an_open_menu() {
    let edit = HiddenEdit::new();
    let stamp = Stamp::for_test_window(edit.0);
    let (expired, expired_source, expired_watch) = tray_pin(stamp, Instant::now());
    let opens_by = Instant::now() + Duration::from_millis(200);
    let (open, open_source, open_watch) = tray_pin(stamp, opens_by);
    let menu = PanelRequest {
        fields: ContextFields::default(),
        target: None,
        windows: Default::default(),
        open_menu_by: Some(opens_by),
        application: None,
        tray_selection: Some(open_source),
        ..PanelRequest::pinned(None, None)
    }
    .menu_opened()
    .unwrap();
    let (dismissed, dismissed_source, dismissed_watch) =
        tray_pin(stamp, Instant::now() + Duration::from_secs(10));
    drop(dismissed_source);

    let (pins, jobs) = mpsc::channel();
    for pin in [expired, open, dismissed] {
        pins.send(pin).ok().unwrap();
    }
    drop(pins);
    let worker = thread::spawn(move || tray_jobs(jobs));
    thread::sleep(opens_by.saturating_duration_since(Instant::now()));

    let (commands, decisions) = CommandSender::channel();
    let (reply, result) = mpsc::sync_channel(1);
    let budget = Duration::from_secs(3);
    let source = menu.tray_selection.unwrap();
    source
        .read
        .try_send(Request {
            deadline: Instant::now() + budget,
            authorize: SelectionAuthority::new(commands, SelectionTrigger::Panel),
            reply,
        })
        .ok()
        .unwrap();
    let Command::SelectionNeeded {
        trigger: SelectionTrigger::Panel,
        reply,
    } = decisions.recv_timeout(budget).unwrap().1
    else {
        panic!("expected a panel permit request")
    };
    assert!(expired_watch.upgrade().is_none());
    assert!(open_watch.upgrade().is_some());
    reply.send(Ok(None)).ok().unwrap();
    assert_eq!(result.recv_timeout(budget).unwrap(), Ok(None));
    worker.join().unwrap();
    assert!(open_watch.upgrade().is_none());
    assert!(dismissed_watch.upgrade().is_none());
    drop(expired_source);
}

#[test]
fn queued_menu_messages_cannot_consume_a_later_gesture_after_cancel_or_replacement() {
    use super::super::{OPEN_TRAY_MENU, TrayGesture};
    use windows_sys::Win32::Foundation::POINT;

    let edit = HiddenEdit::new();
    let mut gesture = TrayGesture::default();
    let context = |name: &str| PanelRequest {
        application: Some(name.into()),
        ..PanelRequest::pinned(None, None)
    };
    let post = |gesture: &mut TrayGesture, x| {
        let sequence = gesture.queue(POINT { x, y: 0 }).unwrap();
        assert_ne!(
            unsafe { PostMessageW(edit.0, OPEN_TRAY_MENU, sequence, 0) },
            0
        );
    };
    let receive = |gesture: &mut TrayGesture| {
        let mut msg = MSG::default();
        assert_ne!(
            unsafe { PeekMessageW(&mut msg, edit.0, OPEN_TRAY_MENU, OPEN_TRAY_MENU, PM_REMOVE) },
            0
        );
        gesture.open(msg.wParam)
    };

    gesture.press(context("cancelled"));
    gesture.cancel();
    assert!(gesture.queue(POINT { x: 99, y: 0 }).is_none());
    assert!(gesture.open(gesture.sequence).is_none());
    gesture.press(context("cancelled-after-post"));
    post(&mut gesture, 1);
    gesture.cancel();
    assert!(receive(&mut gesture).is_none());
    gesture.press(context("replaced"));
    post(&mut gesture, 2);
    gesture.press(context("current"));
    post(&mut gesture, 3);
    assert!(gesture.queue(POINT { x: 99, y: 0 }).is_none());
    assert!(receive(&mut gesture).is_none());
    let (point, request) = receive(&mut gesture).unwrap();
    assert_eq!(point.x, 3);
    assert_eq!(request.application.as_deref(), Some("current"));
}
