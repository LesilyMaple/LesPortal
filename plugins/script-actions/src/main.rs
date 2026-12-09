#![windows_subsystem = "windows"]

mod diagnostics;
mod exchange;
use lesportal_script_actions::{filenames, interpreters, local_path, model, ui};
mod runner;
mod session;
mod store;

fn main() {
    if let Some(code) = runner::helper_entry() {
        std::process::exit(code);
    }
    let (events, receive_events) = async_channel::unbounded();
    let (actions, receive_actions) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let result = session::run(&events, receive_actions);
        let _ = events.send_blocking(ui::Event::Quit);
        result
    });
    ui::run(receive_events, actions);
    if !matches!(worker.join(), Ok(Ok(()))) {
        std::process::exit(1);
    }
}
