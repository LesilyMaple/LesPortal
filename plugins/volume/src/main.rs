#![windows_subsystem = "windows"]

mod audio;
mod diagnostics;
mod placement;
mod session;
mod view;
mod window;

fn main() {
    placement::enable_per_monitor_dpi();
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
