//! Network and password processing stay off both the window and library threads.
use super::{
    Config, Credentials, Items, Resolution, Result,
    exchange::{self, History, Plan, Space, Transfer},
    local, schedule,
    transport::{self, Store},
};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
};

pub(super) enum Job {
    Versions(Space, String, Items),
    Login(String),
    Backup(Config, String, PathBuf, Items),
    Inspect(String, PathBuf, Items),
    Connect(Config, String, bool, Items, Option<(String, History)>),
    Preview(Space, Items),
    Confirm(Space, Plan, BTreeMap<String, Resolution>),
    Sync(Space, Items, bool),
}

pub(super) enum Output {
    Versions(Space, Vec<(String, String, super::Item)>, Items),
    Login(Credentials),
    Backup(String, usize),
    Inspect(Items, Items),
    Preview(Space, Plan, String),
    Transfer(Space, Transfer),
    Deferred(&'static str),
}

pub(super) enum Event {
    Prompt(String),
    Complete(Box<Result<Output>>),
}

pub(super) struct Worker {
    pub transferring: bool,
    cancel: Arc<AtomicBool>,
    pub events: Receiver<Event>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Job {
    pub fn start(self) -> Result<Worker> {
        let transferring = matches!(self, Self::Confirm(..) | Self::Sync(..));
        let (tx, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        std::thread::Builder::new()
            .name("cloud-transfer".into())
            .spawn(move || {
                let result = self.run(flag, &tx);
                let _ = tx.send(Event::Complete(Box::new(result)));
            })
            .map_err(|_| "无法启动同步任务。")?;
        Ok(Worker {
            cancel,
            events,
            transferring,
        })
    }

    fn run(self, cancel: Arc<AtomicBool>, tx: &Sender<Event>) -> Result<Output> {
        let active = cancel.clone();
        let open = |config: &Config| -> Result<Store> {
            let mut store = Store::open(config.credentials.clone())?;
            store.guard(move || !cancel.load(Ordering::Acquire));
            Ok(store)
        };
        let (mut store, mut space, local, recovery) = match self {
            Job::Versions(mut space, key, before) => {
                let mut store = open(&space.config)?;
                let rows = space.versions(&mut store, &key)?;
                space.config.credentials = store.credentials();
                return Ok(Output::Versions(space, rows, before));
            }
            Job::Login(id) => {
                return transport::authorize(
                    &id,
                    move || !active.load(Ordering::Acquire),
                    |message| {
                        let _ = tx.send(Event::Prompt(message));
                    },
                )
                .map(Output::Login);
            }
            Job::Backup(config, password, path, items) => {
                let (recovery, count) = local::backup(&path, &password, &config, items)?;
                return Ok(Output::Backup(recovery, count));
            }
            Job::Inspect(password, path, before) => {
                return Ok(Output::Inspect(local::restore(&path, &password)?, before));
            }
            Job::Connect(config, password, create, local, history) => {
                let mut store = open(&config)?;
                let (mut space, recovery) =
                    exchange::connect(&mut store, config, &password, create)?;
                if let Some((vault, history)) = history
                    && space.vault == vault
                {
                    space.history = history;
                }
                (store, space, local, recovery)
            }
            Job::Preview(space, items) => (open(&space.config)?, space, items, String::new()),
            Job::Confirm(mut space, plan, choices) => {
                let mut store = open(&space.config)?;
                let transfer = space.transfer(&mut store, plan, choices, true)?;
                space.config.credentials = store.credentials();
                return Ok(Output::Transfer(space, transfer));
            }
            Job::Sync(mut space, local, auto) => {
                if auto && let Some(reason) = schedule::hold(&space.config) {
                    return Ok(Output::Deferred(reason));
                }
                let mut store = open(&space.config)?;
                let plan = space.plan(&mut store, local, false)?;
                let transfer = space.transfer(&mut store, plan, BTreeMap::new(), false)?;
                space.config.credentials = store.credentials();
                return Ok(Output::Transfer(space, transfer));
            }
        };
        let plan = space.plan(&mut store, local, true);
        if let Err(error) = plan {
            if !recovery.is_empty() {
                let _ = tx.send(Event::Prompt(recovery));
            }
            return Err(error);
        }
        space.config.credentials = store.credentials();
        Ok(Output::Preview(space, plan?, recovery))
    }
}
