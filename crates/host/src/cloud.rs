//! Personal cloud sync. Authentication material stays on the manager/worker
//! boundary. Only the redacted View is projected into LibraryState.
mod crypto;
mod exchange;
mod local;
mod manager;
mod policy;
mod schedule;
mod transport;
mod worker;
pub(crate) use manager::Manager;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Provider {
    #[default]
    Nutstore,
    WebDav,
    R2,
    S3,
    OneDrive,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Preset {
    Basic,
    #[default]
    Recommended,
    Complete,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Direction {
    #[default]
    Both,
    Upload,
    Download,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Frequency {
    #[default]
    Smart,
    Fast,
    Economy,
    Custom,
    Manual,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Resolution {
    Local,
    Remote,
    #[default]
    Skip,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Credentials {
    pub provider: Provider,
    pub endpoint: String,
    pub account: String,
    pub secret: String,
    pub bucket: String,
    pub region: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Config {
    pub credentials: Credentials,
    pub preset: Preset,
    pub direction: Direction,
    pub frequency: Frequency,
    pub delay_secs: u32,
    pub poll_mins: u32,
    pub remember: bool,
    pub pause_metered: bool,
    pub pause_games: bool,
    pub auto_official: bool,
    pub ask_third_party: bool,
    pub rules: BTreeMap<String, Direction>,
    pub excluded: BTreeSet<String>,
    pub included: BTreeSet<String>,
    pub selected_only: BTreeSet<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            credentials: Credentials::default(),
            preset: Preset::Recommended,
            direction: Direction::Both,
            frequency: Frequency::Smart,
            delay_secs: 10,
            poll_mins: 5,
            remember: false,
            pause_metered: true,
            pause_games: true,
            auto_official: true,
            ask_third_party: false,
            rules: BTreeMap::new(),
            excluded: BTreeSet::new(),
            included: BTreeSet::new(),
            selected_only: BTreeSet::new(),
        }
    }
}

#[derive(Clone, Default, PartialEq)]
pub(crate) struct Row {
    pub has_history: bool,
    pub parallel: bool,
    pub key: String,
    pub owner: String,
    pub owner_label: String,
    pub group: String,
    pub category: String,
    pub label: String,
    pub status: String,
    pub selected: bool,
    pub conflict: bool,
    pub blocked: bool,
    pub sensitive: bool,
}

#[derive(Clone, Default, PartialEq)]
pub(crate) struct View {
    pub has_checkpoint: bool,
    pub versions: bool,
    pub config: Config,
    pub status: String,
    pub busy: bool,
    pub connected: bool,
    pub enabled: bool,
    pub paused: bool,
    pub restoring: bool,
    pub authorized: bool,
    pub recovery: String,
    pub rows: Vec<Row>,
    pub preview: bool,
    pub last_sync: Option<u64>,
    pub error: bool,
}

pub(crate) enum Action {
    Authorize(String),
    Preview(Box<Config>, String),
    Create(Box<Config>, String),
    Apply(Box<Config>, BTreeMap<String, Resolution>),
    Sync,
    Pause,
    Resume,
    Disconnect,
    DismissRecovery,
    Backup(Box<Config>, String, PathBuf),
    ReadBackup(String, PathBuf),
    ReadCheckpoint,
    History(String),
    Restore(BTreeSet<String>),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Item {
    pub owner: String,
    pub category: String,
    pub id: String,
    pub label: String,
    pub value: serde_json::Value,
}

type Items = BTreeMap<String, Item>;
type Result<T> = std::result::Result<T, String>;

fn valid_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn collect(items: Vec<Item>) -> Result<Items> {
    let mut map = Items::new();
    for item in items {
        if map.len() >= 10000 || map.insert(item.key(), item).is_some() {
            return Err("[pause]同步条目数量超限或标识重复，请核对资料库。".into());
        }
    }
    Ok(map)
}

impl Item {
    fn key(&self) -> String {
        digest(&(&self.owner, &self.category, &self.id))
    }
    fn hash(&self) -> String {
        digest(&(&self.owner, &self.category, &self.id, &self.value))
    }
}

fn digest(value: &impl Serialize) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).expect("typed sync value"))
    )
}
