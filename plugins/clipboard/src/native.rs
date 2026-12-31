mod formats;
mod paths;
pub(crate) mod selection;
pub use paths::{FileCheck, FileState, check_files};

use crate::data::{CaptureTicket, Fault, History, Payload, Res, now_ms};
use formats::{Capture, Formats, Prepared};
use std::{
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};
use windows_sys::Win32::{
    Foundation::HWND,
    System::{
        DataExchange::{
            AddClipboardFormatListener, GetClipboardOwner, GetClipboardSequenceNumber,
            RemoveClipboardFormatListener,
        },
        Threading::GetCurrentThreadId,
    },
    UI::WindowsAndMessaging::*,
};

const WAKE: u32 = WM_APP + 97;
type Reply<T> = mpsc::SyncSender<Res<T>>;
enum Request {
    Listen(bool, Reply<()>),
    Write(Prepared, u64, Arc<AtomicBool>, Reply<u32>),
    Stop,
}
#[derive(Clone)]
pub struct Clipboard(Arc<Controller>);
struct Controller {
    history: History,
    thread_id: u32,
    formats: Formats,
    send: mpsc::Sender<Request>,
    posting: Arc<Mutex<()>>,
    join: Mutex<Option<JoinHandle<()>>>,
}
struct Window(HWND);
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.0);
        }
    }
}
struct Pending {
    capture: Capture,
    ticket: CaptureTicket,
    source: String,
    block_cloud: bool,
    copied: i64,
    bytes: usize,
}

fn system(stage: &'static str) -> Fault {
    Fault::io(stage, &std::io::Error::last_os_error())
}

impl Clipboard {
    pub fn new(history: History) -> Res<Self> {
        let (send, receive) = mpsc::channel();
        let posting = Arc::new(Mutex::new(()));
        let gate = posting.clone();
        let (ready, startup) = mpsc::sync_channel(1);
        let store = history.clone();
        let join = thread::Builder::new()
            .name("clipboard-window".into())
            .spawn(move || {
                if let Err(e) = service(store, receive, gate, &ready) {
                    let _ = ready.try_send(Err(e.clone()));
                    e.log(None);
                }
            })
            .map_err(|e| Fault::io("剪贴板线程启动失败", &e))?;
        let (thread_id, formats) = startup
            .recv()
            .map_err(|_| Fault::new("剪贴板线程未就绪"))??;
        Ok(Self(Arc::new(Controller {
            history,
            send,
            posting,
            thread_id,
            formats,
            join: Mutex::new(Some(join)),
        })))
    }
    fn request<T>(&self, build: impl FnOnce(Reply<T>) -> Request) -> Res<T> {
        let (reply, wait) = mpsc::sync_channel(1);
        self.0.post(build(reply))?;
        wait.recv().map_err(|_| Fault::new("剪贴板服务未应答"))?
    }
    pub fn set_recording(&self, enabled: bool) -> Res<()> {
        let history = &self.0.history;
        if enabled {
            if !history.recording() {
                self.request(|reply| Request::Listen(true, reply))?;
            }
            return Ok(());
        }
        // Stop accepting work even if the listener thread cannot be woken.
        history.stop_recording();
        let barrier = history.capture_barrier();
        let removed = self.request(|reply| Request::Listen(false, reply));
        barrier.and(removed)
    }
    pub fn write(
        &self,
        payload: &Payload,
        block_cloud: bool,
        panel: u64,
        active: Arc<AtomicBool>,
    ) -> Res<u32> {
        if !active.load(Ordering::Acquire) {
            return Err(Fault::new("粘贴已取消"));
        }
        // Prepare large image formats on the calling action's worker. Authorization changes and
        // the Windows listener remain responsive while the image is decoded or memory allocated.
        let formats = self.0.formats.prepare(payload, block_cloud)?;
        self.request(|reply| Request::Write(formats, panel, active, reply))
    }
}
impl Controller {
    fn post(&self, request: Request) -> Res<()> {
        // Publish only after WAKE succeeds. Its handler takes this same lock
        // before dequeuing, so it cannot run ahead of the matching send.
        let _posting = self.posting.lock().unwrap();
        if unsafe { PostThreadMessageW(self.thread_id, WAKE, 0, 0) } == 0 {
            return Err(system("剪贴板服务唤醒失败"));
        }
        self.send
            .send(request)
            .map_err(|_| Fault::new("剪贴板服务已退出"))
    }
}
impl Drop for Controller {
    fn drop(&mut self) {
        self.history.stop_recording();
        if self.post(Request::Stop).is_ok()
            && let Ok(slot) = self.join.get_mut()
            && let Some(join) = slot.take()
        {
            let _ = join.join();
        }
    }
}

