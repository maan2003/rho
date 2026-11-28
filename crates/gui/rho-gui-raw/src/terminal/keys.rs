//! A key as a terminal hears it, and the keys of a terminal in `NOR`.
//!
//! In `INS` the frame passes every key it does not keep (`rho_gui_frame::
//! keys`), and every one goes to the pty as a [`TermKeystroke`] in gpui's
//! vocabulary, which the host encodes against the terminal's live modes.
//! The physical `escape` ([`os::PHYSICAL_ESCAPE`]) is the guest's escape.

use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::NamedKey;
use dioxus_native::prelude::{Key, Modifiers};
use rho_gui_frame::keys::os;
use rho_terminal::protocol::TermKeystroke;

/// What a key typed into a terminal sends; `None` for a key the pty has
/// no use for, such as a modifier alone, and for the `super` chords,
/// which are the desktop's.
pub fn keystroke(key: &Key, modifiers: Modifiers) -> Option<TermKeystroke> {
    if modifiers.contains(Modifiers::META) {
        return None;
    }
    let ctrl = modifiers.contains(Modifiers::CONTROL);
    let alt = modifiers.contains(Modifiers::ALT);
    let shift = modifiers.contains(Modifiers::SHIFT);
    let (name, key_char) = match key {
        Key::Character(text) => {
            let name = if text == " " {
                "space".to_owned()
            } else {
                text.to_lowercase()
            };
            // With ctrl or alt the host encodes the key; a ctrl chord it
            // has no encoding for types nothing rather than its letter.
            let key_char = (!ctrl && !alt).then(|| text.clone());
            (name, key_char)
        }
        Key::Named(named) if *named == os::PHYSICAL_ESCAPE => ("escape".to_owned(), None),
        Key::Named(named) => (named_key(*named)?.to_owned(), None),
    };
    Some(TermKeystroke {
        key: name,
        ctrl,
        alt,
        shift,
        key_char,
    })
}

fn named_key(named: NamedKey) -> Option<&'static str> {
    Some(match named {
        NamedKey::Enter => "enter",
        NamedKey::Tab => "tab",
        NamedKey::Backspace => "backspace",
        NamedKey::Escape => "escape",
        NamedKey::ArrowUp => "up",
        NamedKey::ArrowDown => "down",
        NamedKey::ArrowLeft => "left",
        NamedKey::ArrowRight => "right",
        NamedKey::Home => "home",
        NamedKey::End => "end",
        NamedKey::PageUp => "pageup",
        NamedKey::PageDown => "pagedown",
        NamedKey::Insert => "insert",
        NamedKey::Delete => "delete",
        NamedKey::F1 => "f1",
        NamedKey::F2 => "f2",
        NamedKey::F3 => "f3",
        NamedKey::F4 => "f4",
        NamedKey::F5 => "f5",
        NamedKey::F6 => "f6",
        NamedKey::F7 => "f7",
        NamedKey::F8 => "f8",
        NamedKey::F10 => "f10",
        NamedKey::F11 => "f11",
        NamedKey::F12 => "f12",
        NamedKey::F13 => "f13",
        NamedKey::F14 => "f14",
        NamedKey::F15 => "f15",
        NamedKey::F17 => "f17",
        NamedKey::F18 => "f18",
        NamedKey::F19 => "f19",
        _ => return None,
    })
}

/// `ctrl-shift-v`: the one chord of the terminal's own while typing,
/// which no program in it sees.
pub fn is_paste(key: &Key, modifiers: Modifiers) -> bool {
    matches!(key, Key::Character(c) if c.eq_ignore_ascii_case("v"))
        && modifiers.contains(Modifiers::CONTROL | Modifiers::SHIFT)
        && !modifiers.contains(Modifiers::ALT)
}

/// What a key does to a terminal in `NOR`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    /// `i` or `a`: type again, on the live screen.
    Type,
    /// Lines up (positive) or down through the scrollback.
    Scroll(isize),
    /// Half the screen up (`ctrl-u`, positive) or down (`ctrl-d`).
    HalfPage(isize),
    /// `g` then `g`: the oldest line kept.
    Oldest,
    /// `G`: the live screen.
    Live,
    /// The first `g` of `gg`.
    Prefix,
    /// A key a terminal in `NOR` takes and does nothing with, such as
    /// `enter`, so it reaches nothing else.
    Nothing,
}

