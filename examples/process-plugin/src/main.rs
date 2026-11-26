mod app;
mod session;
mod window;
use app::log;

fn main() -> std::io::Result<()> {
    app::run(include_bytes!("../package/manifest.json"))
}
