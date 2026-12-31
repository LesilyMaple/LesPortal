use super::{
    AUTH, CHANGED, Credentials, Http, INCOMPLETE, INVALID, MAX_PAGE, Outcome, Provider, ROOT,
    http::Reply, record,
};
use hyper::{Request, header, http::request::Builder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    thread,
    time::{Duration, Instant},
};
use time::OffsetDateTime;
use url::{Url, form_urlencoded};

const LOGIN: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0";
const GRAPH: &str = "https://graph.microsoft.com/v1.0";
const SCOPE: &str = "https://graph.microsoft.com/Files.ReadWrite.AppFolder offline_access";
const TOKEN_LIMIT: usize = 128 * 1024;

#[derive(Deserialize, Serialize)]
struct Tokens {
    access_token: String,
    refresh_token: String,
    expires_at: i64,
    root_id: String,
}

fn client(value: &str) -> Outcome<String> {
    uuid::Uuid::parse_str(value.trim())
        .map(|id| id.to_string())
        .map_err(|_| "[auth]请填写 Microsoft 桌面应用的客户端 ID。".to_string())
}

fn login(http: &Http, endpoint: &str, fields: &[(&str, &str)]) -> Outcome<Reply> {
    let form = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields.iter().copied())
        .finish();
    let url = Url::parse(&format!("{LOGIN}/{endpoint}")).map_err(|_| INVALID)?;
    http.send(
        &url,
        Request::builder()
            .method("POST")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded"),
        form.as_bytes(),
        TOKEN_LIMIT,
    )
}

fn token_set(reply: Reply, previous: Option<&Tokens>) -> Outcome<Tokens> {
    if reply.status == 400 {
        return Err(AUTH.into());
    }
    if reply.status != 200 {
        return Err(reply.error());
    }
    let value: Value = serde_json::from_slice(&reply.bytes).map_err(|_| AUTH)?;
    let access = value["access_token"]
        .as_str()
        .filter(|v| !v.is_empty())
        .ok_or(AUTH)?;
    let refresh = value["refresh_token"]
        .as_str()
        .or_else(|| previous.map(|t| t.refresh_token.as_str()))
        .filter(|v| !v.is_empty())
        .ok_or(AUTH)?;
    let expires = value["expires_in"]
        .as_i64()
        .filter(|v| *v > 0)
        .ok_or(AUTH)?;
    Ok(Tokens {
        access_token: access.into(),
        refresh_token: refresh.into(),
        expires_at: OffsetDateTime::now_utc().unix_timestamp() + expires.min(86_400),
        root_id: previous.map(|t| t.root_id.clone()).unwrap_or_default(),
    })
}

