use crate::{
    diagnostics,
    placement::{self, Anchor, Fault},
    view::MixerView,
};
mod outside;
use gpui_kit::{prelude::*, *};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    time::{Duration, Instant},
};

pub struct Call {
    id: String,
    active: Arc<AtomicBool>,
    confirmed: bool,
    attempted: bool,
}

impl Call {
    pub fn new(id: String, handoff: bool, active: Arc<AtomicBool>) -> Self {
        Self {
            id,
            active,
            confirmed: !handoff,
            attempted: false,
        }
    }
    fn live(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }
    fn finish(self, replies: &Sender<Reply>) {
        if self.live() {
            let _ = replies.send(if self.confirmed {
                Reply::Complete(self.id)
            } else {
                Reply::Dismissed(self.id)
            });
        }
    }
}

pub enum Event {
    Invoke {
        call: Call,
        anchor: Result<Anchor, Fault>,
        host: u32,
    },
    Proceed(String, u64),
    Confirmed(String),
    Abort(String),
    Dismiss(String),
    Inspect(String),
    Quit,
}
pub enum Reply {
    Ready(String, u64),
    Attempted(String, Result<(), Option<u32>>),
    Complete(String),
    Dismissed(String),
    Failed(String, Fault),
}

struct Popup {
    owner: Call,
    toggle_off: Option<Call>,
    window: AnyWindowHandle,
    view: Entity<MixerView>,
    hwnd: u64,
    host: u32,
    anchor: Anchor,
    height: f32,
    guard_until: Instant,
    behind_panel: bool,
    dismiss_requested: bool,
    outside: Option<outside::Watch>,
    _inspection: Task<()>,
    _keys: Subscription,
}

impl Popup {
    fn open(
        call: Call,
        host: u32,
        anchor: Anchor,
        local: &async_channel::Sender<Event>,
        cx: &mut AsyncApp,
    ) -> Result<Self, Fault> {
        let id = &call.id;
        let (window, view, hwnd, height, keys) = cx
            .update(|cx| -> gpui_kit::Result<_> {
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::centered(
                        size(px(placement::WIDTH), px(180.)),
                        cx,
                    )),
                    show: false,
                    focus: false,
                    titlebar: None,
                    kind: WindowKind::PopUp,
                    is_resizable: false,
                    is_minimizable: false,
                    window_background: lesportal_ui::window_background(),
                    ..Default::default()
                };
                let (window, view) = gpui_kit::open_window(options, cx, |w, cx| {
                    let (id, local) = (id.clone(), local.clone());
                    w.on_window_should_close(cx, move |_, _| {
                        let _ = local.try_send(Event::Dismiss(id.clone()));
                        false
                    });
                    cx.new(|cx| MixerView::new(call.id.clone(), w, cx))
                })?;
                let hwnd =
                    window.update(cx, |_, w, _| lesportal_ui::foreground_window_handle(w))?;
                let height = view.read(cx).preferred_height();
                let (id, local) = (id.clone(), local.clone());
                let keys = cx.intercept_keystrokes(move |event, w, cx| {
                    if w.window_handle() == window && event.keystroke.key == "escape" {
                        let _ = local.try_send(Event::Dismiss(id.clone()));
                        cx.stop_propagation();
                        w.prevent_default();
                    }
                });
                Ok((window, view, hwnd, height, keys))
            })
            .map_err(|err| {
                (
                    "WINDOW_OPEN_FAILED",
                    err.downcast_ref::<std::io::Error>()
                        .and_then(|e| e.raw_os_error())
                        .map(|n| n as u32),
                )
            })?;
        // SetWindowPos and SetForegroundWindow synchronously send native messages;
        // never hold a GPUI App or Window update during either call.
        let reveal = anchor.place(hwnd, height, true).and_then(|_| {
            if call.confirmed {
                lesportal_ui::request_window_foreground(hwnd, placement::foreground())
                    .map_err(|code| ("WINDOW_ACTIVATE", code))?;
            }
            Ok(())
        });
        if let Err(fault) = reveal {
            let _ = window.update(cx, |_, w, _| w.remove_window());
            return Err(fault);
        }
        let outside = outside::Watch::start(hwnd, host)
            .inspect_err(|error| {
                diagnostics::record(
                    Some(id),
                    "OUTSIDE_CLICK_WATCH",
                    error.raw_os_error().map(|n| n as u32),
                )
            })
            .ok();
        let (id, queue) = (id.clone(), local.clone());
        let inspection = cx.spawn(async move |cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(125))
                    .await;
                if queue.send(Event::Inspect(id.clone())).await.is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            owner: call,
            toggle_off: None,
            window,
            view,
            hwnd,
            host,
            anchor,
            height,
            _inspection: inspection,
            _keys: keys,
            behind_panel: false,
            dismiss_requested: false,
            outside,
            guard_until: Instant::now() + Duration::from_millis(250),
        })
    }

    fn inspect(&mut self, cx: &AsyncApp) -> Result<bool, Fault> {
        let height = cx.update(|cx| self.view.read(cx).preferred_height());
        if height != self.height {
            self.anchor.place(self.hwnd, height, false)?;
            self.height = height;
        }
        if self.outside.as_ref().is_some_and(outside::Watch::clicked) {
            self.dismiss_requested = true;
        }
        if !self.owner.confirmed || self.toggle_off.is_some() {
            return Ok(false);
        }
        if self.dismiss_requested {
            return Ok(true);
        }
        if Instant::now() < self.guard_until {
            return Ok(false);
        }
        let foreground = placement::foreground();
        if foreground == self.hwnd {
            if self.behind_panel {
                placement::restore_topmost(self.hwnd)?;
                self.behind_panel = false;
            }
            return Ok(false);
        }
        // A panel may stay open for arbitrarily long while the user searches.
        // Let the panel cover the popup and decide the toggle only on invocation.
        if placement::is_launch_surface(foreground, self.host) {
            if !self.behind_panel {
                placement::yield_topmost(self.hwnd, foreground)?;
                self.behind_panel = true;
            }
            return Ok(false);
        }
        Ok(true)
    }
    fn call_mut(&mut self, id: &str) -> Option<&mut Call> {
        if self.owner.id == id {
            Some(&mut self.owner)
        } else {
            self.toggle_off.as_mut().filter(|c| c.id == id)
        }
    }
    fn close(self, replies: &Sender<Reply>, cx: &mut AsyncApp) {
        let _ = self.window.update(cx, |_, w, _| w.remove_window());
        self.owner.finish(replies);
        if let Some(call) = self.toggle_off {
            call.finish(replies);
        }
    }
}

