use super::*;
use std::{
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

const PARENT_THREAD: &str = "LESPORTAL_TEST_WHEEL_PARENT_THREAD";
const ROOT_READY: u32 = WM_APP + 1;

struct Window(HWND);

impl Window {
    fn new(style: u32, parent: HWND) -> Self {
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOPARENTNOTIFY,
                windows_sys::w!("STATIC"),
                null_mut(),
                style,
                0,
                0,
                32,
                32,
                parent,
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        assert!(!hwnd.is_null(), "{}", std::io::Error::last_os_error());
        Self(hwnd)
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe { DestroyWindow(self.0) };
    }
}

// libtest runs the helper in a second instance of this executable. Only hidden
// fixture windows and the two test threads' private message queues participate.
#[test]
#[ignore = "started by cross_process_child_keeps_its_own_input_identity"]
fn cross_process_root_helper() {
    let Ok(parent_thread) = std::env::var(PARENT_THREAD) else {
        return;
    };
    let parent_thread = parent_thread.parse::<u32>().unwrap();
    let root = Window::new(WS_POPUP, null_mut());
    assert_ne!(
        unsafe { PostThreadMessageW(parent_thread, ROOT_READY, root.0 as usize, 0) },
        0
    );
    // Bound the helper's lifetime even if the parent test process exits.
    let timer = unsafe { SetTimer(null_mut(), 0, 30_000, None) };
    assert_ne!(timer, 0);
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
        if msg.message == WM_TIMER && msg.wParam == timer {
            break;
        }
        unsafe { DispatchMessageW(&msg) };
    }
    unsafe { KillTimer(null_mut(), timer) };
}

struct Helper(Child);

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn cross_process_child_keeps_its_own_input_identity() {
    let mut msg = MSG::default();
    unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE) };
    let mut helper = Helper(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "desktop::wheel::target::tests::cross_process_root_helper",
                "--ignored",
            ])
            .env(PARENT_THREAD, unsafe { GetCurrentThreadId() }.to_string())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while unsafe { PeekMessageW(&mut msg, null_mut(), ROOT_READY, ROOT_READY, PM_REMOVE) } == 0 {
        assert!(helper.0.try_wait().unwrap().is_none(), "helper exited");
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the root window"
        );
        thread::sleep(Duration::from_millis(5));
    }
    let root = msg.wParam as HWND;
    let root_thread = unsafe { GetWindowThreadProcessId(root, null_mut()) };
    let child = Window::new(WS_CHILD, root);
    let receiver = MouseRecipient::from_window(child.0).unwrap();
    assert_eq!(receiver.root, root as usize);
    assert_eq!(receiver.child, child.0 as usize);
    assert_eq!(receiver.root_pid, helper.0.id());
    assert_eq!(receiver.child_pid, std::process::id());
    let target = Target::pin(receiver, host_integrity().unwrap(), 0).unwrap();
    assert!(target.receiver() == receiver && target.recipient_valid());
    assert_eq!(target.pid, helper.0.id());

    // Capture belongs to A. The unchanged pointer is over a surface in B's
    // process. When capture is released, only the prechecked B may take over.
    let capture_a = Window::new(WS_POPUP, null_mut());
    let a = MouseRecipient::from_window(capture_a.0).unwrap();
    let b = MouseRecipient::from_window(root).unwrap();
    assert_ne!(a.root_pid, b.root_pid);
    let mut captured = Target::pin(a, host_integrity().unwrap(), 0).unwrap();
    assert!(!captured.native_surface(Some(b), true));
    captured.capture_hit = captured.pin_hit(b);
    assert!(captured.native_surface(Some(a), true));
    assert!(captured.native_surface(Some(b), true));
    assert!(!captured.native_surface(Some(b), false));
    // A different child of the same B root is not the surface hit at DOWN.
    assert!(!captured.native_surface(Some(receiver), true));
    let unrelated = Window::new(WS_POPUP, null_mut());
    assert!(!captured.native_surface(MouseRecipient::from_window(unrelated.0), true));
    if captured.ceiling > 0 {
        captured.ceiling = 0;
        assert!(captured.pin_hit(b).is_none());
    }

    for id in [WM_RBUTTONDOWN, WM_RBUTTONUP] {
        target.post_button(&ButtonMessage(id, 0, 0)).unwrap();
    }
    for id in [WM_RBUTTONDOWN, WM_RBUTTONUP] {
        assert_ne!(
            unsafe { PeekMessageW(&mut msg, child.0, WM_RBUTTONDOWN, WM_RBUTTONUP, PM_REMOVE) },
            0
        );
        assert_eq!(msg.message, id);
    }
    assert_eq!(
        unsafe { PeekMessageW(&mut msg, child.0, WM_RBUTTONDOWN, WM_RBUTTONUP, PM_REMOVE) },
        0
    );
    let replacement_root = Window::new(WS_POPUP, null_mut());
    assert_eq!(unsafe { SetParent(child.0, replacement_root.0) }, root);
    assert!(!target.recipient_valid());
    assert!(
        target
            .post_button(&ButtonMessage(WM_RBUTTONUP, 0, 0))
            .is_err()
    );
    drop(child);
    assert!(!target.recipient_valid());
    assert_ne!(unsafe { PostThreadMessageW(root_thread, WM_QUIT, 0, 0) }, 0);
    assert!(helper.0.wait().unwrap().success());
}
