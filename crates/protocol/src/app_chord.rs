use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};

/// A single keystroke sent by an action. Its portable spelling is independent of keyboard layout.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AppChord {
    vk: u16,
    ctrl: bool,
    alt: bool,
    shift: bool,
}

const VK_LWIN: u16 = 0x5B;
const VK_RWIN: u16 = 0x5C;

const NAMED: &[(u16, &str)] = &[
    (0x08, "Backspace"),
    (0x09, "Tab"),
    (0x0D, "Enter"),
    (0x1B, "Escape"),
    (0x20, "Space"),
    (0x21, "PageUp"),
    (0x22, "PageDown"),
    (0x23, "End"),
    (0x24, "Home"),
    (0x25, "Left"),
    (0x26, "Up"),
    (0x27, "Right"),
    (0x28, "Down"),
    (0x2D, "Insert"),
    (0x2E, "Delete"),
    (VK_LWIN, "Win"),
    (0xBA, "Semicolon"),
    (0xBB, "Equal"),
    (0xBC, "Comma"),
    (0xBD, "Minus"),
    (0xBE, "Period"),
    (0xBF, "Slash"),
    (0xC0, "Backquote"),
    (0xDB, "BracketLeft"),
    (0xDC, "Backslash"),
    (0xDD, "BracketRight"),
    (0xDE, "Quote"),
];

fn key_name(vk: u16) -> Option<String> {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => Some(char::from(vk as u8).to_string()),
        0x70..=0x87 => Some(format!("F{}", vk - 0x70 + 1)),
        _ => NAMED
            .iter()
            .find_map(|&(id, name)| (id == vk).then(|| name.to_owned())),
    }
}

impl AppChord {
    pub fn new(vk: u16, ctrl: bool, alt: bool, shift: bool) -> Result<Self, String> {
        let vk = if vk == VK_RWIN { VK_LWIN } else { vk };
        if vk == VK_LWIN && (ctrl || alt || shift) {
            return Err("Win 键仅支持单独发送。".into());
        }
        if key_name(vk).is_none() {
            return Err("请选择一个受支持的主键，可搭配 Ctrl、Alt 或 Shift。".into());
        }
        // Of the reserved Alt+Tab variants, only plain Alt+Tab is supported.
        if (alt && vk == 0x09 && (ctrl || shift))
            || (alt && matches!(vk, 0x1B | 0x20 | 0x73))
            || (ctrl && vk == 0x1B)
            || (ctrl && alt && vk == 0x2E)
        {
            return Err("不支持发送这个 Windows 系统组合键。".into());
        }
        Ok(Self {
            vk,
            ctrl,
            alt,
            shift,
        })
    }

    pub fn keys() -> impl Iterator<Item = (u16, String)> {
        (0..=0xff).filter_map(|vk| Some((vk, key_name(vk)?)))
    }

    pub fn vk(self) -> u16 {
        self.vk
    }
    pub fn is_system_key(self) -> bool {
        self.vk == VK_LWIN || (self.vk == 0x09 && self.alt)
    }
    pub fn ctrl(self) -> bool {
        self.ctrl
    }
    pub fn alt(self) -> bool {
        self.alt
    }
    pub fn shift(self) -> bool {
        self.shift
    }
}

impl fmt::Display for AppChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (set, name) in [
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
        ] {
            if set {
                f.write_str(name)?;
            }
        }
        f.write_str(&key_name(self.vk).ok_or(fmt::Error)?)
    }
}

impl FromStr for AppChord {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut parts = text.split('+').map(str::trim);
        let key = parts.next_back().unwrap_or_default();
        let (mut ctrl, mut alt, mut shift) = (false, false, false);
        for part in parts {
            let modifier = match part.to_ascii_lowercase().as_str() {
                "ctrl" => &mut ctrl,
                "alt" => &mut alt,
                "shift" => &mut shift,
                _ => return Err("仅支持 Ctrl、Alt 和 Shift 修饰键。".into()),
            };
            if std::mem::replace(modifier, true) {
                return Err("修饰键不能重复。".into());
            }
        }
        let vk = Self::keys()
            .find(|(_, name)| name.eq_ignore_ascii_case(key))
            .ok_or("请选择一个受支持的主键。")?
            .0;
        Self::new(vk, ctrl, alt, shift)
    }
}

impl TryFrom<String> for AppChord {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<AppChord> for String {
    fn from(chord: AppChord) -> Self {
        chord.to_string()
    }
}

impl From<crate::ForegroundChord> for AppChord {
    fn from(value: crate::ForegroundChord) -> Self {
        use crate::ForegroundChord::*;
        let (vk, shift) = match value {
            CtrlHome => (0x24, false),
            CtrlEnd => (0x23, false),
            CtrlShiftTab => (0x09, true),
            CtrlTab => (0x09, false),
            CtrlR => (0x52, false),
            CtrlShiftT => (0x54, true),
            CtrlT => (0x54, false),
            CtrlW => (0x57, false),
        };
        Self {
            vk,
            ctrl: true,
            alt: false,
            shift,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::AppChord;

    #[test]
    fn portable_keystroke_has_one_canonical_spelling() {
        for (input, expected) in [
            ("shift+ctrl+tab", "Ctrl+Shift+Tab"),
            ("ctrl+home", "Ctrl+Home"),
            ("F5", "F5"),
            ("Escape", "Escape"),
            ("win", "Win"),
            ("alt+tab", "Alt+Tab"),
        ] {
            let chord: AppChord = input.parse().unwrap();
            assert_eq!(chord.to_string(), expected);
            assert_eq!(serde_json::to_value(chord).unwrap(), expected);
            assert_eq!(
                serde_json::from_value::<AppChord>(serde_json::json!(expected)).unwrap(),
                chord
            );
        }
        assert_eq!(
            AppChord::new(super::VK_RWIN, false, false, false).unwrap(),
            "Win".parse().unwrap()
        );
        for (name, system) in [
            ("Win", true),
            ("Alt+Tab", true),
            ("Tab", false),
            ("Ctrl+Tab", false),
        ] {
            assert_eq!(name.parse::<AppChord>().unwrap().is_system_key(), system);
        }
        for input in [
            "",
            "Alt",
            "Ctrl+Ctrl+A",
            "Win+D",
            "Ctrl+Win",
            "Ctrl+Alt+Delete",
            "Ctrl+Alt+Tab",
            "Alt+Shift+Tab",
            "Ctrl+Shift+Escape",
            "A+B",
        ] {
            assert!(input.parse::<AppChord>().is_err(), "{input}");
        }
    }
}
