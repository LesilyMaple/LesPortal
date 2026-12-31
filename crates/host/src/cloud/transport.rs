//! Blocking transport for the dedicated synchronization worker. No provider
//! receives a local path or application plaintext.
mod http;
mod onedrive;
mod s3;
mod webdav;
mod xml;

use super::{Credentials, Provider};
use http::Http;
use std::collections::BTreeSet;
use url::Url;

pub(crate) use onedrive::authorize;

const ROOT: &str = "LesPortal/v1/";
const INVALID: &str = "[pause]云存储地址或配置无效，请检查连接设置。";
const INCOMPLETE: &str = "[pause]云端目录不完整或格式异常，已暂停同步。";
const CHANGED: &str = "[pause]云端已有不同内容或对象名称发生变化，已停止写入。";
const AUTH: &str = "[auth]云存储授权失效或权限不足，请检查账户并重新授权。";
const MAX_COMMITS: usize = 65_536;
const MAX_OBJECT: usize = 24 * 1024 * 1024;
const MAX_PAGE: usize = 4 * 1024 * 1024;

type Outcome<T> = Result<T, String>;

fn endpoint(address: &str) -> Outcome<Url> {
    let url = Url::parse(address).map_err(|_| INVALID)?;
    if url.scheme() != "https"
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
    {
        return Err(INVALID.into());
    }
    Ok(url)
}

fn is_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn check_key(key: &str) -> Outcome<()> {
    let parts: Vec<_> = key.split('/').collect();
    let allowed = match parts.as_slice() {
        ["vault.json"] => true,
        ["commits", id] => is_id(id),
        ["objects", prefix, id] => prefix.len() == 2 && is_id(id) && id.starts_with(*prefix),
        _ => false,
    };
    allowed.then_some(()).ok_or_else(|| INVALID.to_owned())
}

fn record(ids: &mut BTreeSet<String>, name: &str) -> Outcome<()> {
    if !is_id(name) || ids.len() >= MAX_COMMITS || !ids.insert(name.to_owned()) {
        return Err(INCOMPLETE.into());
    }
    Ok(())
}

enum Backend {
    Dav(webdav::Dav),
    S3(s3::S3),
    Graph(onedrive::Graph),
}

pub(crate) struct Store {
    credentials: Credentials,
    remote: Backend,
    http: Http,
}

impl Store {
    pub(crate) fn open(credentials: Credentials) -> Outcome<Self> {
        let remote = match credentials.provider {
            Provider::Nutstore | Provider::WebDav => Backend::Dav(webdav::Dav::new(&credentials)?),
            Provider::R2 | Provider::S3 => Backend::S3(s3::S3::new(&credentials)?),
            Provider::OneDrive => Backend::Graph(onedrive::Graph::new(&credentials)?),
        };
        Ok(Self {
            credentials,
            remote,
            http: Http::new()?,
        })
    }

    pub(crate) fn credentials(&self) -> Credentials {
        self.credentials.clone()
    }

    pub(crate) fn guard(&mut self, check: impl Fn() -> bool + Send + 'static) {
        self.http.guard = Some(Box::new(check));
    }

    pub(crate) fn list(&mut self) -> Outcome<Vec<String>> {
        match &mut self.remote {
            Backend::Dav(dav) => dav.list(&self.http),
            Backend::S3(s3) => s3.list(&self.http, &self.credentials),
            Backend::Graph(graph) => graph.list(&self.http, &mut self.credentials),
        }
    }

    pub(crate) fn get(&mut self, key: &str, limit: usize) -> Outcome<Option<Vec<u8>>> {
        check_key(key)?;
        let limit = limit.min(MAX_OBJECT);
        match &mut self.remote {
            Backend::Dav(dav) => dav.get(&self.http, key, limit),
            Backend::S3(s3) => s3.get(&self.http, &self.credentials, key, limit),
            Backend::Graph(graph) => graph.get(&self.http, &mut self.credentials, key, limit),
        }
    }

    /// Never retry a write as an overwrite. Confirm ambiguous results by
    /// checking the original bytes at the original key.
    pub(crate) fn put_new(&mut self, key: &str, bytes: &[u8]) -> Outcome<()> {
        check_key(key)?;
        if bytes.is_empty() || bytes.len() > MAX_OBJECT {
            return Err("[pause]待上传的云端对象大小超出限制。".into());
        }
        match &mut self.remote {
            Backend::Dav(dav) => dav.put(&self.http, key, bytes)?,
            Backend::S3(s3) => s3.put(&self.http, &self.credentials, key, bytes)?,
            Backend::Graph(graph) => graph.put(&self.http, &mut self.credentials, key, bytes)?,
        }
        match self.get(key, bytes.len())? {
            Some(stored) if stored == bytes => Ok(()),
            Some(_) => Err(CHANGED.into()),
            None => Err("云端写入结果尚未确认，请稍后重试。".into()),
        }
    }
}
