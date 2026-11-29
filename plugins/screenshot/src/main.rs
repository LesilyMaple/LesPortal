#![windows_subsystem = "windows"]
mod annotation;
mod diagnostics;
mod editor;
mod geometry;
mod ipc;
mod live;
mod media;
mod native;
mod toolbar_icons;
mod views;

fn main() {
    diagnostics::install_panic_hook();
    native::enable_dpi();
    let (tx, rx) = async_channel::unbounded();
    let worker = std::thread::spawn(|| ipc::run(tx).inspect_err(diagnostics::ipc_error));
    editor::serve(rx);
    if !matches!(worker.join(), Ok(Ok(()))) {
        std::process::exit(1)
    }
}
