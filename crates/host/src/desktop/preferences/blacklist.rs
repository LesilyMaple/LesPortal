use crate::catalog::wheel::app_key;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlacklistField {
    Shortcuts,
    Panel,
    Wheel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BlockedEntries {
    pub shortcuts: bool,
    pub panel: bool,
    pub wheel: bool,
}

impl BlockedEntries {
    pub(crate) const ALL: Self = Self {
        shortcuts: true,
        panel: true,
        wheel: true,
    };

    pub(crate) fn field_mut(&mut self, field: BlacklistField) -> &mut bool {
        match field {
            BlacklistField::Shortcuts => &mut self.shortcuts,
            BlacklistField::Panel => &mut self.panel,
            BlacklistField::Wheel => &mut self.wheel,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AppRule {
    pub name: String,
    pub blocked: BlockedEntries,
}

pub(crate) enum BlacklistChange {
    Add(BTreeMap<String, AppRule>),
    SetEntry {
        exe: String,
        field: BlacklistField,
        blocked: bool,
    },
    SetRule {
        exe: String,
        blocked: Option<BlockedEntries>,
    },
}

impl BlacklistChange {
    pub(crate) fn apply(self, rules: &mut BTreeMap<String, AppRule>) {
        match self {
            Self::Add(additions) => {
                for (exe, rule) in additions {
                    rules.entry(exe).or_insert(rule);
                }
            }
            Self::SetEntry {
                exe,
                field,
                blocked,
            } => {
                if let Some(rule) = rules.get_mut(&exe) {
                    *rule.blocked.field_mut(field) = blocked;
                }
            }
            Self::SetRule {
                exe,
                blocked: Some(blocked),
            } => {
                if let Some(rule) = rules.get_mut(&exe) {
                    rule.blocked = blocked;
                }
            }
            Self::SetRule { exe, blocked: None } => {
                rules.remove(&exe);
            }
        }
    }
}

impl AppRule {
    pub(crate) fn valid_exe(raw: &str) -> bool {
        raw.len() > 4
            && raw.ends_with(".exe")
            && raw == app_key(raw)
            && raw.encode_utf16().count() <= 255
            && !raw
                .chars()
                .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
    }

    fn valid(&self, exe: &str) -> bool {
        Self::valid_exe(exe)
            && !self.name.trim().is_empty()
            && !self.name.chars().any(char::is_control)
    }
}

pub(super) fn encode(rules: &BTreeMap<String, AppRule>) -> Result<String, String> {
    if rules.iter().any(|(exe, rule)| !rule.valid(exe)) {
        return Err(lesportal_ui::zh!("host.blacklist.invalid").into());
    }
    serde_json::to_string(rules).map_err(|e| e.to_string())
}

pub(super) fn decode(value: rusqlite::Result<String>) -> BTreeMap<String, AppRule> {
    // A damaged row must not stop the other desktop preferences from loading.
    let Some(entries) = value
        .ok()
        .and_then(|json| serde_json::from_str::<BTreeMap<String, serde_json::Value>>(&json).ok())
    else {
        crate::platform_log::record("app_blacklist_decode_failed", None, None);
        return BTreeMap::new();
    };
    let count = entries.len();
    let mut rules = BTreeMap::new();
    for (exe, entry) in entries {
        if let Ok(rule) = serde_json::from_value::<AppRule>(entry)
            && rule.valid(&exe)
        {
            rules.insert(exe, rule);
        }
    }
    if rules.len() != count {
        crate::platform_log::record("app_blacklist_invalid_rule", None, None);
    }
    rules
}
