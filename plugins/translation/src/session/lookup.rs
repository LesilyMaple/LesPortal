use super::{Request, Session, Work};
use crate::{bridge::UiEvent, youdao};
use std::{
    future::Future,
    io,
    pin::Pin,
    task::{Context, Poll, Waker},
};

impl Session<'_> {
    pub(super) fn start_lookup(
        &mut self,
        execution: String,
        request: u64,
        source: String,
    ) -> io::Result<()> {
        let runtime = match &mut self.lookup_runtime {
            Some(runtime) => runtime,
            slot @ None => match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
            {
                Ok(runtime) => slot.insert(runtime),
                Err(error) => {
                    self.diagnostic(
                        &execution,
                        None,
                        "YOUDAO_WORKER_START",
                        "YOUDAO_WORKER_START",
                        error.raw_os_error().map(|code| code as u32),
                    )?;
                    return self.ui(UiEvent::LookedUp {
                        execution,
                        request,
                        result: Err("有道查询线程未能启动，请重试。".into()),
                    });
                }
            },
        };
        let task = runtime.spawn(async move { youdao::lookup(&source).await });
        self.request = Some(Request {
            ui_id: request,
            work: Work::Youdao(task),
        });
        Ok(())
    }

    pub(super) fn advance_lookup(&mut self) -> io::Result<()> {
        let Some(Request {
            ui_id,
            work: Work::Youdao(task),
        }) = &mut self.request
        else {
            return Ok(());
        };
        // The IPC loop polls pending work while its window is open.
        let Poll::Ready(outcome) = Pin::new(task).poll(&mut Context::from_waker(Waker::noop()))
        else {
            return Ok(());
        };
        let request = *ui_id;
        self.request = None;
        let Some(execution) = self.window.as_ref().map(|w| w.id.clone()) else {
            return Ok(());
        };
        let result = match outcome {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(error)) => {
                let code = error.http_status.map(|status| format!("HTTP_{status}"));
                self.diagnostic(
                    &execution,
                    None,
                    error.step,
                    code.as_deref().unwrap_or(error.step),
                    error.system_code,
                )?;
                Err(error.message.into())
            }
            Err(_) => {
                self.diagnostic(
                    &execution,
                    None,
                    "YOUDAO_WORKER_EXIT",
                    "YOUDAO_WORKER_EXIT",
                    None,
                )?;
                Err("有道查询意外中断，请重试。".into())
            }
        };
        self.ui(UiEvent::LookedUp {
            execution,
            request,
            result,
        })
    }
}
