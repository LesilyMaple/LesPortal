//! S3 path-style endpoint. Object paths consist only of trusted ASCII
//! segments. Sign the exact path, sorted query and payload sent on the wire.
use super::{
    Credentials, INCOMPLETE, INVALID, MAX_PAGE, Outcome, Provider, ROOT, endpoint,
    http::{Http, Reply},
    is_id, record, xml,
};
use hyper::{Request, header};
use ring::hmac;
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fmt::Write};
use time::OffsetDateTime;
use url::{Position, Url};

pub(super) struct S3 {
    bucket_url: Url,
    region: String,
}

fn query_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn sign(key: &[u8], value: &[u8]) -> hmac::Tag {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), value)
}

impl S3 {
    pub fn new(c: &Credentials) -> Outcome<Self> {
        let address = endpoint(&c.endpoint)?;
        let r2 = c.provider == Provider::R2;
        if r2 {
            let id = address
                .domain()
                .and_then(|host| host.strip_suffix(".r2.cloudflarestorage.com"))
                .ok_or(INVALID)?;
            let id = id
                .strip_suffix(".eu")
                .or_else(|| id.strip_suffix(".fedramp"))
                .unwrap_or(id);
            if !is_id(id) || address.port().is_some() {
                return Err(INVALID.into());
            }
        }
        let region = if r2 {
            "auto".to_owned()
        } else {
            c.region.clone()
        };
        let slug = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        };
        if address.path() != "/"
            || !slug(&region)
            || region.len() > 64
            || !(3..=63).contains(&c.bucket.len())
            || !c.bucket.split('.').all(slug)
            || c.account.is_empty()
            || !c.account.bytes().all(|b| b.is_ascii_alphanumeric())
            || c.secret.is_empty()
            || c.secret.chars().any(char::is_whitespace)
        {
            return Err(INVALID.into());
        }
        let bucket_url = address
            .join(&format!("{}/", c.bucket))
            .map_err(|_| INVALID)?;
        Ok(Self { bucket_url, region })
    }

    fn send(
        &self,
        http: &Http,
        credentials: &Credentials,
        address: &Url,
        data: Option<&[u8]>,
        limit: usize,
    ) -> Outcome<Reply> {
        let method = if data.is_some() { "PUT" } else { "GET" };
        let now = OffsetDateTime::now_utc();
        let day = format!("{:04}{:02}{:02}", now.year(), now.month() as u8, now.day());
        let timestamp = format!(
            "{day}T{:02}{:02}{:02}Z",
            now.hour(),
            now.minute(),
            now.second()
        );
        let payload = data.unwrap_or_default();
        let digest = format!("{:x}", Sha256::digest(payload));
        let host = &address[Position::BeforeHost..Position::AfterPort];
        let path = address.path();
        let query = address.query().unwrap_or_default();
        let (condition, signed) = if data.is_some() {
            (
                "if-none-match:*\n",
                "host;if-none-match;x-amz-content-sha256;x-amz-date",
            )
        } else {
            ("", "host;x-amz-content-sha256;x-amz-date")
        };
        let canonical = format!(
            "{method}\n{path}\n{query}\nhost:{host}\n{condition}x-amz-content-sha256:{digest}\nx-amz-date:{timestamp}\n\n{signed}\n{digest}"
        );
        let scope = format!("{day}/{}/s3/aws4_request", self.region);
        let message = format!(
            "AWS4-HMAC-SHA256\n{timestamp}\n{scope}\n{:x}",
            Sha256::digest(canonical.as_bytes())
        );
        let date_key = sign(
            format!("AWS4{}", credentials.secret).as_bytes(),
            day.as_bytes(),
        );
        let region_key = sign(date_key.as_ref(), self.region.as_bytes());
        let service_key = sign(region_key.as_ref(), b"s3");
        let signing_key = sign(service_key.as_ref(), b"aws4_request");
        let mut signature = String::with_capacity(64);
        for b in sign(signing_key.as_ref(), message.as_bytes()).as_ref() {
            let _ = write!(signature, "{b:02x}");
        }
        let auth = format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={signature}",
            credentials.account
        );
        let mut builder = Request::builder()
            .method(method)
            .header(header::AUTHORIZATION, auth)
            .header("x-amz-date", timestamp)
            .header("x-amz-content-sha256", digest);
        if data.is_some() {
            builder = builder.header(header::IF_NONE_MATCH, "*");
        }
        http.send(address, builder, payload, limit)
    }

    pub fn list(&self, http: &Http, c: &Credentials) -> Outcome<Vec<String>> {
        let mut files = BTreeSet::new();
        let mut tokens = BTreeSet::new();
        let mut continuation = String::new();
        let prefix = format!("{ROOT}commits/");
        for _ in 0..512 {
            let mut address = self.bucket_url.clone();
            let query = format!(
                "{continuation}list-type=2&max-keys=512&prefix={}",
                query_value(&prefix)
            );
            address.set_query(Some(&query));
            let reply = self.send(http, c, &address, None, MAX_PAGE)?;
            if reply.status != 200 {
                return Err(reply.error());
            }
            let mut more = None;
            let mut token = None;
            let mut key_count = None;
            let mut entries = 0;
            let mut keys = 0;
            xml::read(&reply.bytes, "ListBucketResult", |path, value| {
                match path {
                    "ListBucketResult/Contents" => entries += 1,
                    "ListBucketResult/Contents/Key" => {
                        keys += 1;
                        let id = value.strip_prefix(&prefix).ok_or(INCOMPLETE)?;
                        if is_id(id) {
                            record(&mut files, id)?;
                        } else if id.contains('/') {
                            return Err(INCOMPLETE.into());
                        }
                    }
                    "ListBucketResult/Prefix" if value != prefix => return Err(INCOMPLETE.into()),
                    "ListBucketResult/KeyCount" => {
                        key_count = Some(value.parse::<usize>().map_err(|_| INCOMPLETE)?);
                    }
                    "ListBucketResult/IsTruncated" => {
                        if more
                            .replace(value.parse::<bool>().map_err(|_| INCOMPLETE)?)
                            .is_some()
                        {
                            return Err(INCOMPLETE.into());
                        }
                    }
                    "ListBucketResult/NextContinuationToken" => {
                        if token.replace(value.to_owned()).is_some() {
                            return Err(INCOMPLETE.into());
                        }
                    }
                    _ => {}
                }
                Ok(())
            })?;
            if keys != entries || keys > 512 || key_count.is_some_and(|n| n != keys) {
                return Err(INCOMPLETE.into());
            }
            if !more.ok_or(INCOMPLETE)? {
                return Ok(files.into_iter().collect());
            }
            let token = token.filter(|s| !s.is_empty()).ok_or(INCOMPLETE)?;
            continuation = format!("continuation-token={}&", query_value(&token));
            if !tokens.insert(token) {
                return Err(INCOMPLETE.into());
            }
        }
        Err(INCOMPLETE.into())
    }

    fn object_url(&self, key: &str) -> Outcome<Url> {
        self.bucket_url
            .join(&format!("{ROOT}{key}"))
            .map_err(|_| INVALID.into())
    }

    pub fn get(
        &self,
        http: &Http,
        c: &Credentials,
        key: &str,
        limit: usize,
    ) -> Outcome<Option<Vec<u8>>> {
        let reply = self.send(http, c, &self.object_url(key)?, None, limit)?;
        if key == "vault.json" && reply.status == 404 {
            // Missing buckets and missing keys both produce HTTP 404. Only
            // an accessible, empty prefix can be used for a fresh vault.
            if !self.list(http, c)?.is_empty() {
                return Err(INCOMPLETE.into());
            }
        }
        reply.object()
    }

    pub fn put(&self, http: &Http, c: &Credentials, key: &str, bytes: &[u8]) -> Outcome<()> {
        let reply = self.send(http, c, &self.object_url(key)?, Some(bytes), MAX_PAGE)?;
        match reply.status {
            200 | 201 | 204 | 412 => Ok(()), // Store compares the actual bytes
            _ => Err(reply.error()),
        }
    }
}
