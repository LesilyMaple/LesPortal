//! The Host owns the credentials, socket and response queue for each AI request.

mod response;
mod upstream;

use serde_json::Value;
use tokio::{runtime::Runtime, sync::mpsc, task::JoinHandle};

pub(super) use upstream::{Config, Failure, Operation};

pub(super) enum Event {
    Delta(String),
    End(Result<Value, Failure>),
}

#[derive(Default)]
pub(super) struct Worker {
    runtime: Option<Runtime>,
}

impl Worker {
    pub(super) fn start(&mut self, operation: Operation, config: Config) -> Result<Task, Failure> {
        if config.key.trim().is_empty() {
            return Err(Failure::at("AI_KEY_UNAVAILABLE", "AI_OPEN_CONFIG"));
        }
        // Offline use never starts a network runtime. Reuse it across authorized calls.
        let runtime = match &mut self.runtime {
            Some(runtime) => runtime,
            slot @ None => slot.insert(
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .map_err(|err| Failure::transport("AI_WORKER_STOPPED", "AI_SCHEDULE", &err))?,
            ),
        };
        // The final receipt follows all text on the same bounded, per-request queue.
        let (sender, events) = mpsc::channel(128);
        let handle = runtime.spawn(async move {
            let result = upstream::run(operation, config, &sender).await;
            let _ = sender.send(Event::End(result)).await;
        });
        Ok(Task {
            handle: Some(handle),
            events,
            cancelled: false,
        })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            // DNS lookups may still be blocking when the Host exits.
            runtime.shutdown_background();
        }
    }
}

pub(super) struct Task {
    handle: Option<JoinHandle<()>>,
    events: mpsc::Receiver<Event>,
    cancelled: bool,
}

impl Task {
    pub(super) fn cancel(&mut self) {
        if let Some(handle) = &self.handle {
            self.cancelled = true;
            handle.abort();
        }
    }

    pub(super) fn try_recv(&mut self) -> Option<Event> {
        self.handle.as_ref()?;
        let event = if self.cancelled {
            // Discard queued output even when the request finished just before cancellation.
            Event::End(Err(Failure::at("AI_CANCELLED", "AI_CANCEL_REQUEST")))
        } else {
            match self.events.try_recv() {
                Ok(event) => event,
                Err(mpsc::error::TryRecvError::Empty) => return None,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    Event::End(Err(Failure::at("AI_WORKER_STOPPED", "AI_FINISH_REQUEST")))
                }
            }
        };
        if matches!(event, Event::End(_)) {
            self.handle = None;
        }
        Some(event)
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        self.cancel();
    }
}
