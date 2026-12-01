#![windows_subsystem = "windows"]

mod bridge;
mod controller;
mod data;
mod native;
mod preferences;
mod session;
mod ui;

fn main() {
    let (events, receive_events) = async_channel::unbounded();
    let (actions, receive_actions) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let result = session::run(&events, receive_actions);
        if let Err(error) = &result {
            data::Fault::io("SESSION_STOPPED", error).log(None);
        }
        let _ = events.send_blocking(bridge::UiEvent::Quit);
        result
    });
    ui::run(receive_events, actions);
    if !matches!(worker.join(), Ok(Ok(()))) {
        std::process::exit(1);
    }
}
