use crate::{Failure, calc, native};
use regex::Regex;
use std::{
    path::PathBuf,
    sync::{Arc, LazyLock},
};
use url::Url;

#[derive(Clone)]
pub(super) enum Plan {
    Input,
    Calculation(String),
    Share { link: Url, code: String },
    Web { link: Url, kind: &'static str },
    Path(PathBuf),
}

impl Plan {
    pub fn launch(self) -> Result<&'static str, Failure> {
        match self {
            Self::Web { link, kind } => native::open_web(&link).map(|_| kind),
            Self::Path(path) => native::reveal(&path).map(|_| "path"),
            Self::Share { link, .. } => native::open_web(&link).map(|_| "share"),
            _ => Err(Failure::new("NO_DESTINATION", "请先输入内容。")),
        }
    }
}

fn web(text: &str) -> Option<Url> {
    let link = Url::parse(text).ok()?;
    (matches!(link.scheme(), "http" | "https")
        && link.has_host()
        && link.username().is_empty()
        && link.password().is_none()
        && !text.contains(['\\', '"'])
        && !text.chars().any(char::is_whitespace))
    .then_some(link)
}

// The Host supplies one immutable engine setting per process. Keep invalid
// settings local to ordinary searches so paths and direct URLs still work.
#[derive(Clone)]
pub(super) struct Engine(Result<Arc<Template>, Failure>);

struct Template {
    prefix: String,
    suffix: String,
    origin: url::Origin,
}

fn invalid_engine() -> Failure {
    Failure::new(
        "ENGINE_INVALID",
        "请填写百度、必应、Google，或在搜索网址的路径或参数中放一个 {q}。",
    )
}

impl Engine {
    pub fn new(setting: &str) -> Self {
        Self(Self::parse(setting.trim()).map(Arc::new))
    }

    fn parse(setting: &str) -> Result<Template, Failure> {
        let template = match setting {
            "" => {
                return Err(Failure::new(
                    "ENGINE_REQUIRED",
                    "请在「插件设置 → 智能搜索」填写搜索引擎，保存后停用再启用插件。",
                ));
            }
            s if s == "百度" || s.eq_ignore_ascii_case("baidu") => {
                "https://www.baidu.com/s?wd={q}"
            }
            s if s == "必应" || s.eq_ignore_ascii_case("bing") => {
                "https://www.bing.com/search?q={q}"
            }
            s if s == "谷歌" || s.eq_ignore_ascii_case("google") => {
                "https://www.google.com/search?q={q}"
            }
            other => other,
        };
        let invalid = invalid_engine();
        let (_, rest) = template.split_once("://").ok_or(invalid)?;
        let offset = rest.find(['/', '?', '#']).ok_or(invalid)?;
        let (prefix, suffix) = template.split_once("{q}").ok_or(invalid)?;
        if offset == 0 || suffix.contains("{q}") || !rest[offset..].contains("{q}") {
            return Err(invalid);
        }
        let origin = web(template).ok_or(invalid)?.origin();
        Ok(Template {
            prefix: prefix.into(),
            suffix: suffix.into(),
            origin,
        })
    }

    fn search(&self, text: &str) -> Result<Plan, Failure> {
        let template = self.0.as_deref().map_err(|err| *err)?;
        let mut target =
            String::with_capacity(template.prefix.len() + text.len() + template.suffix.len());
        target.push_str(&template.prefix);
        for part in url::form_urlencoded::byte_serialize(text.as_bytes()) {
            // Form encoding emits a single "+" for spaces and "%2B" for literal plus signs.
            target.push_str(if part == "+" { "%20" } else { part });
        }
        target.push_str(&template.suffix);
        let link = web(&target).ok_or_else(invalid_engine)?;
        if link.origin() != template.origin {
            return Err(invalid_engine());
        }
        Ok(Plan::Web {
            link,
            kind: "search",
        })
    }
}

static SHARE_LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)https?://[^\s<>"，。；、【】（）“”‘’]+"#).unwrap());
static SHARE_CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:提取码|访问码|访问密码|密码|取件码)\s*[:：=]?\s*([a-zA-Z0-9]{3,12})(?:[^a-zA-Z0-9]|$)",
    )
    .unwrap()
});

