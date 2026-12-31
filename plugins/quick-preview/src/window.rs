//! The window stays hidden until the original source can be checked. Never request
//! activation before Host authorizes the actual, visible HWND.
mod copy;
mod pane;
use crate::placement::{self, Fault};
use gpui_kit::{prelude::*, *};
use pane::Pane;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
};

pub struct Selection {
    files: Vec<PathBuf>,
    index: usize,
    source: u64,
    close_on_blur: bool,
    auto_size: bool,
    keep_size: bool,
}

impl Selection {
    pub fn parse(input: &serde_json::Value) -> Option<Self> {
        let files = input["files"].as_array()?;
        let index = input["index"].as_u64()? as usize;
        if index >= files.len() || files.len() > 201 {
            return None;
        }
        let files = files
            .iter()
            .map(|s| {
                let name = s.as_str()?;
                (!name.contains('\0') && Path::new(name).is_absolute()).then(|| PathBuf::from(name))
            })
            .collect::<Option<Vec<_>>>()?;
        let source = input["hwnd"].as_u64()?;
        (source != 0).then_some(Self {
            files,
            index,
            source,
            close_on_blur: input["closeOnBlur"].as_bool()?,
            auto_size: input["autoSize"].as_bool()?,
            keep_size: input["keepSize"].as_bool()?,
        })
    }

    fn path(&self) -> &Path {
        &self.files[self.index]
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
    Pin(String, bool),
    Resize(String, PathBuf),
    Quit,
}
pub enum Reply {
    Ready(String, u64),
    Attempted(String, Result<(), Option<u32>>),
    Complete(String, usize),
    Failed(String, Fault),
}

struct Popup {
    call: Call,
    window: AnyWindowHandle,
    pane: Entity<Pane>,
    hwnd: u64,
    confirmed: bool,
    dismissed: bool,
}

impl Popup {
    async fn open(
        call: Call,
        selection: Selection,
        local: &async_channel::Sender<Event>,
        cx: &mut AsyncApp,
    ) -> Result<Self, Fault> {
        let source = selection.source;
        let path = selection.path().to_owned();
        let auto = selection.auto_size;
        if placement::foreground() != source {
            return Err(("WINDOW_ORIGIN_CHANGED", None));
        }
        let (id, queue) = (call.id.clone(), local.clone());
        let task = cx.update(|cx| {
            let options = WindowOptions {
                show: false,
                focus: false,
                is_minimizable: false,
                window_bounds: Some(WindowBounds::centered(None, size(px(860.), px(660.)), cx)),
                window_min_size: Some(size(px(480.), px(340.))),
                ..Default::default()
            };
            lesportal_ui::open_floating_window("快速预览", options, cx, move |w, cx| {
                let (dismiss, close) = (id.clone(), queue.clone());
                w.on_window_should_close(cx, move |_, _| {
                    let _ = close.try_send(Event::Dismiss(dismiss.clone()));
                    false
                });
                cx.new(|cx| Pane::new(id, selection, queue, w, cx))
            })
        });
        let (window, pane) = task.await.map_err(|_| ("WINDOW_OPEN_FAILED", None))?;
        let hwnd = window
            .update(cx, |_, w, _| lesportal_ui::foreground_window_handle(w))
            .map_err(|_| ("WINDOW_OPEN_FAILED", None))?;
        let popup = Self {
            call,
            window,
            pane,
            hwnd,
            confirmed: false,
            dismissed: false,
        };
        let place = if popup.call.live() {
            placement::place(hwnd, source, &path, auto, true)
        } else {
            Err(("CANCELLED", None))
        };
        if let Err(fault) = place {
            popup.remove(cx);
            return Err(fault);
        }
        Ok(popup)
    }

    fn remove(self, cx: &mut AsyncApp) -> usize {
        let index = cx.update(|cx| {
            self.pane.update(cx, |view, cx| {
                view.preview.update(cx, |preview, cx| preview.clear(cx));
                view.selection.index
            })
        });
        let _ = self.window.update(cx, |_, w, _| w.remove_window());
        index
    }

    fn finish(self, replies: &Sender<Reply>, cx: &mut AsyncApp) {
        let id = self.call.id.clone();
        let index = self.remove(cx);
        let _ = replies.send(Reply::Complete(id, index));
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
            if !previous.confirmed {
                *open = Some(previous);
                let _ = replies.send(Reply::Failed(id, ("WINDOW_BUSY", None)));
                return;
            }
            previous.finish(replies, cx);
        }
        match Popup::open(call, selection, local, cx).await {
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
        Event::Dismiss(key) if &key == id => popup.dismissed = true,
        Event::Pin(key, pinned) if &key == id => {
            let ok = placement::pin(popup.hwnd, pinned);
            cx.update(|cx| popup.pane.update(cx, |p, cx| p.finish_pin(pinned, ok, cx)));
        }
        Event::Resize(key, path) if &key == id => {
            let _ = placement::place(popup.hwnd, popup.hwnd, &path, true, false);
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
