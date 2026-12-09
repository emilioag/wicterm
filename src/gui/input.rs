//! Keyboard → bytes for the PTY, and key chords for bindings.

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

/// Canonical chord string for this event, e.g. "cmd+shift+]".
pub fn chord(ev: &KeyEvent, mods: ModifiersState) -> Option<String> {
    let key = match ev.key_without_modifiers() {
        Key::Character(s) => s.to_lowercase(),
        Key::Named(n) => match n {
            NamedKey::Tab => "tab".into(),
            NamedKey::Enter => "enter".into(),
            NamedKey::Escape => "escape".into(),
            NamedKey::Backspace => "backspace".into(),
            NamedKey::Delete => "delete".into(),
            NamedKey::ArrowUp => "up".into(),
            NamedKey::ArrowDown => "down".into(),
            NamedKey::ArrowLeft => "left".into(),
            NamedKey::ArrowRight => "right".into(),
            NamedKey::PageUp => "pageup".into(),
            NamedKey::PageDown => "pagedown".into(),
            NamedKey::Home => "home".into(),
            NamedKey::End => "end".into(),
            NamedKey::Space => "space".into(),
            NamedKey::F1 => "f1".into(),
            NamedKey::F2 => "f2".into(),
            NamedKey::F3 => "f3".into(),
            NamedKey::F4 => "f4".into(),
            NamedKey::F5 => "f5".into(),
            NamedKey::F6 => "f6".into(),
            NamedKey::F7 => "f7".into(),
            NamedKey::F8 => "f8".into(),
            NamedKey::F9 => "f9".into(),
            NamedKey::F10 => "f10".into(),
            NamedKey::F11 => "f11".into(),
            NamedKey::F12 => "f12".into(),
            _ => return None,
        },
        _ => return None,
    };
    let mut s = String::new();
    if mods.control_key() {
        s.push_str("ctrl+");
    }
    if mods.alt_key() {
        s.push_str("alt+");
    }
    if mods.shift_key() {
        s.push_str("shift+");
    }
    if mods.super_key() {
        s.push_str("cmd+");
    }
    // Shifted punctuation: macOS reports "}" for shift+], normalise back.
    let key = match key.as_str() {
        "{" => "[".into(),
        "}" => "]".into(),
        "+" if mods.shift_key() => "=".into(),
        _ => key,
    };
    s.push_str(&key);
    Some(s)
}

/// Option typed a symbol of the keyboard layout (`@` is ⌥2 in Spanish,
/// ⌥L in German; `#`, `[`, `{`, `\`, `|`, `~` likewise): it is text, not
/// Meta. An ASCII character other than the key's own one is that; what ⌥
/// gives on a US layout (∫, ƒ, ™…) isn't, so ⌥B / ⌥F stay Meta there.
pub fn option_symbol(text: Option<&str>, base: Option<&str>) -> bool {
    let Some(t) = text else { return false };
    let mut cs = t.chars();
    let (Some(c), None) = (cs.next(), cs.next()) else { return false };
    c.is_ascii_graphic() && base.is_none_or(|b| !b.eq_ignore_ascii_case(t))
}

/// `option_symbol` for a key event.
pub fn option_types_symbol(ev: &KeyEvent, mods: ModifiersState) -> bool {
    if !mods.alt_key() || mods.control_key() || mods.super_key() {
        return false;
    }
    let base = match ev.key_without_modifiers() {
        Key::Character(s) => Some(s.to_string()),
        _ => None,
    };
    option_symbol(ev.text.as_deref(), base.as_deref())
}

fn modifier_param(mods: ModifiersState) -> u8 {
    1 + mods.shift_key() as u8 + 2 * mods.alt_key() as u8 + 4 * mods.control_key() as u8
}

