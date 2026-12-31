use super::{
    AUTH, CHANGED, Credentials, INCOMPLETE, INVALID, MAX_COMMITS, MAX_PAGE, Outcome, Provider,
    ROOT, endpoint, http::Http, is_id, xml,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use hyper::{Request, header};
use std::collections::{BTreeMap, BTreeSet};
use url::Url;

const DISCOVER: &[u8] = br#"<?xml version="1.0" encoding="utf-8"?>
<D:propfind xmlns:D="DAV:"><D:prop><D:resourcetype/></D:prop></D:propfind>"#;

// DAV has no universal continuation token. Nutstore limits one response to
// 750 entries. Leave room for simultaneous writers and reject suspect pages.
const SEGMENT_SIZE: usize = 512;
const PAGE_CAP: usize = 750;

#[derive(Default)]
struct Index {
    files: BTreeMap<String, u32>,
    last_segment: u32,
    last_count: usize,
}

pub(super) struct Dav {
    base: Url,
    auth: String,
    directories: BTreeSet<String>,
    index: Option<Index>,
}

impl Dav {
    pub fn new(c: &Credentials) -> Outcome<Self> {
        if c.account.is_empty()
            || c.account.contains(':')
            || c.secret.is_empty()
            || c.account
                .chars()
                .chain(c.secret.chars())
                .any(char::is_control)
        {
            return Err(INVALID.into());
        }
        let mut base = match c.provider {
            Provider::Nutstore => endpoint("https://dav.jianguoyun.com/dav/")?,
            _ => endpoint(&c.endpoint)?,
        };
        if !base.path().ends_with('/') {
            base.path_segments_mut().map_err(|_| INVALID)?.push("");
        }
        let login = STANDARD.encode(format!("{}:{}", c.account, c.secret));
        Ok(Self {
            base,
            auth: format!("Basic {login}"),
            directories: BTreeSet::new(),
            index: None,
        })
    }

    fn url(&self, key: &str) -> Outcome<Url> {
        self.base
            .join(&format!("{ROOT}{key}"))
            .map_err(|_| INVALID.into())
    }

    fn request(&self, method: &str) -> hyper::http::request::Builder {
        Request::builder()
            .method(method)
            .header(header::AUTHORIZATION, &self.auth)
    }

    fn remember_parents(&mut self, key: &str) {
        let full = format!("{ROOT}{key}");
        for (at, _) in full.match_indices('/') {
            self.directories.insert(full[..=at].to_owned());
        }
    }

    fn check_root(&self, http: &Http) -> Outcome<()> {
        let reply = http.send(
            &self.base,
            self.request("PROPFIND")
                .header("Depth", "0")
                .header(header::CONTENT_TYPE, "application/xml; charset=utf-8"),
            DISCOVER,
            MAX_PAGE,
        )?;
        match reply.status {
            207 => parse_children(&self.base, &reply.bytes).map(|_| ()),
            404 => Err("[pause]WebDAV 服务地址或起始目录不存在。".into()),
            _ => Err(reply.error()),
        }
    }

    fn folders(&mut self, http: &Http, key: &str) -> Outcome<()> {
        let mut path = String::new();
        let full = format!("{ROOT}{key}");
        let mut parts = full.split('/').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                break;
            }
            path.push_str(part);
            path.push('/');
            if self.directories.contains(&path) {
                continue;
            }
            let address = self.base.join(&path).map_err(|_| INVALID)?;
            let reply = http.send(&address, self.request("MKCOL"), &[], MAX_PAGE)?;
            if !matches!(reply.status, 201 | 405) {
                return Err(reply.error());
            }
            self.directories.insert(path.clone());
        }
        Ok(())
    }

    fn children(&mut self, http: &Http, key: &str) -> Outcome<Option<BTreeMap<String, bool>>> {
        let address = self.url(key)?;
        let reply = http.send(
            &address,
            self.request("PROPFIND")
                .header("Depth", "1")
                .header(header::CONTENT_TYPE, "application/xml; charset=utf-8"),
            DISCOVER,
            MAX_PAGE,
        )?;
        match reply.status {
            207 => {
                let entries = parse_children(&address, &reply.bytes)?;
                self.remember_parents(key);
                Ok(Some(entries))
            }
            404 => Ok(None),
            _ => Err(reply.error()),
        }
    }

    pub fn list(&mut self, http: &Http) -> Outcome<Vec<String>> {
        self.index = None;
        let mut index = Index::default();
        let mut segments = BTreeSet::new();
        if let Some(folders) = self.children(http, "commits/")? {
            for (name, folder) in folders {
                // A flat commits listing would belong to another layout.
                if is_id(&name) {
                    return Err(INCOMPLETE.into());
                }
                if name.len() == 8 && name.bytes().all(|b| b.is_ascii_digit()) {
                    if !folder {
                        return Err(INCOMPLETE.into());
                    }
                    segments.insert(name.parse::<u32>().map_err(|_| INCOMPLETE)?);
                }
            }
        }
        for (n, segment) in segments.into_iter().enumerate() {
            if segment as usize != n || n > MAX_COMMITS / SEGMENT_SIZE {
                return Err(INCOMPLETE.into());
            }
            let entries = self
                .children(http, &format!("commits/{segment:08}/"))?
                .ok_or(INCOMPLETE)?;
            index.last_segment = segment;
            index.last_count = entries.len();
            for (name, folder) in entries {
                if !is_id(&name) {
                    continue;
                }
                if folder
                    || index.files.len() >= MAX_COMMITS
                    || index.files.insert(name, segment).is_some()
                {
                    return Err(INCOMPLETE.into());
                }
            }
        }
        let names = index.files.keys().cloned().collect();
        self.index = Some(index);
        Ok(names)
    }

    fn resolve(&mut self, http: &Http, key: &str, writing: bool) -> Outcome<Option<String>> {
        let Some(id) = key.strip_prefix("commits/") else {
            return Ok(Some(key.to_owned()));
        };
        if self.index.is_none() {
            self.list(http)?;
        }
        let index = self.index.as_ref().ok_or(INCOMPLETE)?;
        if let Some(n) = index.files.get(id) {
            return Ok(Some(format!("commits/{n:08}/{id}")));
        }
        if !writing {
            return Ok(None);
        }
        if index.files.len() >= MAX_COMMITS {
            return Err(INCOMPLETE.into());
        }
        let n = index.last_segment + u32::from(index.last_count >= SEGMENT_SIZE);
        Ok(Some(format!("commits/{n:08}/{id}")))
    }

    pub fn get(&mut self, http: &Http, key: &str, limit: usize) -> Outcome<Option<Vec<u8>>> {
        let Some(path) = self.resolve(http, key, false)? else {
            return Ok(None);
        };
        let object = http
            .send(&self.url(&path)?, self.request("GET"), &[], limit)?
            .object()?;
        if object.is_some() {
            self.remember_parents(&path);
        } else if key == "vault.json" {
            self.check_root(http)?;
        }
        Ok(object)
    }

    pub fn put(&mut self, http: &Http, key: &str, bytes: &[u8]) -> Outcome<()> {
        let path = self.resolve(http, key, true)?.ok_or(INCOMPLETE)?;
        if let Some(id) = key.strip_prefix("commits/")
            && self
                .index
                .as_ref()
                .is_some_and(|i| i.files.contains_key(id))
        {
            // Already present. Store compares bytes before treating this as success.
            return Ok(());
        }
        let address = self.url(&path)?;
        self.folders(http, &path)?;
        // DAV servers vary in their support for conditional PUT. Protect the
        // one shared, non-random key via DAV's no-overwrite MOVE as well.
        if key == "vault.json" {
            if let Some(current) = self.get(http, key, bytes.len())? {
                return if current == bytes {
                    Ok(())
                } else {
                    Err(CHANGED.into())
                };
            }
            let staged = self.url(&format!("init-{}", uuid::Uuid::new_v4().simple()))?;
            let reply = http.send(
                &staged,
                self.request("PUT")
                    .header(header::IF_NONE_MATCH, "*")
                    .header(header::CONTENT_TYPE, "application/octet-stream"),
                bytes,
                MAX_PAGE,
            )?;
            if reply.status != 201 {
                return Err(reply.error());
            }
            let moved = http.send(
                &staged,
                self.request("MOVE")
                    .header("Destination", address.as_str())
                    .header("Overwrite", "F"),
                &[],
                MAX_PAGE,
            )?;
            return match moved.status {
                201 | 412 => Ok(()), // caller verifies contents in both cases
                _ => Err(moved.error()),
            };
        }
        let result = http.send(
            &address,
            self.request("PUT")
                .header(header::IF_NONE_MATCH, "*")
                .header(header::CONTENT_TYPE, "application/octet-stream"),
            bytes,
            MAX_PAGE,
        );
        match result {
            Ok(reply) if matches!(reply.status, 200 | 201 | 204 | 412) => {}
            other => {
                self.index = None;
                return Err(other.map_or_else(|error| error, |response| response.error()));
            }
        }
        if let Some(id) = key.strip_prefix("commits/") {
            let index = self.index.as_mut().ok_or(INCOMPLETE)?;
            if !index.files.contains_key(id) {
                let n = index.last_segment + u32::from(index.last_count >= SEGMENT_SIZE);
                if n != index.last_segment {
                    index.last_count = 0;
                    index.last_segment = n;
                }
                index.files.insert(id.to_owned(), n);
                index.last_count += 1;
            }
        }
        Ok(())
    }
}

