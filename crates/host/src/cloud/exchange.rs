//! A commit is published after all its immutable bodies. Competing commits
//! retain their parents, so listing them in any order gives the same heads.
mod plan;

use super::{
    Config, Direction, Item, Items, Resolution, Result, Row,
    crypto::{Header, Key},
    transport::Store,
    valid_id,
};
use plan::Op;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const BROKEN: &str = "[pause]云端版本链不完整或已改变，已停止同步。";
const VAULT: &str = "vault.json";
const LIMIT: usize = 4 * 1024 * 1024;
const TOTAL: usize = 64 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Version {
    created: i64,
    id: String,
    parents: BTreeSet<String>,
    meta: Item,
    hash: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct History {
    known: BTreeSet<String>,
    base: BTreeMap<String, String>,
    approved: BTreeSet<String>,
    revoked: BTreeSet<String>,
    #[serde(skip)]
    cache: BTreeMap<String, Vec<Version>>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Space {
    pub config: Config,
    pub key: Key,
    pub vault: String,
    pub history: History,
    pub paused: bool,
    pub enabled: bool,
}

pub(super) struct Plan {
    pub local: Items,
    pub rows: Vec<Row>,
    ops: BTreeMap<String, Op>,
    heads: BTreeMap<String, Vec<Version>>,
    pub incoming: Items,
}

pub(super) struct Transfer {
    pub rows: Vec<Row>,
    pub downloads: Items,
    pub before: Items,
    pub uploaded: usize,
}

fn uid() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn path(id: &str) -> String {
    format!("objects/{}/{id}", &id[..2])
}

fn header(store: &mut Store) -> Result<Option<Header>> {
    store
        .get(VAULT, 8192)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| BROKEN.into()))
        .transpose()
}

pub(super) fn connect(
    store: &mut Store,
    config: Config,
    password: &str,
    create: bool,
) -> Result<(Space, String)> {
    let existing = header(store)?;
    let (header, key, recovery) = match (existing, create) {
        (None, true) => {
            if !store.list()?.is_empty() {
                return Err(BROKEN.into());
            }
            let result = Header::create(password, "space")?;
            store.put_new(VAULT, &serde_json::to_vec(&result.0).map_err(|_| BROKEN)?)?;
            result
        }
        (Some(_), true) => return Err("此目录已有空间，请改用连接已有空间。".into()),
        (None, false) => return Err("未找到同步空间，请检查账户和目录，或新建空间。".into()),
        (Some(header), false) => {
            let key = header.unlock(password, "space")?;
            (header, key, String::new())
        }
    };
    Ok((
        Space {
            config,
            key,
            vault: header.vault,
            history: History::default(),
            paused: true,
            enabled: false,
        },
        recovery,
    ))
}

impl Space {
    fn verify(&self, store: &mut Store) -> Result<BTreeSet<String>> {
        let current = header(store)?.ok_or(BROKEN)?;
        if current.vault != self.vault {
            return Err(BROKEN.into());
        }
        current.verify(&self.key, "space")?;
        let ids: BTreeSet<String> = store.list()?.into_iter().collect();
        if !self.history.known.is_subset(&ids) {
            return Err(BROKEN.into());
        }
        Ok(ids)
    }

