//! Public GitHub Releases. A repository is fetched once per check, then each
//! installed plugin selects its own versions, irrespective of release order.
use lesportal_protocol::package::{MAX_EXECUTABLE_BYTES, MAX_TOTAL_RESOURCE_BYTES};
use semver::Version;
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Release {
    pub repository: String,
    pub version: String,
    pub size: u64,
    pub sha256: String,
    tag: String,
    filename: String,
}

pub(crate) struct Releases {
    repository: String,
    published: Vec<Published>,
}

#[derive(Deserialize)]
struct Published {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

fn tag_version(tag: &str) -> Option<Version> {
    Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()
}

/// The caller supplies owner/repo from lesportal_protocol::github_repository.
pub(crate) fn releases(repository: &str) -> Result<Releases, String> {
    let mut published = Vec::new();
    let mut total_bytes = 0;
    for page in 1.. {
        let (bytes, more) = super::download::release_page(repository, page)?;
        // Bound the retained metadata across pages. A partial catalog cannot
        // establish the highest compatible version.
        total_bytes += bytes.len();
        if total_bytes > 32 * 1024 * 1024 {
            return Err("仓库的发布记录过大，无法完整检查，请手动导入插件包。".into());
        }
        let rows: Vec<Published> =
            serde_json::from_slice(&bytes).map_err(|_| "无法读取 GitHub 发布信息。")?;
        for mut row in rows {
            if row.draft
                || row.prerelease
                || !super::valid_part(&row.tag_name)
                || tag_version(&row.tag_name)
                    .is_some_and(|v| !v.pre.is_empty() || !v.build.is_empty())
            {
                continue;
            }
            row.assets.retain(|a| {
                let name = a.name.to_ascii_lowercase();
                a.state == "uploaded"
                    && name.ends_with(".zip")
                    && !name.starts_with("lesportal-host-update-")
                    && !name.starts_with("lesportal-standalone-")
                    && !name.starts_with("lesportal-plugin-sdk-")
                    && !name.starts_with("lesportal-portable-")
            });
            if !row.assets.is_empty() {
                published.push(row);
            }
        }
        if !more {
            break;
        }
    }
    Ok(Releases {
        repository: repository.to_owned(),
        published,
    })
}

impl Releases {
    pub fn candidates(&self, plugin_id: &str, current: &str) -> Result<Vec<Vec<Release>>, String> {
        let current = Version::parse(current).map_err(|_| "无法识别已安装插件的版本。")?;
        let short = plugin_id.rsplit('.').next().unwrap_or(plugin_id);
        let package = format!("lesportal-{short}");
        let mut versions = BTreeMap::<Version, Vec<Release>>::new();
        for row in &self.published {
            // Each plugins-<batch> tag can carry independently versioned ZIPs.
            // A plain v1.2.3 tag can also supply the version of a single unversioned ZIP.
            let single = tag_version(&row.tag_name).filter(|_| row.assets.len() == 1);
            for asset in &row.assets {
                let Some(version) = asset.version([plugin_id, short, &package], single.as_ref())
                else {
                    continue;
                };
                if !version.pre.is_empty()
                    || !version.build.is_empty()
                    || !version.cmp_precedence(&current).is_gt()
                {
                    continue;
                }
                if !super::valid_part(&asset.name)
                    || asset.size == 0
                    || asset.size
                        > MAX_EXECUTABLE_BYTES + MAX_TOTAL_RESOURCE_BYTES + 8 * 1024 * 1024
                {
                    return Err("GitHub 插件包的文件名或大小无效，请核对发布附件。".into());
                }
                let sha256 = asset
                    .digest
                    .as_deref()
                    .and_then(|s| s.strip_prefix("sha256:"))
                    .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .ok_or("GitHub 未提供有效的 SHA-256，请联系作者重新上传 ZIP 或手动导入。")?;
                // A short or unversioned name can match multiple plugins.
                // Compare conflicting packages only after checking their IDs.
                let packages = versions.entry(version.clone()).or_default();
                if packages.iter().any(|previous| {
                    previous.size == asset.size && previous.sha256.eq_ignore_ascii_case(sha256)
                }) {
                    continue;
                }
                let release = Release {
                    repository: self.repository.clone(),
                    version: version.to_string(),
                    size: asset.size,
                    sha256: sha256.to_ascii_lowercase(),
                    tag: row.tag_name.clone(),
                    filename: asset.name.clone(),
                };
                packages.push(release);
            }
        }
        Ok(versions.into_values().rev().collect())
    }
}

impl Asset {
    fn version(&self, ids: [&str; 3], single: Option<&Version>) -> Option<Version> {
        let name = self.name.to_ascii_lowercase();
        let stem = name.strip_suffix(".zip")?;
        let stem = stem.strip_suffix("-win-x64").unwrap_or(stem);
        if let Some((id, number)) = stem.rsplit_once('-')
            && let Ok(version) = Version::parse(number)
        {
            return ids.contains(&id).then_some(version);
        }
        // A versioned ZIP for another ID or a prerelease must never be
        // mistaken for the legacy, unversioned single-attachment format.
        let version = single?;
        if stem
            .match_indices('-')
            .any(|(i, _)| tag_version(&stem[i + 1..]).is_some())
        {
            return None;
        }
        Some(version.clone())
    }
}

impl Release {
    pub fn names_plugin(&self, id: &str) -> bool {
        let name = self.filename.to_ascii_lowercase();
        name == format!("{id}-{}.zip", self.version)
            || name == format!("{id}-{}-win-x64.zip", self.version)
    }

    fn url(&self) -> String {
        // Build the URL from the bound repository and validated segments.
        format!(
            "https://github.com/{}/releases/download/{}/{}",
            self.repository, self.tag, self.filename
        )
    }

    pub fn read_range(&self, start: u64, end: u64) -> Result<Vec<u8>, String> {
        super::download::range(&self.url(), start, end, self.size)
    }

    pub fn download(&self, destination: &Path) -> Result<(), String> {
        super::verified_package(
            destination,
            self.size,
            &self.sha256,
            super::PackageSource::Github(&self.url()),
        )
    }
}
