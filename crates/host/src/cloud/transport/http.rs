use super::{AUTH, CHANGED, INVALID, Outcome};
use http_body_util::{BodyExt, Full};
use hyper::{Request, Uri, body::Bytes, client::conn::http1, header, http::request::Builder};
use hyper_rustls::HttpsConnectorBuilder;
use std::time::Duration;
use time::{Date, Month, OffsetDateTime};
use tokio::time::timeout;
use tower_service::Service;
use url::{Position, Url};

const OFFLINE: &str = "无法连接云存储，请检查网络、服务地址和系统时间。";
const TIMEOUT: &str = "云存储请求超时，请稍后重试。";
const TOO_LARGE: &str = "[pause]云存储响应超过大小限制，已停止处理。";
const WAIT: Duration = Duration::from_secs(20);

pub(super) struct Reply {
    pub status: u16,
    pub headers: header::HeaderMap,
    pub bytes: Vec<u8>,
}

impl Reply {
    pub fn error(&self) -> String {
        if matches!(self.status, 429 | 503)
            && let Some(delay) = self
                .headers
                .get(header::RETRY_AFTER)
                .and_then(|h| h.to_str().ok())
                .and_then(retry_after)
        {
            return format!("[retry={delay}]云存储暂时繁忙，稍后自动重试。");
        }
        match self.status {
            401 | 403 => AUTH.into(),
            409 | 412 => CHANGED.into(),
            429 => "[retry=60]云存储请求过于频繁，稍后自动重试。".into(),
            402 | 413 | 507 => "[pause]云存储空间不足、欠费或对象过大，请检查账户。".into(),
            300..=399 => "[pause]云存储请求发生意外跳转，请核对地址。".into(),
            400..=499 if self.status != 408 => {
                format!("[pause]云存储拒绝操作（HTTP {}）。", self.status)
            }
            _ => format!("云存储暂时无法完成请求（HTTP {}）。", self.status),
        }
    }

    pub fn object(self) -> Outcome<Option<Vec<u8>>> {
        match self.status {
            200 => Ok(Some(self.bytes)),
            404 => Ok(None),
            _ => Err(self.error()),
        }
    }
}

// Retry-After is either delay-seconds or an IMF-fixdate.
fn retry_after(value: &str) -> Option<u64> {
    if let Ok(delay) = value.parse::<u64>() {
        return Some(delay.clamp(1, 86_400));
    }
    let fields: Vec<_> = value.split_ascii_whitespace().collect();
    let [_, day, month, year, clock, "GMT"] = fields.as_slice() else {
        return None;
    };
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|m| m == month)?;
    let mut hms = clock.split(':');
    let date = Date::from_calendar_date(
        year.parse().ok()?,
        Month::try_from((month + 1) as u8).ok()?,
        day.parse().ok()?,
    )
    .ok()?;
    let when = date
        .with_hms(
            hms.next()?.parse().ok()?,
            hms.next()?.parse().ok()?,
            hms.next()?.parse().ok()?,
        )
        .ok()?
        .assume_utc();
    Some(
        (when - OffsetDateTime::now_utc())
            .whole_seconds()
            .clamp(1, 86_400) as u64,
    )
}

type Guard = Option<Box<dyn Fn() -> bool + Send>>;
type Connection = dyn Fn(Uri, Request<Full<Bytes>>, usize, &Guard) -> Outcome<Reply> + Send;

fn ensure_active(guard: &Guard) -> Outcome<()> {
    if guard.as_ref().is_some_and(|allowed| !allowed()) {
        return Err("同步范围已改变，本次操作已停止。".into());
    }
    Ok(())
}

pub(super) struct Http {
    connect: Box<Connection>,
    pub guard: Guard,
}

impl Http {
    pub fn new() -> Outcome<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| OFFLINE)?;
        // Reuse the system trust roots over a batch. Never follow a redirect
        // here, including redirects which would normally keep Authorization.
        let connector = HttpsConnectorBuilder::new()
            .with_native_roots()
            .map_err(|_| "[pause]无法加载系统证书。")?
            .https_only()
            .enable_http1()
            .build();
        let connect: Box<Connection> = Box::new(move |uri, request, limit, guard| {
            let mut https = connector.clone();
            runtime.block_on(async {
                timeout(Duration::from_secs(120), async {
                    let (mut sender, driver) = timeout(WAIT, async {
                        let socket = https.call(uri).await.map_err(|_| OFFLINE)?;
                        http1::handshake(socket).await.map_err(|_| OFFLINE)
                    })
                    .await
                    .map_err(|_| TIMEOUT)??;
                    struct Driver(tokio::task::AbortHandle);
                    impl Drop for Driver {
                        fn drop(&mut self) {
                            self.0.abort();
                        }
                    }
                    let _driver = Driver(tokio::spawn(driver).abort_handle());
                    ensure_active(guard)?;
                    let response = timeout(Duration::from_secs(60), sender.send_request(request))
                        .await
                        .map_err(|_| TIMEOUT)?
                        .map_err(|_| OFFLINE)?;
                    let (parts, mut body) = response.into_parts();
                    let mut bytes = Vec::new();
                    // Ignore error pages. Authentication endpoints use small JSON
                    // 400 responses for pending device authorizations.
                    if parts.status.is_success() || parts.status.as_u16() == 400 {
                        if parts
                            .headers
                            .get(header::CONTENT_LENGTH)
                            .and_then(|n| n.to_str().ok())
                            .and_then(|s| s.parse::<u64>().ok())
                            .is_some_and(|n| n > limit as u64)
                        {
                            return Err(TOO_LARGE.into());
                        }
                        while let Some(piece) =
                            timeout(WAIT, body.frame()).await.map_err(|_| TIMEOUT)?
                        {
                            if let Ok(data) = piece.map_err(|_| OFFLINE)?.into_data() {
                                if data.len() > limit.saturating_sub(bytes.len()) {
                                    return Err(TOO_LARGE.into());
                                }
                                bytes.extend_from_slice(&data);
                            }
                        }
                    }
                    Ok(Reply {
                        status: parts.status.as_u16(),
                        headers: parts.headers,
                        bytes,
                    })
                })
                .await
                .map_err(|_| TIMEOUT)?
            })
        });
        Ok(Self {
            connect,
            guard: None,
        })
    }

    pub fn send(
        &self,
        address: &Url,
        builder: Builder,
        body: &[u8],
        limit: usize,
    ) -> Outcome<Reply> {
        if address.scheme() != "https"
            || !address.username().is_empty()
            || address.password().is_some()
            || address.fragment().is_some()
            || address.as_str().len() > 16 * 1024
        {
            return Err(INVALID.into());
        }
        let uri: Uri = address.as_str().parse().map_err(|_| INVALID)?;
        let mut request = builder
            .uri(&address[Position::BeforePath..])
            .header(header::HOST, uri.authority().ok_or(INVALID)?.as_str())
            .header(
                header::USER_AGENT,
                concat!("LesPortal/", env!("CARGO_PKG_VERSION")),
            )
            .header(header::ACCEPT_ENCODING, "identity")
            .body(Full::new(Bytes::copy_from_slice(body)))
            .map_err(|_| INVALID)?;
        if let Some(auth) = request.headers_mut().get_mut(header::AUTHORIZATION) {
            auth.set_sensitive(true);
        }
        ensure_active(&self.guard)?;
        (self.connect)(uri, request, limit, &self.guard)
    }
}