fn share_host(host: &str) -> bool {
    matches!(
        host,
        "pan.baidu.com"
            | "yun.baidu.com"
            | "share.weiyun.com"
            | "pan.quark.cn"
            | "www.alipan.com"
            | "www.aliyundrive.com"
            | "cloud.189.cn"
            | "www.123pan.com"
            | "www.123865.com"
    ) || [
        "lanzou.com",
        "lanzoui.com",
        "lanzoux.com",
        "lanzous.com",
        "lanzouj.com",
        "lanzoub.com",
        "lanzoul.com",
        "lanzouw.com",
        "lanzouy.com",
    ]
    .iter()
    .any(|domain| {
        host == *domain
            || host
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

fn http_rest(text: &str) -> Option<&str> {
    let (scheme, rest) = text.split_once(':')?;
    (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")).then_some(rest)
}

fn linked_input(text: &str) -> Result<Option<Plan>, Failure> {
    if !text.contains("://") {
        return Ok(None);
    }
    let mut saw_link = false;
    let mut share = None;
    for m in SHARE_LINK.find_iter(text) {
        saw_link = true;
        let candidate = m.as_str().trim_end_matches([',', '.', ';', ')', ']', '\'']);
        let Some(link) = web(candidate) else {
            continue;
        };
        if link.host_str().is_some_and(share_host) {
            if share.replace(link).is_some() {
                return Err(Failure::new(
                    "SHARE_AMBIGUOUS",
                    "请一次只选择一条网盘分享。",
                ));
            }
        } else if candidate.len() == text.len() {
            // Only reuse an exact URL. A trimmed punctuation mark may be part
            // of the original non-share URL and must survive the normal route.
            return Ok(Some(Plan::Web { link, kind: "url" }));
        }
    }
    let Some(link) = share else {
        if !saw_link {
            return Ok(None);
        }
        let link = web(text).ok_or_else(|| {
            Failure::new("LINK_IN_TEXT", "文字中含有网址，请单独选中要打开的链接。")
        })?;
        // The share matcher can stop at punctuation inside an ordinary URL.
        // Reuse the complete URL only under the same explicit scheme rule.
        if http_rest(text).is_some_and(|rest| rest.starts_with("//")) {
            return Ok(Some(Plan::Web { link, kind: "url" }));
        }
        return Ok(None);
    };
    let code = link
        .query_pairs()
        .find(|(key, v)| {
            matches!(key.as_ref(), "pwd" | "password" | "passcode")
                && (3..=12).contains(&v.len())
                && v.bytes().all(|c| c.is_ascii_alphanumeric())
        })
        .map(|(_, v)| v.into_owned())
        .or_else(|| SHARE_CODE.captures(text).map(|caps| caps[1].to_owned()));
    Ok(Some(match code {
        Some(code) => Plan::Share { link, code },
        None => Plan::Web {
            link,
            kind: "share",
        },
    }))
}

static VIDEO: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?i:bv)[a-zA-Z0-9]{10}$|^(?i:av)[0-9]{1,20}$").unwrap());
static DOI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?i:doi\s*[:：]\s*)?(10\.[0-9]{4,9}/\S+)$").unwrap());
static DOMAIN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)^(?:www\.[a-z0-9.-]+\.[a-z]{2,}|",
        r"(?:[a-z0-9-]+\.)+(?:com|cn|net|org|edu|gov|io|dev|ai|me|info|app|co|cc|top|xyz|uk|jp|de|hk|tw|tv)|",
        r"localhost|(?:[0-9]{1,3}\.){3}[0-9]{1,3})(?::[0-9]+)?(?:[/?#]\S*)?$"
    )).unwrap()
});

pub(super) fn recognize(text: &str, engine: &Engine) -> Result<Plan, Failure> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(Plan::Input);
    }
    if text.len() > 32 * 1024 || text.contains('\0') {
        return Err(Failure::new("INPUT_INVALID", "请缩短文字并移除空字符。"));
    }
    let value = text
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(text);
    if matches!(
        value.as_bytes(),
        [b'a'..=b'z' | b'A'..=b'Z', b':', b'\\' | b'/', ..]
    ) {
        return Ok(Plan::Path(value.into()));
    }
    if value.starts_with('\\')
        || value.starts_with("//")
        || value
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("file:"))
    {
        return Err(Failure::new("PATH_INVALID", "请选择带盘符的本地路径。"));
    }
    if let Some(plan) = linked_input(value)? {
        return Ok(plan);
    }
    let invalid = Failure::new("URL_INVALID", "请单独选中完整的网址，去掉空格和登录信息。");
    if let Some(rest) = http_rest(value) {
        if !rest.starts_with("//") {
            return Err(invalid);
        }
        let link = web(value).ok_or(invalid)?;
        return Ok(Plan::Web { link, kind: "url" });
    }
    if DOMAIN.is_match(value) {
        let link = web(&format!("https://{value}")).ok_or(invalid)?;
        return Ok(Plan::Web { link, kind: "url" });
    }
    if value.starts_with(['b', 'B', 'a', 'A']) && VIDEO.is_match(value) {
        let prefix = if value.starts_with(['b', 'B']) {
            "BV"
        } else {
            "av"
        };
        let link = Url::parse(&format!(
            "https://www.bilibili.com/video/{prefix}{}",
            &value[2..]
        ))
        .map_err(|_| invalid)?;
        return Ok(Plan::Web {
            link,
            kind: "video",
        });
    }
    // A numeric DOI may look like division. A trailing '=' explicitly requests calculation.
    let doi = value.contains('/').then(|| DOI.captures(value)).flatten();
    if (doi.is_none() || value.ends_with(['=', '＝']))
        && let Some(result) = calc::calculate(value)
    {
        return result
            .map(Plan::Calculation)
            .map_err(|msg| Failure::new("CALC_INVALID", msg));
    }
    if let Some(caps) = doi {
        let mut link = Url::parse("https://doi.org/").unwrap();
        link.set_path(&caps[1]);
        return Ok(Plan::Web { link, kind: "doi" });
    }
    engine.search(text)
}
