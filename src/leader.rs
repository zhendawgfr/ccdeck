//! The leader key: Ctrl+Space unless the user picks another one (palette → "Leader key…", or the
//! ☰ menu). Saved as text in `~/.config/ccdeck/leader`, e.g. `ctrl+]`, `alt+space`, `f12`.
//!
//! macOS binds Ctrl+Space to "Select the previous input source" by default and swallows it before
//! any terminal sees it, which is why the key is configurable and `macos_takes_ctrl_space` exists.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::Value;

use crate::bridge::home;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Leader {
    code: KeyCode,
    mods: KeyModifiers,
}

pub const DEFAULT: Leader = Leader { code: KeyCode::Char(' '), mods: KeyModifiers::CONTROL };

static CURRENT: Mutex<Leader> = Mutex::new(DEFAULT);

pub fn current() -> Leader {
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn set(l: Leader) {
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = l;
}

/// One form per physical key. Legacy terminals send Ctrl+] as the same byte as Ctrl+5 (crossterm
/// reports Ctrl+5), Ctrl+Space as Ctrl+@; Shift and letter case are folded for characters.
fn normalize(key: &KeyEvent) -> (KeyCode, KeyModifiers) {
    let mut mods = key.modifiers & (KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT);
    let code = match key.code {
        KeyCode::Char(c) => {
            mods.remove(KeyModifiers::SHIFT);
            let c = c.to_ascii_lowercase();
            KeyCode::Char(if mods.contains(KeyModifiers::CONTROL) {
                match c {
                    '@' | '2' => ' ',
                    '4' => '\\',
                    '5' => ']',
                    '6' => '^',
                    '7' => '_',
                    c => c,
                }
            } else {
                c
            })
        }
        code => code,
    };
    (code, mods)
}

impl Leader {
    pub fn matches(&self, key: &KeyEvent) -> bool {
        normalize(key) == (self.code, self.mods)
    }

    /// The key the user pressed in the picker, if it can serve as a leader.
    pub fn from_key(key: &KeyEvent) -> Result<Leader, String> {
        let (code, mods) = normalize(key);
        let leader = Leader { code, mods };
        let fkey = matches!(code, KeyCode::F(_));
        if !fkey && !mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            return Err(format!(
                "{} types text: hold Ctrl or Alt (in Terminal.app, Alt needs \"Use Option as Meta key\"), or use an F key",
                leader.label()
            ));
        }
        if mods == KeyModifiers::CONTROL {
            match code {
                KeyCode::Char('c') => return Err("Ctrl+C interrupts Claude: pick another key".into()),
                KeyCode::Char('d') => return Err("Ctrl+D exits Claude and shells: pick another key".into()),
                _ => {}
            }
        }
        Ok(leader)
    }

    /// `Ctrl+Space`, `Ctrl+]`, `Alt+Space`, `F12`.
    pub fn label(&self) -> String {
        let mut s = String::new();
        if self.mods.contains(KeyModifiers::CONTROL) {
            s.push_str("Ctrl+");
        }
        if self.mods.contains(KeyModifiers::ALT) {
            s.push_str("Alt+");
        }
        if self.mods.contains(KeyModifiers::SHIFT) {
            s.push_str("Shift+");
        }
        s.push_str(&key_name(self.code));
        s
    }

    /// Compact form for tight hints: `^Space`, `^]`, `Alt+Space`.
    pub fn short(&self) -> String {
        if self.mods == KeyModifiers::CONTROL {
            format!("^{}", key_name(self.code))
        } else {
            self.label()
        }
    }

    /// Config file form: `ctrl+space`, `ctrl+]`, `alt+f12`.
    fn to_config(self) -> String {
        self.label().to_lowercase()
    }

    fn parse(s: &str) -> Option<Leader> {
        let mut mods = KeyModifiers::NONE;
        let mut parts: Vec<&str> = s.trim().split('+').collect();
        // `ctrl++` would split into empty parts; the key itself is the last non-modifier part.
        let key = parts.pop()?.to_lowercase();
        for p in parts {
            match p.trim().to_lowercase().as_str() {
                "ctrl" | "control" | "c" => mods |= KeyModifiers::CONTROL,
                "alt" | "opt" | "option" | "meta" | "m" => mods |= KeyModifiers::ALT,
                "shift" | "s" => mods |= KeyModifiers::SHIFT,
                _ => return None,
            }
        }
        let code = match key.as_str() {
            "space" => KeyCode::Char(' '),
            "tab" => KeyCode::Tab,
            "enter" => KeyCode::Enter,
            "backspace" => KeyCode::Backspace,
            k if k.len() > 1 && k.starts_with('f') => KeyCode::F(k[1..].parse().ok()?),
            k if k.chars().count() == 1 => KeyCode::Char(k.chars().next()?),
            _ => return None,
        };
        Leader::from_key(&KeyEvent::new(code, mods)).ok()
    }
}

fn key_name(code: KeyCode) -> String {
    match code {
        KeyCode::Char(' ') => "Space".into(),
        KeyCode::Char(c) => c.to_ascii_uppercase().to_string(),
        KeyCode::F(n) => format!("F{n}"),
        KeyCode::Tab => "Tab".into(),
        KeyCode::Enter => "Enter".into(),
        KeyCode::Backspace => "Backspace".into(),
        other => format!("{other:?}"),
    }
}

