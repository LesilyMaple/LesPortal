#![windows_subsystem = "windows"]

mod actions;
mod elevation;
mod files;
mod graph;
mod presentation;
mod scan;
mod session;
mod ui;
mod window;

fn main() {
    if elevation::worker() {
        return;
    }
    unsafe {
        windows_sys::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
    let (events, incoming) = async_channel::unbounded();
    let local = events.clone();
    let (replies, responses) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let result = session::run(&events, responses);
        let _ = events.send_blocking(window::Event::Quit);
        result
    });
    window::run(incoming, local, replies);
    if !matches!(worker.join(), Ok(Ok(()))) {
        std::process::exit(1);
    }
}
