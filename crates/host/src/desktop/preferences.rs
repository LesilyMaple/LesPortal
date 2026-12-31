mod blacklist;

use super::{Binding, KeyUse, parse_key};
pub(crate) use blacklist::{AppRule, BlacklistChange, BlacklistField, BlockedEntries};
use gpui_kit::{KeybindingKeystroke, Keystroke, OperatingSystem};
use rusqlite::{Connection, params};
use std::collections::BTreeMap;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_SHIFT, RegisterHotKey, UnregisterHotKey,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Ord, PartialOrd)]
pub(crate) enum Navigation {
    Focus,
    Previous,
    Next,
    Submit,
    Menu,
    Close,
}

impl Navigation {
    pub(crate) const ALL: [Self; 6] = [
        Self::Focus,
        Self::Previous,
        Self::Next,
        Self::Submit,
        Self::Menu,
        Self::Close,
    ];
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Focus => lesportal_ui::zh!("navigation.focus"),
            Self::Previous => lesportal_ui::zh!("navigation.previous"),
            Self::Next => lesportal_ui::zh!("navigation.next"),
            Self::Submit => lesportal_ui::zh!("navigation.submit"),
            Self::Menu => lesportal_ui::zh!("navigation.menu"),
            Self::Close => lesportal_ui::zh!("navigation.close"),
        }
    }
    fn setting(self) -> &'static str {
        match self {
            Self::Focus => "focus",
            Self::Previous => "previous",
            Self::Next => "next",
            Self::Submit => "submit",
            Self::Menu => "menu",
            Self::Close => "close",
        }
    }
    pub(crate) fn default_key(self) -> &'static str {
        match self {
            Self::Focus => "Ctrl+Space",
            Self::Previous => "Up",
            Self::Next => "Down",
            Self::Submit => "Enter",
            Self::Menu => "Alt+Enter",
            Self::Close => "Escape",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseMode {
    Tray,
    Minimize,
    Exit,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HomeOrder {
    Favorites,
    Recent,
    Frequent,
}

impl HomeOrder {
    pub(crate) fn rank(self, favorite: bool, uses: u64, last_used: i64) -> (u64, i64) {
        let priority = match self {
            Self::Favorites => u64::from(favorite),
            Self::Recent => 0,
            Self::Frequent => uses,
        };
        (priority, last_used)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Preferences {
    pub panel_key: String,
    pub app_blacklist: BTreeMap<String, AppRule>,
    pub wheel_threshold: Option<u16>,
    pub elevated_wheel: bool,
    pub wheel_skip_injected: bool,
    pub selection_copy: bool,
    // Previous versions exposed editable navigation. Keep those rows intact
    // for older installations, but activate only the overrides still needed.
    legacy_keys: BTreeMap<Navigation, String>,
    keys: BTreeMap<Navigation, String>,
    pub close_mode: CloseMode,
    pub close_on_blur: bool,
    pub home_order: HomeOrder,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            panel_key: "Ctrl+Alt+Space".into(),
            app_blacklist: BTreeMap::new(),
            wheel_threshold: None,
            elevated_wheel: false,
            wheel_skip_injected: false,
            selection_copy: false,
            legacy_keys: BTreeMap::new(),
            keys: BTreeMap::new(),
            close_mode: CloseMode::Tray,
            close_on_blur: true,
            home_order: HomeOrder::Favorites,
        }
    }
}

fn is_search_input(chord: &str) -> bool {
    let key = chord.strip_prefix("Shift+").unwrap_or(chord);
    key.chars().count() == 1 || key.eq_ignore_ascii_case("space")
}

impl Preferences {
    pub(crate) fn resolve_navigation(&mut self, bindings: &[Binding]) {
        self.keys.clear();
        // A legacy global chord can own a new default. Follow displaced
        // defaults too, e.g. when an old Focus key was itself the Menu key.
        // At most six overrides can be added. Never rewrite stored bindings.
        let global =
            |key: &str| self.panel_key == key || bindings.iter().any(|binding| binding.key == key);
        loop {
            let before = self.keys.len();
            for (&nav, old) in &self.legacy_keys {
                if self.keys.contains_key(&nav)
                    || old == nav.default_key()
                    || is_search_input(old)
                    || global(old)
                    || self.keys.values().any(|key| key == old)
                {
                    continue;
                }
                if global(nav.default_key())
                    || self.keys.values().any(|key| key == nav.default_key())
                {
                    self.keys.insert(nav, old.clone());
                }
            }
            if self.keys.len() == before {
                break;
            }
        }
    }

    pub(crate) fn nav_key(&self, nav: Navigation) -> &str {
        self.keys
            .get(&nav)
            .map(String::as_str)
            .unwrap_or_else(|| nav.default_key())
    }
    pub(crate) fn navigation(
        &self,
        key: &Keystroke,
        map_binding: impl Fn(Keystroke) -> KeybindingKeystroke,
    ) -> Option<Navigation> {
        let m = key.modifiers;
        if m.platform || m.function || (!m.control && !m.alt && is_search_input(&key.key)) {
            return None;
        }
        Navigation::ALL.into_iter().find(|&nav| {
            let chord = self.nav_key(nav);
            // Older settings can contain printable shortcuts that belong to the search input.
            if is_search_input(chord) {
                return false;
            }
            let binding = chord.to_ascii_lowercase().replace('+', "-");
            Keystroke::parse_with_os(&binding, OperatingSystem::Windows)
                .is_ok_and(|binding| key.should_match(&map_binding(binding)))
        })
    }
    pub(crate) fn validate_plugin_chord(&self, key: &str) -> Result<String, String> {
        let (key, _, _) = parse_key(key, KeyUse::Action)?;
        if key == self.panel_key {
            return Err(format!(
                lesportal_ui::zh!("navigation.openConflict"),
                key = key
            ));
        }
        if let Some(n) = Navigation::ALL
            .into_iter()
            .find(|&n| self.nav_key(n) == key || n.default_key() == key)
        {
            return Err(format!(
                lesportal_ui::zh!("navigation.navigationConflict"),
                n.label(),
                key = key
            ));
        }
        Ok(key)
    }
}

#[derive(Clone)]
pub(crate) enum Change {
    PanelKey(String),
    AppBlacklist(BTreeMap<String, AppRule>),
    ElevatedWheel(bool),
    WheelSkipInjected(bool),
    SelectionCopy(bool),
    CloseMode(CloseMode),
    Blur(bool),
    HomeOrder(HomeOrder),
}

pub(crate) fn migrate(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE desktop_preferences(name TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL);",
    )
}

pub(crate) fn load_preferences(db: &Connection) -> rusqlite::Result<Preferences> {
    let mut prefs = Preferences::default();
    let mut stmt = db.prepare("SELECT name,value FROM desktop_preferences")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(0)?;
        if name == "app_blacklist" {
            prefs.app_blacklist = blacklist::decode(row.get(1));
            continue;
        }
        let value: String = row.get(1)?;
        match name.as_str() {
            "wheel_drag_dip" => {
                prefs.wheel_threshold = value.parse().ok().filter(|n| (1..=128).contains(n));
            }
            "elevated_wheel" => prefs.elevated_wheel = value == "true",
            "wheel_skip_injected" => prefs.wheel_skip_injected = value == "true",
            "selection_copy" => prefs.selection_copy = value == "true",
            "panel" => prefs.panel_key = value,
            "main_close" => {
                prefs.close_mode = match value.as_str() {
                    "exit" => CloseMode::Exit,
                    "minimize" => CloseMode::Minimize,
                    _ => CloseMode::Tray,
                }
            }
            "blur" => prefs.close_on_blur = value != "keep",
            "home" => {
                prefs.home_order = match value.as_str() {
                    "recent" => HomeOrder::Recent,
                    "frequent" => HomeOrder::Frequent,
                    _ => HomeOrder::Favorites,
                }
            }
            other => {
                if let Some(nav) = Navigation::ALL.into_iter().find(|n| n.setting() == other)
                    && let Ok((key, _, _)) = parse_key(&value, KeyUse::Navigation)
                {
                    prefs.legacy_keys.insert(nav, key);
                }
            }
        }
    }
    prefs.resolve_navigation(&[]);
    Ok(prefs)
}