/// Rewrite the built-in "Ctrl+Space" / "^Space" in a tip to the current leader.
pub fn tip(s: &str) -> String {
    let l = current();
    if l == DEFAULT {
        return s.to_string();
    }
    s.replace("Ctrl+Space", &l.label()).replace("^Space", &l.short())
}

fn config_path() -> PathBuf {
    home().join(".config/ccdeck/leader")
}

/// Apply the leader saved in `~/.config/ccdeck/leader`, if any.
pub fn load() {
    if let Some(l) = fs::read_to_string(config_path()).ok().and_then(|s| Leader::parse(&s)) {
        set(l);
    }
}

pub fn save() -> std::io::Result<()> {
    let path = config_path();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, format!("{}\n", current().to_config()))
}

/// macOS: is Ctrl+Space bound to a system shortcut ("Select the previous input source" by default)?
/// Reads the live settings through `defaults`. A missing entry 60 means the shortcut was never
/// changed, i.e. it is on. Other apps' global hotkeys (Raycast, Alfred…) cannot be seen.
pub fn macos_takes_ctrl_space() -> bool {
    if !cfg!(target_os = "macos") {
        return false;
    }
    let Ok(child) = Command::new("/usr/bin/defaults")
        .args(["export", "com.apple.symbolichotkeys", "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let Some(plist) = child.stdout else { return false };
    let Ok(out) = Command::new("/usr/bin/plutil")
        .args(["-convert", "json", "-o", "-", "-"])
        .stdin(plist)
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    hotkeys_take_ctrl_space(&v["AppleSymbolicHotKeys"])
}

fn hotkeys_take_ctrl_space(hotkeys: &Value) -> bool {
    const SPACE_KEYCODE: i64 = 49;
    const CONTROL_FLAG: i64 = 1 << 18;
    let Some(map) = hotkeys.as_object() else { return false };
    if !map.contains_key("60") {
        return true; // macOS default: Ctrl+Space selects the previous input source
    }
    map.values().any(|hk| {
        let p = &hk["value"]["parameters"];
        hk["enabled"].as_bool() == Some(true) && p[1].as_i64() == Some(SPACE_KEYCODE) && p[2].as_i64() == Some(CONTROL_FLAG)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn k(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    #[test]
    fn legacy_aliases_match() {
        let ctrl = KeyModifiers::CONTROL;
        assert!(DEFAULT.matches(&k(KeyCode::Char(' '), ctrl)));
        assert!(DEFAULT.matches(&k(KeyCode::Char('@'), ctrl)));
        let bracket = Leader::from_key(&k(KeyCode::Char(']'), ctrl)).unwrap();
        assert!(bracket.matches(&k(KeyCode::Char('5'), ctrl)), "legacy terminals report Ctrl+] as Ctrl+5");
        assert_eq!(Leader::from_key(&k(KeyCode::Char('5'), ctrl)).unwrap().label(), "Ctrl+]");
        assert!(!bracket.matches(&k(KeyCode::Char(']'), KeyModifiers::NONE)));
    }

    #[test]
    fn rejects_unusable_keys() {
        assert!(Leader::from_key(&k(KeyCode::Char('a'), KeyModifiers::NONE)).is_err());
        assert!(Leader::from_key(&k(KeyCode::Char('c'), KeyModifiers::CONTROL)).is_err());
        assert!(Leader::from_key(&k(KeyCode::Char('d'), KeyModifiers::CONTROL)).is_err());
        assert!(Leader::from_key(&k(KeyCode::F(12), KeyModifiers::NONE)).is_ok());
        assert!(Leader::from_key(&k(KeyCode::Char(' '), KeyModifiers::ALT)).is_ok());
    }

    #[test]
    fn config_round_trip() {
        for s in ["ctrl+space", "ctrl+]", "alt+space", "f12", "ctrl+alt+g"] {
            let l = Leader::parse(s).unwrap_or_else(|| panic!("parse {s}"));
            assert_eq!(Leader::parse(&l.to_config()), Some(l), "{s}");
        }
        assert_eq!(Leader::parse("ctrl+space"), Some(DEFAULT));
        assert_eq!(Leader::parse("ctrl+c"), None);
        assert_eq!(Leader::parse("x"), None);
        assert_eq!(Leader::parse("ctrl+]").unwrap().short(), "^]");
    }

    #[test]
    fn macos_hotkey_detection() {
        let ctrl_space = json!({"parameters": [32, 49, 262144], "type": "standard"});
        assert!(hotkeys_take_ctrl_space(&json!({"60": {"enabled": true, "value": ctrl_space}})));
        assert!(!hotkeys_take_ctrl_space(&json!({"60": {"enabled": false, "value": ctrl_space}})));
        assert!(hotkeys_take_ctrl_space(&json!({"32": {"enabled": true}})), "no entry 60 = macOS default (on)");
        let ctrl_opt_space = json!({"parameters": [32, 49, 786432]});
        assert!(!hotkeys_take_ctrl_space(&json!({"60": {"enabled": false, "value": ctrl_space},
                                                 "61": {"enabled": true, "value": ctrl_opt_space}})));
    }
}