/// What the program in the terminal expects from the keyboard.
#[derive(Clone, Copy, Default)]
pub struct KeyModes {
    pub app_cursor: bool,
    /// The kitty keyboard protocol is on (the program asked for it).
    pub kitty: bool,
    /// A coding agent (Claude Code…) runs in the foreground: without the
    /// kitty protocol, Shift+Enter is sent as Option+Enter (ESC CR), which
    /// they read as a new line.
    pub agent: bool,
}

/// kitty protocol: a modified Enter / Tab / Backspace / Esc as `CSI code;mods u`
/// (`m` is the xterm modifier parameter, 1 = none).
fn kitty_bytes(named: &NamedKey, m: u8, modes: KeyModes) -> Option<Vec<u8>> {
    if !modes.kitty || m <= 1 {
        return None;
    }
    let code = match named {
        NamedKey::Enter => 13,
        NamedKey::Tab => 9,
        NamedKey::Backspace => 127,
        NamedKey::Escape => 27,
        _ => return None,
    };
    Some(format!("\x1b[{code};{m}u").into_bytes())
}

/// Enter without the kitty protocol: CR, or ESC CR for Option+Enter (and for
/// Shift+Enter to a coding agent, which reads it as a new line).
fn enter_bytes(alt: bool, shift: bool, modes: KeyModes) -> Vec<u8> {
    if alt || (modes.agent && shift) { b"\x1b\r".to_vec() } else { b"\r".to_vec() }
}

