use crate::session;

use std::io::{self, Write};
use std::process;
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn log(event: impl std::fmt::Display) {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let _ = writeln!(
        io::stdout().lock(),
        "time_unix_ms={} role=plugin plugin_pid={} event={event}",
        time.as_millis(),
        process::id()
    );
}

pub(crate) fn run(manifest: &'static [u8]) -> io::Result<()> {
    log("started");
    if std::env::var_os("LESPORTAL_PIPE_NAME").is_some() {
        let result = session::run(manifest);
        log(if result.is_ok() {
            "session_closed"
        } else {
            "session_failed"
        });
        return result;
    }
    // Host 持有管道的写端。读到 EOF 时示例正常退出。
    io::copy(&mut io::stdin().lock(), &mut io::sink())?;
    log("stdin_closed");
    Ok(())
}
