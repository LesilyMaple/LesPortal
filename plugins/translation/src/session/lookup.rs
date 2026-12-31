use super::{LookupRequest, Session};
use crate::{
    bridge::{RequestError, Source, UiEvent},
    providers,
    translation::Direction,
    uapi,
};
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
        provider: Source,
        source: String,
        direction: Direction,
    ) -> io::Result<()> {
        let prefix = lookup_prefix(provider);
        let runtime = match &mut self.lookup_runtime {
            Some(runtime) => runtime,
            slot @ None => match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
            {
                Ok(runtime) => slot.insert(runtime),
                Err(error) => {
                    let step = format!("{prefix}_WORKER_START");
                    self.diagnostic(
                        &execution,
                        None,
                        &step,
                        &step,
                        error.raw_os_error().map(|code| code as u32),
                    )?;
                    return self.ui(UiEvent::LookedUp {
                        execution,
                        request,
                        provider,
                        result: Err(RequestError::new(
                            "翻译线程未能启动，请重新打开翻译窗口。",
                            false,
                        )),
                    });
                }
            },
        };
        let task = runtime.spawn(async move {
            match provider {
                Source::Uapi => uapi::translate(&source, direction).await,
                Source::IndexTranslate => providers::index_translate(&source, direction).await,
                Source::Qq => providers::qq(&source, direction).await,
                Source::MyMemory => providers::my_memory(&source, direction).await,
                Source::Ai => unreachable!(),
            }
        });
        self.lookup_requests.push(LookupRequest {
            provider,
            ui_id: request,
            task,
        });
        Ok(())
    }

    pub(super) fn advance_lookup(&mut self) -> io::Result<()> {
        let mut cx = Context::from_waker(Waker::noop());
        let Some((index, outcome)) =
            self.lookup_requests
                .iter_mut()
                .enumerate()
                .find_map(
                    |(i, active)| match Pin::new(&mut active.task).poll(&mut cx) {
                        Poll::Ready(outcome) => Some((i, outcome)),
                        Poll::Pending => None,
                    },
                )
        else {
            return Ok(());
        };
        let LookupRequest {
            ui_id: request,
            provider,
            ..
        } = self.lookup_requests.swap_remove(index);
        let prefix = lookup_prefix(provider);
        let Some(execution) = self.window.as_ref().map(|w| w.id.clone()) else {
            return Ok(());
        };
        let result = match outcome {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(error)) => {
                // Providers may already qualify their diagnostic codes. Classify
                // the common reason without embedding another provider's codes.
                let reason = error
                    .step
                    .strip_prefix(prefix)
                    .and_then(|rest| rest.strip_prefix('_'))
                    .unwrap_or(error.step);
                let step = format!("{prefix}_{reason}");
                let code = error.http_status.map(|status| format!("HTTP_{status}"));
                self.diagnostic(
                    &execution,
                    None,
                    &step,
                    code.as_deref().unwrap_or(&step),
                    error.system_code,
                )?;
                let retryable = matches!(
                    reason,
                    "TIMEOUT"
                        | "CONNECT"
                        | "HTTP_HANDSHAKE"
                        | "SEND"
                        | "READ"
                        | "RATE_LIMIT"
                        | "TEMPORARY"
                ) || matches!(error.http_status, Some(500..=599));
                Err(RequestError::new(error.message, retryable))
            }
            Err(_) => {
                let step = format!("{prefix}_WORKER_EXIT");
                self.diagnostic(&execution, None, &step, &step, None)?;
                Err(RequestError::new(
                    "翻译请求意外中断，请重新打开翻译窗口。",
                    false,
                ))
            }
        };
        self.ui(UiEvent::LookedUp {
            execution,
            request,
            provider,
            result,
        })
    }
}

fn lookup_prefix(provider: Source) -> &'static str {
    match provider {
        Source::Uapi => "UAPI",
        Source::IndexTranslate => "INDEX_TRANSLATE",
        Source::Qq => "QQ",
        Source::MyMemory => "MYMEMORY",
        Source::Ai => unreachable!(),
    }
}