/// Translate a key press into bytes for the PTY. `None` = nothing to send.
pub fn key_bytes(ev: &KeyEvent, mods: ModifiersState, modes: KeyModes, option_as_alt: bool) -> Option<Vec<u8>> {
    if mods.super_key() {
        return None;
    }
    let app_cursor = modes.app_cursor;
    let m = modifier_param(mods);
    if let Key::Named(named) = &ev.logical_key
        && let Some(b) = kitty_bytes(named, m, modes)
    {
        return Some(b);
    }
    let csi = |s: &str| Some(format!("\x1b[{s}").into_bytes());
    let cursor = |c: char| {
        if m > 1 {
            Some(format!("\x1b[1;{m}{c}").into_bytes())
        } else if app_cursor {
            Some(format!("\x1bO{c}").into_bytes())
        } else {
            Some(format!("\x1b[{c}").into_bytes())
        }
    };
    let tilde = |n: u8| {
        if m > 1 {
            Some(format!("\x1b[{n};{m}~").into_bytes())
        } else {
            Some(format!("\x1b[{n}~").into_bytes())
        }
    };
    let alt = option_as_alt && mods.alt_key() && !option_types_symbol(ev, mods);

    if let Key::Named(named) = &ev.logical_key {
        let r = match named {
            NamedKey::Enter => Some(enter_bytes(alt, mods.shift_key(), modes)),
            NamedKey::Tab => {
                if mods.shift_key() {
                    csi("Z")
                } else {
                    Some(b"\t".to_vec())
                }
            }
            NamedKey::Backspace => {
                if mods.control_key() {
                    Some(vec![0x08])
                } else if alt {
                    Some(b"\x1b\x7f".to_vec())
                } else {
                    Some(vec![0x7f])
                }
            }
            NamedKey::Escape => Some(vec![0x1b]),
            NamedKey::ArrowUp => cursor('A'),
            NamedKey::ArrowDown => cursor('B'),
            NamedKey::ArrowRight => cursor('C'),
            NamedKey::ArrowLeft => cursor('D'),
            NamedKey::Home => cursor('H'),
            NamedKey::End => cursor('F'),
            NamedKey::Insert => tilde(2),
            NamedKey::Delete => tilde(3),
            NamedKey::PageUp => tilde(5),
            NamedKey::PageDown => tilde(6),
            NamedKey::F1 => Some(b"\x1bOP".to_vec()),
            NamedKey::F2 => Some(b"\x1bOQ".to_vec()),
            NamedKey::F3 => Some(b"\x1bOR".to_vec()),
            NamedKey::F4 => Some(b"\x1bOS".to_vec()),
            NamedKey::F5 => tilde(15),
            NamedKey::F6 => tilde(17),
            NamedKey::F7 => tilde(18),
            NamedKey::F8 => tilde(19),
            NamedKey::F9 => tilde(20),
            NamedKey::F10 => tilde(21),
            NamedKey::F11 => tilde(23),
            NamedKey::F12 => tilde(24),
            NamedKey::Space => {
                if mods.control_key() {
                    Some(vec![0])
                } else if alt {
                    Some(b"\x1b ".to_vec())
                } else {
                    Some(b" ".to_vec())
                }
            }
            _ => None,
        };
        if r.is_some() {
            return r;
        }
    }

    // Control combinations use the unmodified key.
    if mods.control_key() {
        if let Key::Character(s) = ev.key_without_modifiers() {
            let c = s.chars().next()?;
            let b = match c.to_ascii_lowercase() {
                c @ 'a'..='z' => Some(c as u8 - b'a' + 1),
                '@' | '2' | ' ' => Some(0),
                '[' | '3' => Some(0x1b),
                '\\' | '4' => Some(0x1c),
                ']' | '5' => Some(0x1d),
                '^' | '6' => Some(0x1e),
                '_' | '-' | '/' | '7' => Some(0x1f),
                '8' => Some(0x7f),
                _ => None,
            };
            if let Some(b) = b {
                return Some(if alt { vec![0x1b, b] } else { vec![b] });
            }
        }
    }

    if alt {
        if let Key::Character(s) = ev.key_without_modifiers() {
            let s = if mods.shift_key() { s.to_uppercase() } else { s.to_string() };
            let mut v = vec![0x1b];
            v.extend_from_slice(s.as_bytes());
            return Some(v);
        }
    }

    ev.text.as_ref().filter(|t| !t.is_empty()).map(|t| t.as_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn option_symbols_are_text() {
        // Spanish ⌥2 = @, ⌥º = \\, German ⌥L = @, ⌥5 = [.
        assert!(option_symbol(Some("@"), Some("2")));
        assert!(option_symbol(Some("\\"), Some("º")));
        assert!(option_symbol(Some("@"), Some("l")));
        assert!(option_symbol(Some("["), Some("5")));
        // US layout: ⌥B = ∫, ⌥F = ƒ stay Meta; so does a key giving itself.
        assert!(!option_symbol(Some("∫"), Some("b")));
        assert!(!option_symbol(Some("ƒ"), Some("f")));
        assert!(!option_symbol(Some("b"), Some("b")));
        assert!(!option_symbol(None, Some("n")));
    }

    #[test]
    fn shift_enter() {
        let shift = ModifiersState::SHIFT;
        let kitty = KeyModes { kitty: true, ..Default::default() };
        // The program asked for the kitty protocol: its own sequence.
        assert_eq!(kitty_bytes(&NamedKey::Enter, modifier_param(shift), kitty), Some(b"\x1b[13;2u".to_vec()));
        assert_eq!(kitty_bytes(&NamedKey::Tab, modifier_param(ModifiersState::CONTROL), kitty), Some(b"\x1b[9;5u".to_vec()));
        // Plain keys and other programs: as before.
        assert_eq!(kitty_bytes(&NamedKey::Enter, 1, kitty), None);
        assert_eq!(kitty_bytes(&NamedKey::Enter, modifier_param(shift), KeyModes::default()), None);
        assert_eq!(kitty_bytes(&NamedKey::ArrowUp, modifier_param(shift), kitty), None);
        // Without it: ESC CR to a coding agent, CR to anything else.
        let agent = KeyModes { agent: true, ..Default::default() };
        assert_eq!(enter_bytes(false, true, agent), b"\x1b\r");
        assert_eq!(enter_bytes(false, true, KeyModes::default()), b"\r");
        assert_eq!(enter_bytes(false, false, agent), b"\r");
        assert_eq!(enter_bytes(true, false, KeyModes::default()), b"\x1b\r");
    }
}
