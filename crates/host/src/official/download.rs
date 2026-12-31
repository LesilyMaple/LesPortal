//! Public GitHub downloads. No credentials, cookies or machine identifiers.
use http_body_util::{BodyExt, Empty};
use hyper::{Request, body::Bytes, client::conn::http1, header};
use hyper_rustls::HttpsConnectorBuilder;
use std::{io, time::Duration};
use tokio::time::timeout;
use tower_service::Service;
use url::Url;

// A new feed may not have its first release yet. Other failures remain errors.
pub(crate) fn get_optional(url: &str, limit: u64) -> Result<Option<Vec<u8>>, String> {
    let mut bytes = Vec::new();
    match read(url, Target::OptionalFile, limit, &mut bytes)? {
        Outcome::Missing => Ok(None),
        _ => Ok(Some(bytes)),
    }
}

pub(super) fn release_page(repository: &str, page: u32) -> Result<(Vec<u8>, bool), String> {
    let url =
        format!("https://api.github.com/repos/{repository}/releases?per_page=100&page={page}");
    let mut bytes = Vec::new();
    let outcome = read(&url, Target::Release, super::INDEX_LIMIT, &mut bytes)?;
    Ok((bytes, matches!(outcome, Outcome::NextPage)))
}

pub(super) fn range(url: &str, start: u64, end: u64, total: u64) -> Result<Vec<u8>, String> {
    if start > end || end >= total || end - start >= 8 * 1024 * 1024 {
        return Err("插件包的读取范围无效或过大。".into());
    }
    let length = end - start + 1;
    let mut bytes = Vec::new();
    read(url, Target::Range { start, end, total }, length, &mut bytes)?;
    if bytes.len() as u64 != length {
        return Err("插件包分段内容不完整，请重新检查更新。".into());
    }
    Ok(bytes)
}

#[derive(Clone, Copy, PartialEq)]
enum Target {
    File,
    OptionalFile,
    Release,
    Range { start: u64, end: u64, total: u64 },
}

enum Outcome {
    Complete,
    Missing,
    NextPage,
}

fn read(url: &str, target: Target, limit: u64, bytes: &mut Vec<u8>) -> Result<Outcome, String> {
    transfer(url, target, &mut |data| {
        if (bytes.len() + data.len()) as u64 > limit {
            return Err(io::Error::other("更新信息过大"));
        }
        bytes.extend_from_slice(data);
        Ok(())
    })
}

pub(crate) fn stream(
    url: &str,
    consume: &mut impl FnMut(&[u8]) -> io::Result<()>,
) -> Result<(), String> {
    transfer(url, Target::File, consume).map(|_| ())
}

fn transfer(
    url: &str,
    target: Target,
    consume: &mut impl FnMut(&[u8]) -> io::Result<()>,
) -> Result<Outcome, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        timeout(Duration::from_secs(300), fetch(url, target, consume))
            .await
            .map_err(|_| "下载超时，请检查网络后重试。")?
    })
}

const TIMEOUT: Duration = Duration::from_secs(30);
const OFFLINE: &str = "无法连接 GitHub，请检查网络或使用离线插件。";

async fn fetch(
    url: &str,
    target: Target,
    consume: &mut impl FnMut(&[u8]) -> io::Result<()>,
) -> Result<Outcome, String> {
    let mut address = Url::parse(url).map_err(|_| "插件地址无效")?;
    let mut https = HttpsConnectorBuilder::new()
        .with_native_roots()
        .map_err(|_| "无法加载系统证书，请检查系统配置。")?
        .https_only()
        .enable_http1()
        .build();
    for _ in 0..5 {
        let host = address.host_str().ok_or("缺少下载主机")?;
        let allowed = match target {
            Target::Release => host == "api.github.com",
            Target::File | Target::OptionalFile | Target::Range { .. } => matches!(
                host,
                "github.com"
                    | "raw.githubusercontent.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            ),
        };
        if !allowed
            || address.scheme() != "https"
            || address.port().is_some()
            || !address.username().is_empty()
            || address.password().is_some()
        {
            return Err("下载地址不属于允许的 GitHub 发布源。".into());
        }
        let mut response = timeout(TIMEOUT, async {
            let uri: hyper::Uri = address.as_str().parse().map_err(|_| OFFLINE)?;
            let socket = https.call(uri).await.map_err(|_| OFFLINE)?;
            let (mut sender, connection) = http1::handshake(socket).await.map_err(|_| OFFLINE)?;
            tokio::spawn(connection);
            let mut request = Request::get(&address[url::Position::BeforePath..])
                .header(header::HOST, host)
                .header(
                    header::USER_AGENT,
                    concat!("LesPortal/", env!("CARGO_PKG_VERSION")),
                );
            if target == Target::Release {
                request = request
                    .header(header::ACCEPT, "application/vnd.github+json")
                    .header("X-GitHub-Api-Version", "2026-03-10");
            } else if let Target::Range { start, end, .. } = target {
                request = request
                    .header(header::ACCEPT_ENCODING, "identity")
                    .header(header::RANGE, format!("bytes={start}-{end}"));
            }
            let request = request.body(Empty::<Bytes>::new()).map_err(|_| OFFLINE)?;
            sender.send_request(request).await.map_err(|_| OFFLINE)
        })
        .await
        .map_err(|_| OFFLINE)??;
        if response.status().is_redirection() {
            // A transferred or renamed repository needs a new explicit source.
            if target == Target::Release {
                return Err("GitHub 仓库地址已变更，请核对插件更新源。".into());
            }
            let location = response
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("下载重定向无效。")?;
            address = address.join(location).map_err(|_| "下载重定向无效。")?;
            continue;
        }
        if let Target::Range { start, end, total } = target {
            if response.status() == hyper::StatusCode::OK {
                return Err("下载服务未支持分段读取，请手动导入插件包。".into());
            }
            let expected = format!("bytes {start}-{end}/{total}");
            if response.status() != hyper::StatusCode::PARTIAL_CONTENT
                || response
                    .headers()
                    .get(header::CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    != Some(expected.as_str())
            {
                return Err("插件包分段响应与请求不符，请重新检查更新。".into());
            }
        } else if response.status() != hyper::StatusCode::OK {
            if target == Target::OptionalFile && response.status() == hyper::StatusCode::NOT_FOUND {
                return Ok(Outcome::Missing);
            }
            if target == Target::Release && response.status() == hyper::StatusCode::NOT_FOUND {
                return Err("未找到公开仓库，请核对插件更新源。".into());
            }
            return Err(format!(
                "GitHub 返回 HTTP {}，请稍后重试或使用离线插件。",
                response.status().as_u16()
            ));
        }
        while let Some(frame) = timeout(TIMEOUT, response.body_mut().frame())
            .await
            .map_err(|_| OFFLINE)?
        {
            if let Ok(data) = frame.map_err(|_| OFFLINE)?.into_data() {
                consume(&data).map_err(|e| format!("保存下载内容失败：{e}"))?;
            }
        }
        // Only the relation is used. Build the next URL from the same repository.
        let more = target == Target::Release
            && response
                .headers()
                .get_all(header::LINK)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .any(|link| link.contains("rel=\"next\""));
        return Ok(if more {
            Outcome::NextPage
        } else {
            Outcome::Complete
        });
    }
    Err("下载重定向次数过多。".into())
}
