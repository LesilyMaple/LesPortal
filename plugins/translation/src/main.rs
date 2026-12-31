#![windows_subsystem = "windows"]

mod bridge;
mod http;
mod providers;
mod session;
mod translation;
mod uapi;
mod ui;

fn main() {
    let (events, receive_events) = async_channel::unbounded();
    let (actions, receive_actions) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let result = session::run(&events, receive_actions);
        let _ = events.send_blocking(bridge::UiEvent::Quit);
        result
    });
    ui::run(receive_events, actions);
    if !matches!(worker.join(), Ok(Ok(()))) {
        std::process::exit(1);
    }
}