fn parse_children(address: &Url, bytes: &[u8]) -> Outcome<BTreeMap<String, bool>> {
    let mut entries = BTreeMap::new();
    let mut saw_parent = false;
    let mut count = 0usize;
    let mut href = None;
    let mut ok = false;
    let mut directory = false;
    xml::read(bytes, "multistatus", |path, value| {
        match path {
            "multistatus/response/href" => {
                if href
                    .replace(address.join(value.trim()).map_err(|_| INCOMPLETE)?)
                    .is_some()
                {
                    return Err(INCOMPLETE.into());
                }
            }
            "multistatus/response/status" | "multistatus/response/propstat/status" => {
                match value.split_ascii_whitespace().nth(1) {
                    Some("200") => ok = true,
                    Some("401" | "403") => return Err(AUTH.into()),
                    _ => return Err(INCOMPLETE.into()),
                }
            }
            "multistatus/response/propstat/prop/resourcetype/collection" => directory = true,
            "multistatus/response" => {
                count += 1;
                if !ok || count >= PAGE_CAP {
                    return Err(INCOMPLETE.into());
                }
                let child = href.take().ok_or(INCOMPLETE)?;
                if child.origin() != address.origin()
                    || child.query().is_some()
                    || child.fragment().is_some()
                    || !child.username().is_empty()
                    || child.password().is_some()
                {
                    return Err(INCOMPLETE.into());
                }
                let path = child.path().trim_end_matches('/');
                if path == address.path().trim_end_matches('/') {
                    if saw_parent || !directory {
                        return Err(INCOMPLETE.into());
                    }
                    saw_parent = true;
                } else {
                    let name = path.strip_prefix(address.path()).ok_or(INCOMPLETE)?;
                    if name.is_empty()
                        || name.contains('/')
                        || entries.insert(name.to_owned(), directory).is_some()
                    {
                        return Err(INCOMPLETE.into());
                    }
                }
                ok = false;
                directory = false;
            }
            _ => {}
        }
        Ok(())
    })?;
    if !saw_parent {
        return Err(INCOMPLETE.into());
    }
    Ok(entries)
}