fn service(
    history: History,
    requests: mpsc::Receiver<Request>,
    posting: Arc<Mutex<()>>,
    ready: &mpsc::SyncSender<Res<(u32, Formats)>>,
) -> Res<()> {
    let class: Vec<u16> = "STATIC".encode_utf16().chain(Some(0)).collect();
    let window = Window(unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            null(),
        )
    });
    if window.0.is_null() {
        return Err(system("创建剪贴板消息窗口失败"));
    }
    let formats = Formats::register()?;
    // Keep the message thread available while the recorder compresses an image or commits to disk.
    // A byte budget allows bursts of short text while bounding the memory occupied by large images.
    const QUEUE_BYTES: usize = 384 * 1024 * 1024;
    let (work, jobs) = mpsc::channel::<Pending>();
    let queued = Arc::new(AtomicUsize::new(0));
    let queued_by_worker = queued.clone();
    let store = history.clone();
    let worker = thread::Builder::new()
        .name("clipboard-capture".into())
        .spawn(move || {
            while let Ok(pending) = jobs.recv() {
                queued_by_worker.fetch_sub(pending.bytes, Ordering::AcqRel);
                let generation = pending.ticket.generation;
                if store.generation() != generation {
                    continue;
                }
                let result = pending.capture.into_payload().and_then(|payload| {
                    store.record_snapshot(
                        payload,
                        &pending.source,
                        pending.copied,
                        generation,
                        pending.block_cloud,
                    )
                });
                if let Err(e) = result {
                    store.capture_failed(e);
                }
            }
        })
        .map_err(|e| Fault::io("历史采集线程启动失败", &e))?;
    let _ = ready.send(Ok((unsafe { GetCurrentThreadId() }, formats)));
    let mut listening = false;
    let mut msg = MSG::default();
    let result = 'pump: loop {
        let code = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
        if code < 0 {
            break Err(system("剪贴板监听中断"));
        }
        if code == 0 {
            break Ok(());
        }
        if msg.message == WAKE {
            let request = {
                let _posting = posting.lock().unwrap();
                requests.try_recv()
            };
            if let Ok(request) = request {
                match request {
                    Request::Stop => break 'pump Ok(()),
                    Request::Write(data, panel, active, reply) => {
                        let result = data.write(window.0, panel, &active);
                        if let Ok(seq) = &result {
                            history.set_baseline(*seq);
                        }
                        let _ = reply.send(result);
                    }
                    Request::Listen(enable, reply) => {
                        let result = if enable {
                            if !listening && unsafe { AddClipboardFormatListener(window.0) } == 0 {
                                Err(system("注册剪贴板监听失败"))
                            } else {
                                // A failed stop may have left the listener registered.
                                history.set_baseline(unsafe { GetClipboardSequenceNumber() });
                                listening = true;
                                history.start_recording();
                                Ok(())
                            }
                        } else if listening
                            && unsafe { RemoveClipboardFormatListener(window.0) } == 0
                        {
                            Err(system("撤销剪贴板监听失败"))
                        } else {
                            listening = false;
                            Ok(())
                        };
                        let _ = reply.send(result);
                    }
                }
            }
        } else if msg.message == WM_CLIPBOARDUPDATE && msg.hwnd == window.0 {
            if !listening {
                continue;
            }
            let Some((seq, ticket)) = history.begin_capture() else {
                continue;
            };
            if unsafe { GetClipboardOwner() } == window.0
                || selection::ignored(seq)
                || !history.recording()
                || history.generation() != ticket.generation
            {
                continue;
            }
            match formats.read(window.0, seq, &ticket.privacy) {
                Ok(formats::Snapshot::Content(capture, source, block_cloud)) => {
                    if !history.recording() || history.generation() != ticket.generation {
                        continue;
                    }
                    let bytes = capture
                        .heap_bytes()
                        .saturating_add(source.capacity())
                        .saturating_add(256);
                    // This thread is the only producer, so its previous load is an upper bound
                    // on the current byte count until it queues the next item.
                    if queued.load(Ordering::Acquire).saturating_add(bytes) > QUEUE_BYTES {
                        history.capture_failed(Fault::new("历史采集积压，本次复制已跳过"));
                        continue;
                    }
                    let entry = Pending {
                        capture,
                        source,
                        block_cloud,
                        ticket,
                        copied: now_ms(),
                        bytes,
                    };
                    queued.fetch_add(bytes, Ordering::AcqRel);
                    if work.send(entry).is_err() {
                        break Err(Fault::new("历史采集线程已退出"));
                    }
                }
                // An exclusion belongs only to the checked sequence. Older snapshots
                // have already passed their own privacy and sequence checks.
                Ok(formats::Snapshot::Excluded | formats::Snapshot::Skipped) => {}
                Err(e) => history.capture_failed(e),
            }
            // Delayed rendering can advance the sequence even on exclusion or
            // failure. Check the new version under its own clipboard lock.
            if history.recording()
                && unsafe { GetClipboardSequenceNumber() } != seq
                && unsafe { PostMessageW(window.0, WM_CLIPBOARDUPDATE, 0, 0) } == 0
            {
                history.capture_failed(system("剪贴板通知未送达，请重新复制"));
            }
        } else {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    };
    if listening {
        unsafe {
            RemoveClipboardFormatListener(window.0);
        }
    }
    history.stop_recording();
    drop(work);
    let _ = worker.join();
    result
}
