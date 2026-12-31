//! The window starts read-only and will not inspect a target before foreground handoff.
use crate::ui::Unlocker;
use gpui_kit::{prelude::*, *};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
};

pub struct Selection {
    pub files: Vec<PathBuf>,
    pub confirm_files: bool,
    pub allowed: bool,
}
impl Selection {
    pub fn parse(input: &serde_json::Value, id: &str) -> Option<Self> {
        let mut files = Vec::new();
        if let Some(items) = input["files"].as_array() {
            if items.len() > 128 {
                return None;
            }
            for item in items {
                let raw = item.as_str()?;
                let path = PathBuf::from(raw);
                if raw.contains('\0') || !path.is_absolute() {
                    return None;
                }
                files.push(path);
            }
        }
        let confirm_files = match input.get("confirmFiles") {
            Some(value) => value.as_bool()?,
            None => false,
        };
        let allowed = input["policyExecution"].as_str() == Some(id)
            && matches!(input["riskPolicy"].as_str(), Some("allow" | "confirm"));
        Some(Self {
            files,
            confirm_files,
            allowed,
        })
    }
}

pub struct Call {
    id: String,
    active: Arc<AtomicBool>,
}
impl Call {
    pub fn new(id: String, active: Arc<AtomicBool>) -> Self {
        Self { id, active }
    }
    fn live(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }
}

pub enum Event {
    Invoke { call: Call, selection: Selection },
    Proceed(String, u64),
    Confirmed(String),
    Abort(String),
    Dismiss(String),

    Quit,
}
pub enum Reply {
    Ready(String, u64),
    Attempted(String, Result<(), Option<u32>>),
    Complete(String),
    Issue(String, &'static str),
    Failed(String, (&'static str, Option<u32>)),
}
struct Popup {
    call: Call,
    window: AnyWindowHandle,
    pane: Entity<Unlocker>,
    hwnd: u64,
    confirmed: bool,
    dismissed: bool,
}
impl Popup {
    async fn open(
        call: Call,
        selection: Selection,
        local: &async_channel::Sender<Event>,
        replies: &Sender<Reply>,
        cx: &mut AsyncApp,
    ) -> Result<Self, (&'static str, Option<u32>)> {
        let (id, queue, replies, live) = (
            call.id.clone(),
            local.clone(),
            replies.clone(),
            call.active.clone(),
        );
        let task = cx.update(|cx| {
            let options = WindowOptions {
                focus: false,
                window_min_size: Some(size(px(560.), px(460.))),
                ..lesportal_ui::pointer_window_options(
                    size(px(1440.), px(900.)),
                    lesportal_ui::PointerPlacement::Center,
                    cx,
                )
            };
            lesportal_ui::open_window("文件解锁器", options, cx, move |w, cx| {
                lesportal_ui::use_solid_surface(w);
                let (dismiss, close) = (id.clone(), queue.clone());
                w.on_window_should_close(cx, move |_, _| {
                    let _ = close.try_send(Event::Dismiss(dismiss.clone()));
                    false
                });
                cx.new(|cx| Unlocker::new(id, selection, queue, replies, live, w, cx))
            })
        });
        let (window, pane) = task.await.map_err(|_| ("WINDOW_OPEN_FAILED", None))?;
        let hwnd = window
            .update(cx, |_, w, _| lesportal_ui::foreground_window_handle(w))
            .map_err(|_| ("WINDOW_OPEN_FAILED", None))?;
        Ok(Self {
            call,
            window,
            pane,
            hwnd,
            confirmed: false,
            dismissed: false,
        })
    }
    fn remove(self, cx: &mut AsyncApp) {
        cx.update(|cx| self.pane.update(cx, |p, _| p.stop()));
        let _ = self.window.update(cx, |_, w, _| w.remove_window());
    }
    fn finish(self, replies: &Sender<Reply>, cx: &mut AsyncApp) {
        let id = self.call.id.clone();
        self.remove(cx);
        let _ = replies.send(Reply::Complete(id));
    }
}
async fn event_loop(
    open: &mut Option<Popup>,
    event: Event,
    local: &async_channel::Sender<Event>,
    replies: &Sender<Reply>,
    cx: &mut AsyncApp,
) {
    if let Event::Invoke { call, selection } = event {
        if !call.live() {
            return;
        }
        let id = call.id.clone();
        if let Some(previous) = open.take() {
            if !previous.confirmed || cx.update(|cx| previous.pane.read(cx).running()) {
                *open = Some(previous);
                let _ = replies.send(Reply::Failed(id, ("WINDOW_BUSY", None)));
                return;
            }
            previous.finish(replies, cx);
        }
        match Popup::open(call, selection, local, replies, cx).await {
            Ok(popup) => {
                let _ = replies.send(Reply::Ready(id, popup.hwnd));
                *open = Some(popup);
            }
            Err(fault) => {
                let _ = replies.send(Reply::Failed(id, fault));
            }
        }
        return;
    }
    let Some(popup) = open.as_mut() else { return };
    let id = &popup.call.id;
    if !popup.call.live() || matches!(&event,Event::Abort(key) if key==id) {
        open.take().unwrap().remove(cx);
        return;
    }
    match event {
        Event::Proceed(key, expected) if &key == id && !popup.confirmed => {
            let result = lesportal_ui::request_window_foreground(popup.hwnd, expected);
            let _ = replies.send(Reply::Attempted(key, result));
        }
        Event::Confirmed(key) if &key == id => {
            popup.confirmed = true;
            if !popup.dismissed {
                let _ = popup
                    .window
                    .update(cx, |_, w, cx| popup.pane.update(cx, |p, cx| p.start(w, cx)));
            }
        }

        Event::Dismiss(key) if &key == id => {
            popup.dismissed = !cx.update(|cx| popup.pane.update(cx, |p, cx| p.defer_close(cx)));
        }
        _ => {}
    }
    // Keep the HWND alive until Host has verified or cancelled the transfer.
    if popup.confirmed && popup.dismissed {
        open.take().unwrap().finish(replies, cx);
    }
}

pub fn run(
    rx: async_channel::Receiver<Event>,
    local: async_channel::Sender<Event>,
    replies: Sender<Reply>,
) {
    // Registration and upgrade probing do not initialize a GUI.
    let Ok(first @ Event::Invoke { .. }) = rx.recv_blocking() else {
        return;
    };
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_kit::component::set_locale("zh-CN");
            let path = std::env::var_os("LESPORTAL_APPEARANCE_FILE").map(Into::into);
            lesportal_ui::when_appearance_ready(path, cx, move |cx| {
                cx.spawn(async move |cx| {
                    let mut open = None;
                    event_loop(&mut open, first, &local, &replies, cx).await;
                    while let Ok(event) = rx.recv().await {
                        if matches!(event, Event::Quit) {
                            break;
                        }
                        event_loop(&mut open, event, &local, &replies, cx).await;
                    }
                    if let Some(popup) = open {
                        popup.remove(cx);
                    }
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        });
}
