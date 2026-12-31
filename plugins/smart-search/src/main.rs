#![windows_subsystem = "windows"]

mod calc;
mod native;
mod route;
mod session;
mod ui;

#[derive(Clone, Copy)]
struct Failure {
    step: &'static str,
    message: &'static str,
    code: Option<u32>,
}

impl Failure {
    fn new(step: &'static str, message: &'static str) -> Self {
        Self {
            step,
            message,
            code: None,
        }
    }

    fn system(self, code: u32) -> Self {
        Self {
            code: Some(code),
            ..self
        }
    }
}

fn main() -> std::io::Result<()> {
    let (windows, requests) = async_channel::unbounded();
    let worker = std::thread::spawn(move || session::run(windows));
    ui::run(requests);
    worker
        .join()
        .map_err(|_| std::io::Error::other("智能搜索会话异常退出"))?
}
