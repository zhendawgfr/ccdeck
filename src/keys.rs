//! Encode crossterm key events into the byte sequences a legacy xterm would send.
//!
//! The embedded emulator does not advertise the kitty keyboard protocol, so Claude Code falls
//! back to legacy input. Shift+Enter / Alt+Enter are sent as ESC CR, which Claude Code treats as
//! "insert newline".

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

pub fn encode(key: &KeyEvent, app_cursor: bool) -> Option<Vec<u8>> {
    let m = key.modifiers;
    let shift = m.contains(KeyModifiers::SHIFT);
    let alt = m.contains(KeyModifiers::ALT);
    let ctrl = m.contains(KeyModifiers::CONTROL);
    // xterm modifier parameter: 1 + shift + 2*alt + 4*ctrl
    let param = 1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8;

    let with_alt = |mut bytes: Vec<u8>| {
        if alt {
            bytes.insert(0, 0x1b);
        }
        bytes
    };
    let csi_letter = |letter: char| -> Vec<u8> {
        if param > 1 {
            format!("\x1b[1;{param}{letter}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{letter}").into_bytes()
        } else {
            format!("\x1b[{letter}").into_bytes()
        }
    };
    let csi_tilde = |code: u8| -> Vec<u8> {
        if param > 1 {
            format!("\x1b[{code};{param}~").into_bytes()
        } else {
            format!("\x1b[{code}~").into_bytes()
        }
    };

    let bytes = match key.code {
        KeyCode::Char(c) => {
            if ctrl {
                let b = match c.to_ascii_lowercase() {
                    c @ 'a'..='z' => c as u8 - b'a' + 1,
                    '@' | ' ' | '2' => 0,
                    '[' | '3' => 0x1b,
                    '\\' | '4' => 0x1c,
                    ']' | '5' => 0x1d,
                    '^' | '6' => 0x1e,
                    '_' | '-' | '/' | '7' => 0x1f,
                    '?' | '8' => 0x7f,
                    _ => return Some(with_alt(c.to_string().into_bytes())),
                };
                with_alt(vec![b])
            } else {
                let c = if shift && c.is_ascii_lowercase() { c.to_ascii_uppercase() } else { c };
                with_alt(c.to_string().into_bytes())
            }
        }
        KeyCode::Enter => {
            if shift || alt {
                b"\x1b\r".to_vec()
            } else if ctrl {
                b"\n".to_vec()
            } else {
                b"\r".to_vec()
            }
        }
        KeyCode::Tab => {
            if shift {
                b"\x1b[Z".to_vec()
            } else {
                with_alt(b"\t".to_vec())
            }
        }
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Backspace => {
            if ctrl {
                with_alt(vec![0x08])
            } else {
                with_alt(vec![0x7f])
            }
        }
        KeyCode::Esc => with_alt(vec![0x1b]),
        KeyCode::Up => csi_letter('A'),
        KeyCode::Down => csi_letter('B'),
        KeyCode::Right => csi_letter('C'),
        KeyCode::Left => csi_letter('D'),
        KeyCode::Home => csi_letter('H'),
        KeyCode::End => csi_letter('F'),
        KeyCode::Insert => csi_tilde(2),
        KeyCode::Delete => csi_tilde(3),
        KeyCode::PageUp => csi_tilde(5),
        KeyCode::PageDown => csi_tilde(6),
        KeyCode::F(n @ 1..=4) => {
            let letter = (b'P' + n - 1) as char;
            if param > 1 {
                format!("\x1b[1;{param}{letter}").into_bytes()
            } else {
                format!("\x1bO{letter}").into_bytes()
            }
        }
        KeyCode::F(n @ 5..=12) => {
            const CODES: [u8; 8] = [15, 17, 18, 19, 20, 21, 23, 24];
            csi_tilde(CODES[(n - 5) as usize])
        }
        _ => return None,
    };
    Some(bytes)
}

/// Mouse buttons as xterm numbers them in reports.
pub const BTN_LEFT: u8 = 0;
pub const BTN_NONE: u8 = 3;
pub const MOTION: u8 = 32;
pub const WHEEL_UP: u8 = 64;
pub const WHEEL_DOWN: u8 = 65;
pub const WHEEL_LEFT: u8 = 66;
pub const WHEEL_RIGHT: u8 = 67;

/// A mouse report for an app that turned mouse tracking on: SGR (`ESC[<b;x;yM`) when it asked
/// for mode 1006, else the classic `ESC[M` form. `col`/`row` are 0-based pane cells.
pub fn mouse_report(sgr: bool, button: u8, pressed: bool, col: u16, row: u16, mods: KeyModifiers) -> Option<Vec<u8>> {
    let mut b = button;
    if mods.contains(KeyModifiers::SHIFT) {
        b += 4;
    }
    if mods.contains(KeyModifiers::ALT) {
        b += 8;
    }
    if mods.contains(KeyModifiers::CONTROL) {
        b += 16;
    }
    let (x, y) = (col as u32 + 1, row as u32 + 1);
    if sgr {
        return Some(format!("\x1b[<{b};{x};{y}{}", if pressed { 'M' } else { 'm' }).into_bytes());
    }
    if x > 223 || y > 223 {
        return None; // not representable in the classic encoding
    }
    let b = if pressed { b } else { (b & !0b11) | 3 }; // classic releases don't say which button
    Some(vec![0x1b, b'[', b'M', 32 + b, (32 + x) as u8, (32 + y) as u8])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(code: KeyCode, m: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, m)
    }

    #[test]
    fn basics() {
        assert_eq!(encode(&k(KeyCode::Char('c'), KeyModifiers::CONTROL), false), Some(vec![3]));
        assert_eq!(encode(&k(KeyCode::Char('b'), KeyModifiers::ALT), false), Some(b"\x1bb".to_vec()));
        assert_eq!(encode(&k(KeyCode::Enter, KeyModifiers::SHIFT), false), Some(b"\x1b\r".to_vec()));
        assert_eq!(encode(&k(KeyCode::BackTab, KeyModifiers::SHIFT), false), Some(b"\x1b[Z".to_vec()));
        assert_eq!(encode(&k(KeyCode::Up, KeyModifiers::NONE), true), Some(b"\x1bOA".to_vec()));
        assert_eq!(encode(&k(KeyCode::Left, KeyModifiers::CONTROL), false), Some(b"\x1b[1;5D".to_vec()));
        assert_eq!(encode(&k(KeyCode::PageUp, KeyModifiers::NONE), false), Some(b"\x1b[5~".to_vec()));
    }

    #[test]
    fn mouse() {
        let none = KeyModifiers::NONE;
        assert_eq!(mouse_report(true, WHEEL_UP, true, 9, 4, none), Some(b"\x1b[<64;10;5M".to_vec()));
        assert_eq!(mouse_report(true, BTN_LEFT, false, 0, 0, none), Some(b"\x1b[<0;1;1m".to_vec()));
        assert_eq!(mouse_report(true, BTN_LEFT + MOTION, true, 2, 3, KeyModifiers::CONTROL), Some(b"\x1b[<48;3;4M".to_vec()));
        assert_eq!(mouse_report(false, BTN_LEFT, true, 0, 0, none), Some(vec![0x1b, b'[', b'M', 32, 33, 33]));
        assert_eq!(mouse_report(false, 2, false, 0, 0, none), Some(vec![0x1b, b'[', b'M', 35, 33, 33]));
        assert_eq!(mouse_report(false, BTN_LEFT, true, 300, 0, none), None);
    }
}