fn event_loop(
    open: &mut Option<Popup>,
    event: Event,
    local: &async_channel::Sender<Event>,
    replies: &Sender<Reply>,
    cx: &mut AsyncApp,
) {
    let mut close = false;
    match event {
        Event::Invoke { call, anchor, host } if call.live() => {
            let id = call.id.clone();
            if let Some(popup) = open.as_mut() {
                if popup.toggle_off.is_some() {
                    let _ = replies.send(Reply::Failed(id, ("WINDOW_BUSY", None)));
                    return;
                }
                close = call.confirmed;
                popup.toggle_off = Some(call);
                if !close && popup.owner.confirmed {
                    let _ = replies.send(Reply::Ready(id, popup.hwnd));
                }
            } else {
                match anchor.and_then(|a| Popup::open(call, host, a, local, cx)) {
                    Ok(popup) => {
                        if !popup.owner.confirmed {
                            let _ = replies.send(Reply::Ready(id, popup.hwnd));
                        }
                        *open = Some(popup);
                    }
                    Err(fault) => {
                        let _ = replies.send(Reply::Failed(id, fault));
                    }
                }
            }
        }
        Event::Proceed(id, expected) => {
            if let Some(popup) = open.as_mut() {
                let hwnd = popup.hwnd;
                if let Some(call) = popup.call_mut(&id)
                    && call.live()
                    && !call.confirmed
                    && !call.attempted
                {
                    call.attempted = true;
                    let result = lesportal_ui::request_window_foreground(hwnd, expected);
                    let _ = replies.send(Reply::Attempted(id, result));
                }
            }
        }
        Event::Confirmed(id) => {
            if let Some(popup) = open.as_mut()
                && let Some(call) = popup.call_mut(&id)
                && call.live()
                && !call.confirmed
            {
                call.confirmed = true;
                if id == popup.owner.id {
                    popup.guard_until = Instant::now() + Duration::from_millis(250);
                    if let Some(hide) = &popup.toggle_off {
                        let _ = replies.send(Reply::Ready(hide.id.clone(), popup.hwnd));
                    } else {
                        close = popup.dismiss_requested;
                    }
                } else {
                    close = true;
                }
            }
        }
        Event::Dismiss(id) => {
            if let Some(popup) = open.as_mut().filter(|p| p.owner.id == id) {
                // If Escape lands between native activation and Host verification,
                // keep the HWND alive until the queued handshake has a receipt.
                popup.dismiss_requested = true;
                close = popup.owner.confirmed && popup.toggle_off.is_none();
            }
        }
        Event::Abort(id) => {
            if let Some(popup) = open.as_mut() {
                if popup.owner.id == id {
                    close = true;
                } else if popup.toggle_off.as_ref().is_some_and(|c| c.id == id) {
                    popup.toggle_off = None;
                }
            }
        }
        Event::Inspect(id) => {
            if let Some(popup) = open.as_mut().filter(|p| p.owner.id == id) {
                close = popup.inspect(cx).unwrap_or_else(|(step, code)| {
                    let _ = replies.send(Reply::Failed(id, (step, code)));
                    true
                });
            }
        }
        _ => {}
    }
    if close && let Some(popup) = open.take() {
        popup.close(replies, cx);
    }
}

pub fn run(
    rx: async_channel::Receiver<Event>,
    local: async_channel::Sender<Event>,
    replies: Sender<Reply>,
) {
    // Registration/upgrade probing never creates a GPUI application or audio interfaces.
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
                    event_loop(&mut open, first, &local, &replies, cx);
                    while let Ok(event) = rx.recv().await {
                        if matches!(event, Event::Quit) {
                            break;
                        }
                        event_loop(&mut open, event, &local, &replies, cx);
                    }
                    if let Some(popup) = open {
                        popup.close(&replies, cx);
                    }
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        });
}