/// Public desktop client. Only the temporary user code is shown to the user.
/// Device and refresh tokens are never passed to the UI.
pub(crate) fn authorize(
    client_id: &str,
    live: impl Fn() -> bool + Send + 'static,
    show: impl FnOnce(String),
) -> Outcome<Credentials> {
    let account = client(client_id)?;
    let mut http = Http::new()?;
    http.guard = Some(Box::new(live));
    let reply = login(
        &http,
        "devicecode",
        &[("client_id", &account), ("scope", SCOPE)],
    )?;
    if reply.status == 400 {
        return Err("[auth]请检查 Microsoft 客户端 ID、个人账户支持和公共客户端授权设置。".into());
    }
    if reply.status != 200 {
        return Err(reply.error());
    }
    let value: Value = serde_json::from_slice(&reply.bytes).map_err(|_| AUTH)?;
    let code = value["user_code"]
        .as_str()
        .filter(|code| {
            (4..=24).contains(&code.len())
                && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        .ok_or(AUTH)?;
    let device = value["device_code"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(AUTH)?;
    let deadline =
        Instant::now() + Duration::from_secs(value["expires_in"].as_u64().ok_or(AUTH)?.min(900));
    let mut seconds = value["interval"].as_u64().unwrap_or(5).clamp(5, 900);
    show(format!(
        "请打开 https://microsoft.com/devicelogin 输入 {code}。首次授权后，个人 OneDrive 将创建应用文件夹。请勿分享验证码。"
    ));
    loop {
        let delay = Duration::from_secs(seconds);
        if deadline.saturating_duration_since(Instant::now()) <= delay {
            return Err("[auth]OneDrive 验证码已过期，请重新授权。".into());
        }
        thread::sleep(delay);
        let reply = login(
            &http,
            "token",
            &[
                ("client_id", &account),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", device),
            ],
        )?;
        if reply.status == 400 {
            let error: Value = serde_json::from_slice(&reply.bytes).map_err(|_| AUTH)?;
            match error["error"].as_str() {
                Some("authorization_pending") => continue,
                Some("slow_down") => {
                    seconds += 5;
                    continue;
                }
                _ => return Err("[auth]OneDrive 授权被取消或已过期。".into()),
            }
        }
        let mut tokens = token_set(reply, None)?;
        // The first GET of this special folder may provision it. Do this
        // during explicit consent, never as a side effect of a sync preview.
        let root = http.send(
            &graph_url("special/approot")?,
            Request::builder().header(
                header::AUTHORIZATION,
                format!("Bearer {}", tokens.access_token),
            ),
            &[],
            MAX_PAGE,
        )?;
        if root.status != 200 {
            return Err(root.error());
        }
        let item: Value = serde_json::from_slice(&root.bytes).map_err(|_| INCOMPLETE)?;
        tokens.root_id = folder_id(&item)?.to_owned();
        return Ok(Credentials {
            provider: Provider::OneDrive,
            account,
            secret: serde_json::to_string(&tokens).map_err(|_| AUTH)?,
            ..Credentials::default()
        });
    }
}

pub(super) struct Graph {
    tokens: Tokens,
    // Only IDs of folders reached from the authenticated app root are cached.
    folders: BTreeMap<String, String>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 512
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'!' | b'-' | b'_'))
}

fn folder_id(item: &Value) -> Outcome<&str> {
    if !item["folder"].is_object() || !item["remoteItem"].is_null() || !item["deleted"].is_null() {
        return Err(INCOMPLETE.into());
    }
    item["id"]
        .as_str()
        .filter(|id| valid_id(id))
        .ok_or_else(|| INCOMPLETE.to_owned())
}

fn graph_url(relative: &str) -> Outcome<Url> {
    Url::parse(&format!("{GRAPH}/me/drive/{relative}")).map_err(|_| INVALID.into())
}

fn download_url(reply: &Reply) -> Outcome<Url> {
    let url = reply
        .headers
        .get(header::LOCATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| Url::parse(s).ok())
        .ok_or(INVALID)?;
    let host = url.domain().ok_or(INVALID)?;
    if url.scheme() != "https"
        || url.port().is_some()
        || ![
            ".1drv.com",
            ".sharepoint.com",
            ".files.live.com",
            ".onedrive.live.com",
            ".storage.live.com",
        ]
        .iter()
        .any(|suffix| host.ends_with(suffix))
    {
        return Err("[pause]OneDrive 下载地址无法核实。".into());
    }
    Ok(url)
}

impl Graph {
    pub fn new(c: &Credentials) -> Outcome<Self> {
        client(&c.account)?;
        let tokens: Tokens = serde_json::from_str(&c.secret).map_err(|_| AUTH)?;
        if tokens.access_token.is_empty()
            || tokens.refresh_token.is_empty()
            || !valid_id(&tokens.root_id)
        {
            return Err(AUTH.into());
        }
        Ok(Self {
            folders: BTreeMap::from([(String::new(), tokens.root_id.clone())]),
            tokens,
        })
    }

    fn send(
        &mut self,
        http: &Http,
        c: &mut Credentials,
        url: &Url,
        builder: Builder,
        body: &[u8],
        limit: usize,
    ) -> Outcome<Reply> {
        if url.scheme() != "https"
            || url.domain() != Some("graph.microsoft.com")
            || url.port().is_some()
            || !url.path().starts_with("/v1.0/me/drive/")
        {
            return Err(INVALID.into());
        }
        if self.tokens.expires_at <= OffsetDateTime::now_utc().unix_timestamp() + 120 {
            let refresh = &self.tokens.refresh_token;
            let reply = login(
                http,
                "token",
                &[
                    ("client_id", &c.account),
                    ("grant_type", "refresh_token"),
                    ("scope", SCOPE),
                    ("refresh_token", refresh),
                ],
            )?;
            self.tokens = token_set(reply, Some(&self.tokens))?;
            c.secret = serde_json::to_string(&self.tokens).map_err(|_| AUTH)?;
        }
        http.send(
            url,
            builder.header(
                header::AUTHORIZATION,
                format!("Bearer {}", self.tokens.access_token),
            ),
            body,
            limit,
        )
    }

    fn folder(
        &mut self,
        http: &Http,
        c: &mut Credentials,
        path: &str,
        create: bool,
    ) -> Outcome<Option<String>> {
        let mut current = String::new();
        for name in path.split('/') {
            let at_root = current.is_empty();
            let parent = &self.folders[&current];
            let lookup = graph_url(&format!("items/{parent}:/{name}"))?;
            let children = graph_url(&format!("items/{parent}/children"))?;
            current.push_str(name);
            current.push('/');
            if self.folders.contains_key(&current) {
                continue;
            }
            let mut reply = self.send(http, c, &lookup, Request::builder(), &[], MAX_PAGE)?;
            if reply.status == 404 {
                if at_root {
                    let root = graph_url(&format!("items/{}", self.tokens.root_id))?;
                    let check = self.send(http, c, &root, Request::builder(), &[], MAX_PAGE)?;
                    match check.status {
                        200 => {}
                        404 => return Err("[auth]OneDrive 应用文件夹已被移除，请重新授权。".into()),
                        _ => return Err(check.error()),
                    }
                }
                if !create {
                    return Ok(None);
                }
                let payload = json!({"name": name, "folder": {}, "@microsoft.graph.conflictBehavior": "fail"});
                reply = self.send(
                    http,
                    c,
                    &children,
                    Request::builder()
                        .method("POST")
                        .header(header::CONTENT_TYPE, "application/json"),
                    payload.to_string().as_bytes(),
                    MAX_PAGE,
                )?;
                if reply.status == 409 {
                    reply = self.send(http, c, &lookup, Request::builder(), &[], MAX_PAGE)?;
                }
            }
            if !matches!(reply.status, 200 | 201) {
                return Err(reply.error());
            }
            let item: Value = serde_json::from_slice(&reply.bytes).map_err(|_| INCOMPLETE)?;
            if item["name"].as_str() != Some(name) {
                return Err(CHANGED.into());
            }
            self.folders
                .insert(current.clone(), folder_id(&item)?.to_owned());
        }
        Ok(Some(self.folders[&current].clone()))
    }

    pub fn list(&mut self, http: &Http, c: &mut Credentials) -> Outcome<Vec<String>> {
        let Some(id) = self.folder(http, c, &format!("{ROOT}commits"), false)? else {
            return Ok(Vec::new());
        };
        let mut url = graph_url(&format!(
            "items/{id}/children?$select=name,file,remoteItem,deleted&$top=200"
        ))?;
        let path = url.path().to_owned();
        let mut ids = BTreeSet::new();
        let mut pages = BTreeSet::new();
        while pages.len() < 1024 && pages.insert(url.clone()) {
            let reply = self.send(http, c, &url, Request::builder(), &[], MAX_PAGE)?;
            if reply.status != 200 {
                return Err(reply.error());
            }
            let data: Value = serde_json::from_slice(&reply.bytes).map_err(|_| INCOMPLETE)?;
            for item in data["value"].as_array().ok_or(INCOMPLETE)? {
                if !item["file"].is_object()
                    || !item["remoteItem"].is_null()
                    || !item["deleted"].is_null()
                {
                    return Err(INCOMPLETE.into());
                }
                record(&mut ids, item["name"].as_str().ok_or(INCOMPLETE)?)?;
            }
            let Some(next) = data.get("@odata.nextLink") else {
                return Ok(ids.into_iter().collect());
            };
            url = Url::parse(next.as_str().ok_or(INCOMPLETE)?).map_err(|_| INCOMPLETE)?;
            if url.path().replace("%21", "!") != path || url.query().is_none() {
                return Err(INCOMPLETE.into());
            }
        }
        Err(INCOMPLETE.into())
    }

    pub fn get(
        &mut self,
        http: &Http,
        c: &mut Credentials,
        key: &str,
        limit: usize,
    ) -> Outcome<Option<Vec<u8>>> {
        let full = format!("{ROOT}{key}");
        let (directory, name) = full.rsplit_once('/').ok_or(INVALID)?;
        let Some(id) = self.folder(http, c, directory, false)? else {
            return Ok(None);
        };
        let url = graph_url(&format!("items/{id}:/{name}:/content"))?;
        let reply = self.send(http, c, &url, Request::builder(), &[], limit)?;
        if reply.status != 302 {
            return reply.object();
        }
        // The short-lived download address is already authorized. No bearer
        // header is ever forwarded, not even if the download redirects again.
        let download = http.send(&download_url(&reply)?, Request::builder(), &[], limit)?;
        if download.status != 200 {
            return Err(download.error());
        }
        Ok(Some(download.bytes))
    }

    pub fn put(
        &mut self,
        http: &Http,
        c: &mut Credentials,
        key: &str,
        bytes: &[u8],
    ) -> Outcome<()> {
        let full = format!("{ROOT}{key}");
        let (directory, name) = full.rsplit_once('/').ok_or(INVALID)?;
        let id = self.folder(http, c, directory, true)?.ok_or(INCOMPLETE)?;
        let url = graph_url(&format!(
            "items/{id}:/{name}:/content?@microsoft.graph.conflictBehavior=fail"
        ))?;
        let reply = self.send(
            http,
            c,
            &url,
            Request::builder()
                .method("PUT")
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .header(header::IF_NONE_MATCH, "*"),
            bytes,
            MAX_PAGE,
        )?;
        match reply.status {
            201 => {
                let item: Value = serde_json::from_slice(&reply.bytes).map_err(|_| CHANGED)?;
                if item["name"].as_str() != Some(name) || !item["file"].is_object() {
                    return Err(CHANGED.into());
                }
                Ok(())
            }
            409 | 412 => Ok(()), // Store checks bytes, even on a collision.
            200 => Err(CHANGED.into()),
            _ => Err(reply.error()),
        }
    }
}
