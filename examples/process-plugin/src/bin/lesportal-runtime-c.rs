#[path = "../app.rs"]
mod app;
#[path = "../session.rs"]
mod session;
#[path = "../window.rs"]
mod window;
use app::log;

fn main() -> std::io::Result<()> {
    app::run(include_bytes!("../../package-runtime-c/manifest.json"))
}