// This probe runs on the library worker. The effective registrations belong to the UI thread.
pub(crate) fn probe_system_chord(mods: u32, vk: u32) -> Result<(), String> {
    if mods & (MOD_ALT | MOD_CONTROL | MOD_SHIFT) == 0 {
        return Ok(());
    }
    let hwnd = std::ptr::null_mut();
    if unsafe { RegisterHotKey(hwnd, 1, mods, vk) } == 0 {
        let error = std::io::Error::last_os_error();
        crate::platform_log::record(
            "shortcut_registration_probe_failed",
            None,
            error.raw_os_error(),
        );
        return Err(lesportal_ui::zh!("navigation.systemConflict").into());
    }
    unsafe {
        UnregisterHotKey(hwnd, 1);
    }
    Ok(())
}

pub(crate) fn save_change(
    db: &mut Connection,
    change: Change,
    bindings: &[Binding],
) -> Result<(), String> {
    let (name, value) = match change {
        Change::AppBlacklist(rules) => ("app_blacklist", blacklist::encode(&rules)?),
        Change::ElevatedWheel(enabled) => ("elevated_wheel", enabled.to_string()),
        Change::WheelSkipInjected(skip) => ("wheel_skip_injected", skip.to_string()),
        Change::SelectionCopy(enabled) => ("selection_copy", enabled.to_string()),
        Change::CloseMode(m) => (
            "main_close",
            match m {
                CloseMode::Tray => "tray",
                CloseMode::Minimize => "minimize",
                CloseMode::Exit => "exit",
            }
            .to_owned(),
        ),
        Change::Blur(close) => ("blur", if close { "close" } else { "keep" }.to_owned()),
        Change::HomeOrder(h) => (
            "home",
            match h {
                HomeOrder::Favorites => "favorites",
                HomeOrder::Recent => "recent",
                HomeOrder::Frequent => "frequent",
            }
            .to_owned(),
        ),
        Change::PanelKey(raw) => {
            let mut prefs = load_preferences(db).map_err(|e| e.to_string())?;
            prefs.resolve_navigation(bindings);
            let (key, mods, vk) = parse_key(&raw, KeyUse::Panel)?;
            if prefs.panel_key == key {
                return Ok(());
            }
            if bindings.iter().any(|binding| binding.key == key) {
                return Err(format!(
                    lesportal_ui::zh!("desktop.panelConflict"),
                    key = key
                ));
            }
            if Navigation::ALL
                .into_iter()
                .any(|n| prefs.nav_key(n) == key || n.default_key() == key)
            {
                return Err(format!(
                    lesportal_ui::zh!("navigation.hostConflict"),
                    key = key
                ));
            }
            probe_system_chord(mods, vk)?;
            ("panel", key)
        }
    };
    db.execute("INSERT INTO desktop_preferences(name,value) VALUES(?1,?2) ON CONFLICT(name) DO UPDATE SET value=excluded.value",params![name,value]).map_err(|e|e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_policy_round_trip_and_navigation_conflicts() {
        // Rejected collisions never call RegisterHotKey.
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&db).unwrap();
        let baseline = load_preferences(&db).unwrap();
        assert_eq!(baseline.close_mode, CloseMode::Tray);
        assert!(baseline.close_on_blur);
        assert_eq!(baseline.panel_key, "Ctrl+Alt+Space");
        assert_eq!(
            baseline.navigation(
                &Keystroke::parse("enter").unwrap(),
                KeybindingKeystroke::from_keystroke
            ),
            Some(Navigation::Submit)
        );
        db.execute(
            "INSERT INTO desktop_preferences VALUES ('submit', 'F6')",
            [],
        )
        .unwrap();
        assert!(save_change(&mut db, Change::PanelKey("Alt+Enter".into()), &[]).is_err());
        assert!(save_change(&mut db, Change::PanelKey("Alt+F4".into()), &[]).is_err());
        save_change(&mut db, Change::CloseMode(CloseMode::Minimize), &[]).unwrap();
        save_change(&mut db, Change::Blur(false), &[]).unwrap();
        save_change(&mut db, Change::HomeOrder(HomeOrder::Frequent), &[]).unwrap();
        let reloaded = load_preferences(&db).unwrap();
        assert_eq!(
            reloaded.navigation(
                &Keystroke::parse("enter").unwrap(),
                KeybindingKeystroke::from_keystroke
            ),
            Some(Navigation::Submit)
        );
        assert_eq!(
            reloaded.navigation(
                &Keystroke::parse("f6").unwrap(),
                KeybindingKeystroke::from_keystroke
            ),
            None
        );
        assert_eq!(reloaded.legacy_keys[&Navigation::Submit], "F6");
        assert_eq!(
            reloaded.nav_key(Navigation::Menu),
            baseline.nav_key(Navigation::Menu)
        );
        assert_eq!(reloaded.panel_key, baseline.panel_key);
        assert_eq!(reloaded.close_mode, CloseMode::Minimize);
        assert!(!reloaded.close_on_blur);
        assert_eq!(reloaded.home_order, HomeOrder::Frequent);
    }

    #[test]
    fn legacy_global_conflicts_keep_only_displaced_navigation_until_unbound() {
        let db = Connection::open_in_memory().unwrap();
        migrate(&db).unwrap();
        db.execute_batch(
            "INSERT INTO desktop_preferences VALUES
                ('focus', 'Alt+Enter'), ('menu', 'F6'), ('submit', 'F7')",
        )
        .unwrap();
        let mut prefs = load_preferences(&db).unwrap();
        let binding = Binding {
            plugin: "example".into(),
            action: "run".into(),
            contract: "1".into(),
            key: "Ctrl+Space".into(),
            config: None,
            use_saved: false,
        };
        prefs.resolve_navigation(&[binding]);
        assert_eq!(prefs.nav_key(Navigation::Focus), "Alt+Enter");
        assert_eq!(prefs.nav_key(Navigation::Menu), "F6");
        assert_eq!(prefs.nav_key(Navigation::Submit), "Enter");
        prefs.resolve_navigation(&[]);
        assert_eq!(prefs.nav_key(Navigation::Focus), "Ctrl+Space");
        assert_eq!(prefs.nav_key(Navigation::Menu), "Alt+Enter");
        db.execute(
            "INSERT INTO desktop_preferences VALUES ('panel', 'Alt+Enter')",
            [],
        )
        .unwrap();
        let prefs = load_preferences(&db).unwrap();
        assert_eq!(prefs.nav_key(Navigation::Menu), "F6");
        assert_eq!(prefs.nav_key(Navigation::Focus), "Ctrl+Space");
    }

    #[test]
    fn shifted_search_characters_cannot_be_intercepted() {
        let db = Connection::open_in_memory().unwrap();
        migrate(&db).unwrap();
        for (saved, event) in [
            ("Shift+A", "shift-a"),
            ("Shift+1", "!"),
            ("Shift+Space", "shift-space"),
        ] {
            // Versions that accepted these shortcuts may already have stored one.
            db.execute(
                "INSERT OR REPLACE INTO desktop_preferences VALUES ('submit', ?1)",
                [saved],
            )
            .unwrap();
            let prefs = load_preferences(&db).unwrap();
            assert_eq!(
                prefs.navigation(
                    &Keystroke::parse(event).unwrap(),
                    KeybindingKeystroke::from_keystroke
                ),
                None,
                "{saved}"
            );
            assert_eq!(prefs.nav_key(Navigation::Submit), "Enter");
        }
    }

    #[test]
    fn shifted_digit_navigation_matches_the_symbol_reported_by_gpui() {
        let mut prefs = Preferences::default();
        prefs.keys.insert(Navigation::Menu, "Ctrl+Shift+1".into());
        // Windows GPUI reports Shift+1 as "!" without the Shift bit on a US layout.
        let us_layout = |mut binding: Keystroke| {
            if binding.key == "1" && binding.modifiers.shift {
                binding.key = "!".into();
                binding.modifiers.shift = false;
            }
            KeybindingKeystroke::from_keystroke(binding)
        };
        assert_eq!(
            prefs.navigation(&Keystroke::parse("ctrl-!").unwrap(), us_layout),
            Some(Navigation::Menu)
        );
        assert_eq!(
            prefs.navigation(&Keystroke::parse("ctrl-1").unwrap(), us_layout),
            None
        );
        assert_eq!(
            prefs.navigation(&Keystroke::parse("!").unwrap(), us_layout),
            None
        );
    }

    #[test]
    fn plugin_chords_share_host_namespace() {
        let prefs = Preferences::default();
        assert!(prefs.validate_plugin_chord("alt+ctrl+space").is_err());
        assert!(prefs.validate_plugin_chord("ALT+ENTER").is_err());
        assert!(prefs.validate_plugin_chord("Ctrl+Alt+Shift+K").is_ok());
        assert!(prefs.validate_plugin_chord("Ctrl+Ctrl+K").is_err());
        assert_eq!(
            prefs.validate_plugin_chord(" alt+ctrl+ f01 ").unwrap(),
            "Ctrl+Alt+F1"
        );
    }
}