    fn index(&mut self, store: &mut Store) -> Result<BTreeMap<String, Vec<Version>>> {
        let ids = self.verify(store)?;
        let mut total = 0usize;
        for id in &ids {
            if !valid_id(id) {
                return Err(BROKEN.into());
            }
            let entries = match self.history.cache.entry(id.clone()) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let path = format!("commits/{id}");
                    let bytes = store.get(&path, LIMIT)?.ok_or(BROKEN)?;
                    let entries: Vec<Version> =
                        self.key.open(&format!("{}/{path}", self.vault), bytes)?;
                    if entries.is_empty() || entries.len() > 10000 {
                        return Err(BROKEN.into());
                    }
                    entry.insert(entries)
                }
            };
            total += serde_json::to_vec(entries).map_err(|_| BROKEN)?.len();
            if total > TOTAL {
                return Err("[pause]空间版本索引超过当前容量上限。".into());
            }
        }
        let mut versions = BTreeMap::new();
        let mut children: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut pending = BTreeMap::new();
        let mut queue = vec![];
        for v in self.history.cache.values().flatten() {
            if !valid_id(&v.id)
                || !v.meta.value.is_null()
                || v.hash.len() != 64
                || v.parents.len() > 1024
                || versions.insert(v.id.as_str(), v).is_some()
            {
                return Err(BROKEN.into());
            }
            if v.parents.is_empty() {
                queue.push(v.id.as_str())
            }
            pending.insert(v.id.as_str(), v.parents.len());
            for parent in &v.parents {
                children.entry(parent).or_default().push(&v.id);
            }
        }
        let mut heads: BTreeMap<String, Vec<Version>> = BTreeMap::new();
        let mut visited = 0;
        while let Some(id) = queue.pop() {
            visited += 1;
            let current = versions[id];
            let key = current.meta.key();
            if let Some(next) = children.get(id) {
                for child in next {
                    if versions[child].meta.key() != key {
                        return Err(BROKEN.into());
                    }
                    let count = pending.get_mut(child).ok_or(BROKEN)?;
                    *count -= 1;
                    if *count == 0 {
                        queue.push(child);
                    }
                }
            } else {
                heads.entry(key).or_default().push(current.clone());
            }
        }
        if visited != versions.len() || heads.len() > 10000 {
            return Err(BROKEN.into());
        }
        self.history.known = ids;
        Ok(heads)
    }

    pub fn plan(&mut self, store: &mut Store, local: Items, interactive: bool) -> Result<Plan> {
        let heads = self.index(store)?;
        let mut plan = Plan {
            local,
            heads,
            ops: BTreeMap::new(),
            rows: vec![],
            incoming: Items::new(),
        };
        let mut total = 0;
        let keys: BTreeSet<_> = plan
            .local
            .keys()
            .chain(plan.heads.keys())
            .cloned()
            .collect();
        for key in keys {
            let (op, row, read) = plan.classify(self, &key, interactive);
            if read {
                let version = &plan.heads[&key][0];
                let path = path(&version.id);
                let bytes = store.get(&path, LIMIT)?.ok_or(BROKEN)?;
                total += bytes.len();
                if total > TOTAL {
                    return Err("[pause]本次下载过大，请缩小范围。".into());
                }
                let item: Item = self.key.open(&format!("{}/{path}", self.vault), bytes)?;
                if item.key() != key
                    || item.hash() != version.hash
                    || item.label != version.meta.label
                {
                    return Err(BROKEN.into());
                }
                plan.incoming.insert(key.clone(), item);
            }
            plan.ops.insert(key, op);
            plan.rows.push(row);
        }
        plan.rows
            .sort_by(|a, b| (&a.group, &a.label).cmp(&(&b.group, &b.label)));
        Ok(plan)
    }

    pub fn transfer(
        &mut self,
        store: &mut Store,
        mut plan: Plan,
        choices: BTreeMap<String, Resolution>,
        confirm: bool,
    ) -> Result<Transfer> {
        if confirm && self.verify(store)? != self.history.known {
            return Err("[pause]云端在预览后发生变化，请重新预览。".into());
        }
        let mut uploads = vec![];
        let mut downloads = Items::new();
        for row in &mut plan.rows {
            let key = &row.key;
            if row.blocked || !row.selected {
                continue;
            }
            let op = plan.ops[key];
            let choice = choices.get(key).copied().unwrap_or_default();
            let direction = self.config.row_direction(row);
            if confirm {
                self.history.revoked.remove(&row.owner);
                self.history.approved.insert(row.group.clone());
            }
            match op {
                Op::Same => {
                    self.history
                        .base
                        .insert(key.clone(), plan.local[key].hash());
                }
                Op::Send | Op::Decide
                    if op == Op::Send
                        || (choice == Resolution::Local && direction != Direction::Download) =>
                {
                    let item = &plan.local[key];
                    let id = uid();
                    let path = path(&id);
                    let bytes = self.key.seal(&format!("{}/{path}", self.vault), item)?;
                    if bytes.len() > LIMIT {
                        return Err("[pause]条目超过空间单项上限。".into());
                    }
                    store.put_new(&path, &bytes)?;
                    let mut meta = item.clone();
                    meta.value = serde_json::Value::Null;
                    let parents = plan
                        .heads
                        .get(key)
                        .into_iter()
                        .flatten()
                        .map(|v| v.id.clone())
                        .collect();
                    uploads.push(Version {
                        created: time::OffsetDateTime::now_utc().unix_timestamp(),
                        id,
                        meta,
                        parents,
                        hash: item.hash(),
                    });
                    row.status = "已上传".into();
                    row.has_history = true;
                    row.conflict = false;
                }
                Op::Receive | Op::Decide
                    if op == Op::Receive
                        || (choice == Resolution::Remote && direction != Direction::Upload) =>
                {
                    if let Some(item) = plan.incoming.remove(key) {
                        downloads.insert(key.clone(), item);
                    }
                }
                Op::Decide => {
                    row.status = "冲突已保留，所选方向不允许或尚未决定。".into();
                }
                _ => (),
            }
        }
        if !uploads.is_empty() {
            let id = uid();
            let path = format!("commits/{id}");
            let bytes = self.key.seal(&format!("{}/{path}", self.vault), &uploads)?;
            if bytes.len() > LIMIT {
                return Err("[pause]本批次索引过大，请缩小范围。".into());
            }
            store.put_new(&path, &bytes)?;
            self.history.known.insert(id);
            for v in &uploads {
                self.accept(&v.meta.key(), v.hash.clone());
            }
        }
        self.enabled = true;
        self.paused = false;
        Ok(Transfer {
            rows: plan.rows,
            downloads,
            before: plan.local,
            uploaded: uploads.len(),
        })
    }

    pub fn accept(&mut self, key: &str, hash: String) {
        self.history.base.insert(key.to_owned(), hash);
    }

    // Timestamps only order the history picker. They never decide a merge.
    pub fn versions(
        &mut self,
        store: &mut Store,
        key: &str,
    ) -> Result<Vec<(String, String, Item)>> {
        let heads = self.index(store)?;
        let latest = heads.get(key).ok_or("云端该条目没有历史记录。")?;
        let (_, direction) = self.config.scope(&latest[0].meta);
        if !matches!(direction, Direction::Download | Direction::Both) {
            return Err("当前条目不允许下载。".into());
        }
        let cutoff = time::OffsetDateTime::now_utc().unix_timestamp() - 30 * 86400;
        let mut all = vec![];
        for entry in self
            .history
            .cache
            .values()
            .flatten()
            .filter(|v| v.meta.key() == key)
        {
            let head = latest.iter().any(|v| v.id == entry.id);
            if head || entry.created >= cutoff {
                all.push((head, entry));
            }
        }
        all.sort_by_key(|(head, v)| std::cmp::Reverse((*head, v.created)));
        let mut total = 0;
        let mut result = vec![];
        for (head, v) in all.into_iter().take(128) {
            let path = path(&v.id);
            let bytes = store.get(&path, LIMIT)?.ok_or(BROKEN)?;
            total += bytes.len();
            if total > TOTAL {
                return Err("该条目历史数据超过单次读取限制。".into());
            }
            let item: Item = self.key.open(&format!("{}/{path}", self.vault), bytes)?;
            if item.key() != key || item.hash() != v.hash || item.label != v.meta.label {
                return Err(BROKEN.into());
            }
            let date = time::OffsetDateTime::from_unix_timestamp(v.created).map_err(|_| BROKEN)?;
            let label = format!(
                "{} {} {:02}:{:02}:{:02} UTC · {}",
                if head { "当前" } else { "历史" },
                date.date(),
                date.hour(),
                date.minute(),
                date.second(),
                &v.id[..8]
            );
            result.push((v.id.clone(), label, item));
        }
        Ok(result)
    }
}

impl History {
    pub fn revoke(&mut self, plugin: &str) {
        if self.approved.remove(&format!("{plugin}/preferences")) {
            self.revoked.insert(plugin.into());
        }
    }
}
