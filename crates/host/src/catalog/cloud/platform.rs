use super::{Catalog, HOST, INVALID, Item, item, read_error, write_error};
use crate::{
    catalog::package_files,
    desktop::{self, Change, CloseMode, HomeOrder, KeyUse, Navigation},
};
use lesportal_ui::{Appearance, MaterialPreference, Mode};
use rusqlite::Connection;
use serde_json::json;
use std::{
    fs,
    io::{ErrorKind, Write},
};

const APPEARANCE: [(&str, &str); 4] = [
    ("mode", "主题模式"),
    ("material", "窗口材质"),
    ("gaussian_sigma_dip", "高斯模糊强度"),
    ("frosted_opacity_percent", "磨砂材质不透明度"),
];
const HOME: &str = "命令面板首页排序";
const BLUR: &str = "命令面板失焦关闭";
const CLOSE: &str = "关闭主窗口时的行为";

fn appearance(catalog: &Catalog) -> Result<Appearance, String> {
    let path = catalog.platform_dir().join("appearance.json");
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Appearance::default()),
        Err(e) => return Err(read_error(e)),
        Ok(_) => {}
    }
    let guard = package_files::file_handle(&path).map_err(read_error)?;
    if guard.metadata().map_err(read_error)?.len() > 8192 {
        return Err("外观文件过大，请核对本机设置。".into());
    }
    Appearance::read(&path).ok_or_else(|| "无法读取本机外观文件。".into())
}

fn panel_shortcut(key: &str) -> Item {
    item(
        HOST,
        "shortcuts",
        "panel",
        &format!("打开命令面板 · {key}"),
        json!(key),
    )
}

pub(super) fn collect(
    catalog: &Catalog,
    db: &Connection,
    out: &mut Vec<Item>,
) -> Result<(), String> {
    let theme = appearance(catalog)?.json();
    for (id, label) in APPEARANCE {
        out.push(item(HOST, "appearance", id, label, theme[id].clone()));
    }
    let prefs = desktop::load_preferences(db).map_err(read_error)?;
    let home = match prefs.home_order {
        HomeOrder::Favorites => "favorites",
        HomeOrder::Frequent => "frequent",
        HomeOrder::Recent => "recent",
    };
    let close = match prefs.close_mode {
        CloseMode::Tray => "tray",
        CloseMode::Exit => "exit",
        CloseMode::Minimize => "minimize",
    };
    out.push(item(HOST, "panel", "home", HOME, json!(home)));
    out.push(item(
        HOST,
        "panel",
        "blur",
        BLUR,
        json!(prefs.close_on_blur),
    ));
    out.push(item(HOST, "panel", "main_close", CLOSE, json!(close)));
    if let Ok((key, _, _)) = desktop::parse_key(&prefs.panel_key, KeyUse::Panel)
        && key == prefs.panel_key
    {
        out.push(panel_shortcut(&key));
    }
    Ok(())
}

pub(super) fn process(catalog: &Catalog, item: &Item, apply: bool) -> Result<(), String> {
    if item.category == "appearance" {
        return change_appearance(catalog, item, apply);
    }
    let mut db = catalog.connection().map_err(read_error)?;
    let bindings = catalog.bindings().map_err(read_error)?;
    let change = match (
        item.category.as_str(),
        item.id.as_str(),
        item.label.as_str(),
    ) {
        ("panel", "home", HOME) => Change::HomeOrder(match item.value.as_str() {
            Some("favorites") => HomeOrder::Favorites,
            Some("frequent") => HomeOrder::Frequent,
            Some("recent") => HomeOrder::Recent,
            _ => return Err(INVALID.into()),
        }),
        ("panel", "main_close", CLOSE) => Change::CloseMode(match item.value.as_str() {
            Some("tray") => CloseMode::Tray,
            Some("exit") => CloseMode::Exit,
            Some("minimize") => CloseMode::Minimize,
            _ => return Err(INVALID.into()),
        }),
        ("panel", "blur", BLUR) => Change::Blur(item.value.as_bool().ok_or(INVALID)?),
        ("shortcuts", "panel", _) => {
            let (key, _, _) =
                desktop::parse_key(item.value.as_str().ok_or(INVALID)?, KeyUse::Panel)?;
            if panel_shortcut(&key) != *item {
                return Err(INVALID.into());
            }
            let mut prefs = desktop::load_preferences(&db).map_err(read_error)?;
            prefs.resolve_navigation(&bindings);
            if key != prefs.panel_key
                && (bindings.iter().any(|b| b.key == key)
                    || Navigation::ALL
                        .into_iter()
                        .any(|n| prefs.nav_key(n) == key || n.default_key() == key))
            {
                return Err("面板快捷键与本机绑定冲突，请先调整。".into());
            }
            Change::PanelKey(key)
        }
        _ => return Err(INVALID.into()),
    };
    if apply {
        // Also probes Windows for actual hotkey availability at commit time.
        desktop::save_change(&mut db, change, &bindings)
            .map_err(|_| "设置未保存，请检查本机快捷键占用情况和资料库状态。")?;
    }
    Ok(())
}

fn change_appearance(catalog: &Catalog, item: &Item, apply: bool) -> Result<(), String> {
    if !APPEARANCE.contains(&(item.id.as_str(), item.label.as_str())) {
        return Err(INVALID.into());
    }
    let before = appearance(catalog)?;
    let mut next = before;
    let number = |min, max| {
        item.value
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .filter(|v| (min..=max).contains(v))
            .ok_or(INVALID)
    };
    match item.id.as_str() {
        "mode" => {
            next.mode = match item.value.as_str() {
                Some("system") => Mode::System,
                Some("light") => Mode::Light,
                Some("dark") => Mode::Dark,
                _ => return Err(INVALID.into()),
            }
        }
        "material" => {
            next.material = match item.value.as_str() {
                Some("solid") => MaterialPreference::Solid,
                Some("frosted") => MaterialPreference::Frosted,
                Some("gaussian") => MaterialPreference::Gaussian,
                _ => return Err(INVALID.into()),
            }
        }
        "gaussian_sigma_dip" => {
            next.gaussian_sigma_dip = number(
                Appearance::MIN_GAUSSIAN_SIGMA_DIP,
                Appearance::MAX_GAUSSIAN_SIGMA_DIP,
            )?
        }
        "frosted_opacity_percent" => {
            next.frosted_opacity_percent = number(
                Appearance::MIN_FROSTED_OPACITY_PERCENT,
                Appearance::MAX_FROSTED_OPACITY_PERCENT,
            )?
        }
        _ => return Err(INVALID.into()),
    }
    if apply && next != before {
        let mut file =
            tempfile::NamedTempFile::new_in(catalog.platform_dir()).map_err(write_error)?;
        file.write_all(next.json().to_string().as_bytes())
            .map_err(write_error)?;
        file.as_file().sync_all().map_err(write_error)?;
        if appearance(catalog)? != before {
            return Err("本机外观已更改，请重新预览。".into());
        }
        file.persist(catalog.platform_dir().join("appearance.json"))
            .map_err(write_error)?;
    }
    Ok(())
}
