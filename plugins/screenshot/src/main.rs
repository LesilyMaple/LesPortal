#![windows_subsystem = "windows"]
mod annotation;
mod editor;
mod geometry;
mod ipc;
mod live;
mod media;
mod native;
mod toolbar_icons;
mod views;

fn main() {
    native::enable_dpi();
    let (tx, rx) = async_channel::unbounded();
    let worker = std::thread::spawn(|| ipc::run(tx));
    editor::serve(rx);
    if !matches!(worker.join(), Ok(Ok(()))) {
        std::process::exit(1)
    }
}
