//! Action icons are data, never file references. Both Kit and the native wheel
//! resolve the same asset names. Images crossing process boundaries are small PNGs.
mod bitmap;
mod picker;
mod style;

use base64::{Engine, engine::general_purpose::STANDARD};
use gpui_kit::{
    AnyElement, AssetSource, Hsla, Image, ImageFormat, Pixels,
    assets::{AllAssets, IconName},
    component::Icon,
    div, img,
    prelude::*,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashSet, VecDeque},
    fmt,
    sync::{Arc, OnceLock, Weak},
};

pub use picker::{IconEvent, IconPicker};
pub use style::{
    IconAppearance, IconColors, IconPaint, IconPreset, IconRgb, IconStyle, IconSurface,
};
pub const MAX_ICON_BYTES: usize = 64 * 1024;
const RECENT: usize = 24;

#[derive(Deserialize)]
pub struct IconEntry {
    pub id: &'static str,
    pub name: &'static str,
    pub category: &'static str,
    pub keywords: &'static str,
}

/// Load the full Kit catalog for controls, even if the app only registers
/// the small default asset bundle. Keep the icon tint and size theme-aware.
pub fn kit_icon(icon: IconName) -> Icon {
    let path = icon.path();
    match AllAssets.load(&path) {
        Ok(Some(svg)) => Icon::default().data(&svg),
        _ => Icon::default().path(path),
    }
}

pub struct IconCatalog {
    entries: Vec<IconEntry>,
    index: BTreeMap<&'static str, usize>,
    categories: Vec<&'static str>,
    search: Vec<String>,
}

impl IconCatalog {
    pub fn global() -> &'static Self {
        static CATALOG: OnceLock<IconCatalog> = OnceLock::new();
        CATALOG.get_or_init(|| {
            let entries: Vec<IconEntry> =
                serde_json::from_str(include_str!("../resources/action-icons.json"))
                    .expect("built-in action icon directory");
            let mut categories = vec![];
            let mut index = BTreeMap::new();
            for (i, entry) in entries.iter().enumerate() {
                if !categories.contains(&entry.category) {
                    categories.push(entry.category);
                }
                index.insert(entry.id, i);
            }
            Self {
                search: entries
                    .iter()
                    .map(|entry| {
                        format!(
                            "{} {} {} {}",
                            entry.id, entry.name, entry.category, entry.keywords
                        )
                        .to_lowercase()
                    })
                    .collect(),
                entries,
                index,
                categories,
            }
        })
    }

    pub fn entries(&self) -> &[IconEntry] {
        &self.entries
    }
    pub fn find(&self, id: &str) -> Option<&IconEntry> {
        self.index.get(id).map(|&i| &self.entries[i])
    }
    pub fn contains(id: &str) -> bool {
        Self::global().index.contains_key(id)
    }
    pub fn svg(id: &str) -> Option<Vec<u8>> {
        if !Self::contains(id) {
            return None;
        }
        AllAssets
            .load(&format!("icons/{id}.svg"))
            .ok()
            .flatten()
            .map(|v| v.into_owned())
    }
}

#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum IconChoice {
    #[default]
    Default,
    Builtin(String),
    Png(#[serde(with = "bytes")] Arc<[u8]>),
}

impl fmt::Debug for IconChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => f.write_str("Default"),
            Self::Builtin(id) => f.debug_tuple("Builtin").field(id).finish(),
            Self::Png(data) => write!(f, "PNG({} bytes)", data.len()),
        }
    }
}

// Never expand a 1024-action import into millions of serde_json integer values.
mod bytes {
    use super::*;
    pub fn serialize<S: Serializer>(data: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(data))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<[u8]>, D::Error> {
        decode(&String::deserialize(d)?)
    }
    pub fn decode<E: Error>(s: &str) -> Result<Arc<[u8]>, E> {
        if s.len() > MAX_ICON_BYTES.div_ceil(3) * 4 {
            return Err(E::custom("图标数据过大"));
        }
        let data = STANDARD.decode(s).map_err(|_| E::custom("图标编码无效"))?;
        if data.len() > MAX_ICON_BYTES {
            return Err(E::custom("图标数据过大"));
        }
        Ok(data.into())
    }
}