/// The terminal's own keys in `NOR`; `None` for a key that is not one of
/// them. `after_g` says the key before was a lone `g`.
pub fn reading(key: &Key, modifiers: Modifiers, after_g: bool) -> Option<Reading> {
    let ctrl = modifiers.contains(Modifiers::CONTROL);
    if modifiers.contains(Modifiers::ALT) || modifiers.contains(Modifiers::META) {
        return None;
    }
    Some(match key {
        Key::Character(c) if ctrl => match c.as_str() {
            "d" => Reading::HalfPage(-1),
            "u" => Reading::HalfPage(1),
            _ => return None,
        },
        Key::Character(c) => match c.as_str() {
            "g" if after_g => Reading::Oldest,
            "g" => Reading::Prefix,
            "i" | "a" => Reading::Type,
            "j" => Reading::Scroll(-1),
            "k" => Reading::Scroll(1),
            "G" => Reading::Live,
            _ => return None,
        },
        Key::Named(NamedKey::ArrowDown) => Reading::Scroll(-1),
        Key::Named(NamedKey::ArrowUp) => Reading::Scroll(1),
        Key::Named(NamedKey::PageDown) => Reading::HalfPage(-2),
        Key::Named(NamedKey::PageUp) => Reading::HalfPage(2),
        Key::Named(NamedKey::Home) => Reading::Oldest,
        Key::Named(NamedKey::End) => Reading::Live,
        Key::Named(NamedKey::Enter) => Reading::Nothing,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(c: &str) -> Key {
        Key::Character(c.to_owned())
    }

    fn sent(key: &Key, modifiers: Modifiers) -> (String, bool, bool, bool, Option<String>) {
        let k = keystroke(key, modifiers).expect("a key the pty hears");
        (k.key, k.ctrl, k.alt, k.shift, k.key_char)
    }

    #[test]
    fn letters_type_themselves_and_chords_leave_the_encoding_to_the_host() {
        assert_eq!(
            sent(&ch("a"), Modifiers::empty()),
            ("a".into(), false, false, false, Some("a".into()))
        );
        // Shifted: gpui's key name stays lower case; the text is upper.
        assert_eq!(
            sent(&ch("A"), Modifiers::SHIFT),
            ("a".into(), false, false, true, Some("A".into()))
        );
        // ctrl-c is ^C on the host, never the letter c.
        assert_eq!(
            sent(&ch("c"), Modifiers::CONTROL),
            ("c".into(), true, false, false, None)
        );
        assert_eq!(
            sent(&ch("x"), Modifiers::ALT),
            ("x".into(), false, true, false, None)
        );
        assert_eq!(
            sent(&ch(" "), Modifiers::empty()),
            ("space".into(), false, false, false, Some(" ".into()))
        );
    }

    #[test]
    fn the_physical_escape_is_the_guests_escape() {
        assert_eq!(
            sent(&Key::Named(os::PHYSICAL_ESCAPE), Modifiers::empty()),
            ("escape".into(), false, false, false, None)
        );
        assert_eq!(
            sent(&Key::Named(NamedKey::ArrowUp), Modifiers::SHIFT),
            ("up".into(), false, false, true, None)
        );
        assert_eq!(sent(&Key::Named(NamedKey::F5), Modifiers::empty()).0, "f5");
    }

    #[test]
    fn modifiers_alone_and_super_chords_send_nothing() {
        assert_eq!(
            keystroke(&Key::Named(NamedKey::Shift), Modifiers::SHIFT),
            None
        );
        assert_eq!(keystroke(&ch("c"), Modifiers::META), None);
    }

    #[test]
    fn ctrl_shift_v_pastes_and_ctrl_v_is_the_programs() {
        let ctrl_shift = Modifiers::CONTROL | Modifiers::SHIFT;
        assert!(is_paste(&ch("V"), ctrl_shift));
        assert!(!is_paste(&ch("v"), Modifiers::CONTROL));
        assert!(!is_paste(&ch("V"), Modifiers::SHIFT));
        assert!(!is_paste(&ch("V"), ctrl_shift | Modifiers::ALT));
    }

    #[test]
    fn reading_keys() {
        let none = Modifiers::empty();
        assert_eq!(reading(&ch("g"), none, false), Some(Reading::Prefix));
        assert_eq!(reading(&ch("g"), none, true), Some(Reading::Oldest));
        assert_eq!(
            reading(&ch("G"), Modifiers::SHIFT, true),
            Some(Reading::Live)
        );
        assert_eq!(reading(&ch("k"), none, false), Some(Reading::Scroll(1)));
        assert_eq!(reading(&ch("j"), none, false), Some(Reading::Scroll(-1)));
        assert_eq!(
            reading(&ch("u"), Modifiers::CONTROL, false),
            Some(Reading::HalfPage(1))
        );
        assert_eq!(
            reading(&ch("d"), Modifiers::CONTROL, false),
            Some(Reading::HalfPage(-1))
        );
        assert_eq!(reading(&ch("i"), none, false), Some(Reading::Type));
        // The window's keys are not the terminal's.
        assert_eq!(reading(&ch("x"), none, false), None);
        assert_eq!(reading(&ch("j"), Modifiers::CONTROL, false), None);
    }
}
