use super::*;
use std::{ptr::null_mut, sync::Weak, thread};
use windows_sys::Win32::UI::Controls::EM_SETSEL;

// A message-only EDIT never takes focus or sends input to the interactive desktop.
struct HiddenEdit(HWND);

impl HiddenEdit {
    fn new() -> Self {
        let class = "EDIT\0".encode_utf16().collect::<Vec<_>>();
        let text = "test fixture\0".encode_utf16().collect::<Vec<_>>();
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                text.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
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
        open_menu_by: Some(opens_by),
        application: None,
        tray_selection: Some(open_source),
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

    let (commands, decisions) = mpsc::channel();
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
    } = decisions.recv_timeout(budget).unwrap()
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
        ..PanelRequest::pinned(None)
    };
    let post = |gesture: &mut TrayGesture, x| {
        let sequence = gesture.queue(POINT { x, y: 0 });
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
    post(&mut gesture, 1);
    gesture.cancel();
    assert!(receive(&mut gesture).is_none());
    gesture.press(context("replaced"));
    post(&mut gesture, 2);
    gesture.press(context("current"));
    post(&mut gesture, 3);
    assert!(receive(&mut gesture).is_none());
    let (point, request) = receive(&mut gesture).unwrap();
    assert_eq!(point.x, 3);
    assert_eq!(request.unwrap().application.as_deref(), Some("current"));
}