mod optional {
    use super::*;
    pub fn serialize<S: Serializer>(data: &Option<Arc<[u8]>>, s: S) -> Result<S::Ok, S::Error> {
        match data {
            Some(data) => bytes::serialize(data, s),
            None => s.serialize_none(),
        }
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Arc<[u8]>>, D::Error> {
        Option::<String>::deserialize(d)?
            .as_deref()
            .map(bytes::decode)
            .transpose()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IconHistory {
    pub recent: Vec<String>,
    pub favorites: Vec<String>,
}

impl IconHistory {
    pub fn remember(&mut self, icon: &IconChoice) {
        if let IconChoice::Builtin(id) = icon
            && IconCatalog::contains(id)
        {
            self.recent.retain(|v| v != id);
            self.recent.insert(0, id.clone());
            self.recent.truncate(RECENT);
        }
    }
    pub fn normalize(&mut self) {
        for values in [&mut self.recent, &mut self.favorites] {
            let mut seen = HashSet::new();
            values.retain(|id| IconCatalog::contains(id) && seen.insert(id.clone()));
        }
        self.recent.truncate(RECENT);
    }
}

#[derive(Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScriptIcon {
    pub choice: IconChoice,
    #[serde(skip_serializing_if = "IconStyle::is_default")]
    pub style: IconStyle,
    /// A Host-side catalog hint. Never part of a manual override or run input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_icon: Option<String>,
    #[serde(with = "optional", skip_serializing_if = "Option::is_none")]
    pub automatic: Option<Arc<[u8]>>,
    #[serde(with = "optional", skip_serializing_if = "Option::is_none")]
    pub fallback: Option<Arc<[u8]>>,
}

impl fmt::Debug for ScriptIcon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScriptIcon")
            .field("choice", &self.choice)
            .field("style", &self.style)
            .field("source_icon", &self.source_icon)
            .field("automatic", &self.automatic.is_some())
            .field("fallback", &self.fallback.is_some())
            .finish()
    }
}

impl ScriptIcon {
    pub fn manual(&self) -> IconAppearance {
        IconAppearance {
            choice: if self.choice == IconChoice::Default {
                IconChoice::Default
            } else {
                self.effective()
            },
            style: self.style,
        }
    }

    pub fn appearance(&self, parent: &IconAppearance) -> IconAppearance {
        let mut result = self.manual().resolved(parent);
        if result.choice == IconChoice::Default {
            result.choice = match &self.automatic {
                Some(bytes) => IconChoice::Png(bytes.clone()),
                None => IconChoice::Builtin(
                    self.source_icon
                        .as_deref()
                        .unwrap_or("square-terminal")
                        .into(),
                ),
            };
        }
        result
    }

    pub fn apply_appearance(&mut self, selected: &IconAppearance) {
        // An unfamiliar builtin is displayed as its PNG fallback. A colour-only
        // edit must preserve the original ID for future versions and exports.
        if selected.choice != self.manual().choice {
            self.choice = selected.choice.clone();
            self.fallback = None;
        }
        self.style = selected.style;
    }

    pub fn effective(&self) -> IconChoice {
        match &self.choice {
            IconChoice::Default => self
                .automatic
                .clone()
                .map(IconChoice::Png)
                .unwrap_or_default(),
            IconChoice::Builtin(id) if !IconCatalog::contains(id) => self
                .fallback
                .clone()
                .map(IconChoice::Png)
                .unwrap_or_default(),
            icon => icon.clone(),
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        self.style.validate()?;
        match &self.choice {
            IconChoice::Builtin(id) => {
                if id.is_empty()
                    || id.len() > 128
                    || !id
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                    || (!IconCatalog::contains(id) && self.fallback.is_none())
                {
                    return Err("图标名称无效或缺少备用图片。".into());
                }
            }
            _ if self.fallback.is_some() => return Err("备用图片仅用于内置图标。".into()),
            IconChoice::Png(bytes) => IconChoice::validate_png(bytes)?,
            IconChoice::Default => {}
        }
        for data in [&self.automatic, &self.fallback].into_iter().flatten() {
            IconChoice::validate_png(data)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptIconChange {
    pub before: ScriptIcon,
    pub after: ScriptIcon,
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptIconUpdate {
    pub request_id: String,
    pub changes: BTreeMap<String, ScriptIconChange>,
    pub history: Option<IconHistory>,
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptIconSnapshot {
    #[serde(default, skip_serializing_if = "IconAppearance::is_default")]
    pub parent: IconAppearance,
    pub icons: BTreeMap<String, ScriptIcon>,
    pub history: IconHistory,
}

type Cache = VecDeque<(Weak<[u8]>, Arc<Image>)>;
thread_local! {
    static IMAGES: RefCell<Cache> = const { RefCell::new(VecDeque::new()) };
}

pub struct IconView;
impl IconView {
    pub fn render(
        icon: &IconChoice,
        size: crate::design::SizeToken,
        color: crate::design::ColorToken,
    ) -> AnyElement {
        Self::render_content(icon, size.pixels(), color.color())
    }

    fn render_content(icon: &IconChoice, size: Pixels, color: Hsla) -> AnyElement {
        let empty = || div().size(size).into_any_element();
        match icon {
            IconChoice::Default => empty(),
            IconChoice::Builtin(id) => IconCatalog::svg(id).map_or_else(empty, |svg| {
                Icon::default()
                    .data(&svg)
                    .size(size)
                    .text_color(color)
                    .into_any_element()
            }),
            IconChoice::Png(bytes) => {
                let key = Arc::downgrade(bytes);
                let image = IMAGES.with_borrow_mut(|cache| {
                    if let Some((_, image)) = cache.iter().find(|(source, _)| source.ptr_eq(&key)) {
                        return image.clone();
                    }
                    let image = Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec()));
                    if cache.len() >= 64 {
                        cache.pop_front();
                    }
                    cache.push_back((key, image.clone()));
                    image
                });
                img(image).size(size).into_any_element()
            }
        }
    }
}
