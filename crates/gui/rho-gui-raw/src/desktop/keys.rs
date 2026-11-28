//! A desktop's keys as the app hears them: each physical key by its Linux
//! evdev code, pressed and released, whatever the layout. The host's
//! compositor turns codes into the app's keys with its own keymap.
//!
//! The frame sees a key first. One it takes (`escape`, `ctrl-shift-;`)
//! never reaches the widget's key-down, so the app never hears it
//! pressed; [`Held`] lets go only of what the app was told was pressed.

use std::collections::BTreeSet;

use blitz_traits::events::BlitzKeyEvent;
use keyboard_types::Code;
use rho_desktop_proto::Input;

/// evdev's `escape`: the physical `escape` (`F9`) sends it, as `escape`
/// itself is the window's.
pub const ESCAPE: u32 = 1;

/// The evdev code of a physical key, for the keys a Linux app has.
pub fn evdev(code: Code) -> Option<u32> {
    use Code::*;
    Some(match code {
        Escape => 1,
        Digit1 => 2,
        Digit2 => 3,
        Digit3 => 4,
        Digit4 => 5,
        Digit5 => 6,
        Digit6 => 7,
        Digit7 => 8,
        Digit8 => 9,
        Digit9 => 10,
        Digit0 => 11,
        Minus => 12,
        Equal => 13,
        Backspace => 14,
        Tab => 15,
        KeyQ => 16,
        KeyW => 17,
        KeyE => 18,
        KeyR => 19,
        KeyT => 20,
        KeyY => 21,
        KeyU => 22,
        KeyI => 23,
        KeyO => 24,
        KeyP => 25,
        BracketLeft => 26,
        BracketRight => 27,
        Enter => 28,
        ControlLeft => 29,
        KeyA => 30,
        KeyS => 31,
        KeyD => 32,
        KeyF => 33,
        KeyG => 34,
        KeyH => 35,
        KeyJ => 36,
        KeyK => 37,
        KeyL => 38,
        Semicolon => 39,
        Quote => 40,
        Backquote => 41,
        ShiftLeft => 42,
        Backslash => 43,
        KeyZ => 44,
        KeyX => 45,
        KeyC => 46,
        KeyV => 47,
        KeyB => 48,
        KeyN => 49,
        KeyM => 50,
        Comma => 51,
        Period => 52,
        Slash => 53,
        ShiftRight => 54,
        NumpadMultiply => 55,
        AltLeft => 56,
        Space => 57,
        CapsLock => 58,
        F1 => 59,
        F2 => 60,
        F3 => 61,
        F4 => 62,
        F5 => 63,
        F6 => 64,
        F7 => 65,
        F8 => 66,
        F9 => 67,
        F10 => 68,
        NumLock => 69,
        ScrollLock => 70,
        Numpad7 => 71,
        Numpad8 => 72,
        Numpad9 => 73,
        NumpadSubtract => 74,
        Numpad4 => 75,
        Numpad5 => 76,
        Numpad6 => 77,
        NumpadAdd => 78,
        Numpad1 => 79,
        Numpad2 => 80,
        Numpad3 => 81,
        Numpad0 => 82,
        NumpadDecimal => 83,
        IntlBackslash => 86,
        F11 => 87,
        F12 => 88,
        NumpadEnter => 96,
        ControlRight => 97,
        NumpadDivide => 98,
        PrintScreen => 99,
        AltRight => 100,
        Home => 102,
        ArrowUp => 103,
        PageUp => 104,
        ArrowLeft => 105,
        ArrowRight => 106,
        End => 107,
        ArrowDown => 108,
        PageDown => 109,
        Insert => 110,
        Delete => 111,
        NumpadEqual => 117,
        Pause => 119,
        MetaLeft => 125,
        MetaRight => 126,
        ContextMenu => 127,
        F13 => 183,
        F14 => 184,
        F15 => 185,
        F16 => 186,
        F17 => 187,
        F18 => 188,
        F19 => 189,
        F20 => 190,
        F21 => 191,
        F22 => 192,
        F23 => 193,
        F24 => 194,
        _ => return None,
    })
}

/// The keys the app has been told are down.
#[derive(Default)]
pub struct Held(BTreeSet<u32>);

impl Held {
    /// A key-down the frame left to the place. The app repeats a held key
    /// itself, so a repeat says nothing new.
    pub fn down(&mut self, event: &BlitzKeyEvent) -> Option<Input> {
        if event.is_auto_repeating || event.is_composing {
            return None;
        }
        let code = evdev(event.code)?;
        self.0.insert(code).then_some(Input::Physical {
            code,
            pressed: true,
        })
    }

    /// A key-up, which the frame never takes: only a key the app heard
    /// pressed is released.
    pub fn up(&mut self, event: &BlitzKeyEvent) -> Option<Input> {
        let code = evdev(event.code)?;
        self.0.remove(&code).then_some(Input::Physical {
            code,
            pressed: false,
        })
    }

    /// Lets go of everything, as the app is told by `Input::ReleaseAll`.
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use blitz_traits::events::{BlitzKeyEvent, KeyState};
    use keyboard_types::{Code, Key, Location, Modifiers, NamedKey};

    use super::*;

    fn event(code: Code, state: KeyState, repeat: bool) -> BlitzKeyEvent {
        BlitzKeyEvent {
            key: Key::Named(NamedKey::Unidentified),
            code,
            modifiers: Modifiers::empty(),
            location: Location::Standard,
            is_auto_repeating: repeat,
            is_composing: false,
            state,
            text: None,
        }
    }

    fn press(code: u32) -> Option<Input> {
        Some(Input::Physical {
            code,
            pressed: true,
        })
    }

    fn release(code: u32) -> Option<Input> {
        Some(Input::Physical {
            code,
            pressed: false,
        })
    }

    /// The codes are evdev's (linux/input-event-codes.h), checked at the
    /// ends of each run the table steps through.
    #[test]
    fn codes_are_evdev() {
        for (code, evdev_code) in [
            (Code::Escape, 1),
            (Code::Digit0, 11),
            (Code::KeyQ, 16),
            (Code::KeyP, 25),
            (Code::KeyA, 30),
            (Code::KeyL, 38),
            (Code::KeyZ, 44),
            (Code::KeyM, 50),
            (Code::F10, 68),
            (Code::F11, 87),
            (Code::ArrowUp, 103),
            (Code::Delete, 111),
            (Code::MetaLeft, 125),
            (Code::F24, 194),
        ] {
            assert_eq!(evdev(code), Some(evdev_code), "{code:?}");
        }
    }

    /// `ctrl-shift-;` opens `Commands`: the app hears the modifiers it
    /// cannot act on alone, never the `;`, and is let go of what it held.
    #[test]
    fn a_key_the_window_takes_never_reaches_the_app() {
        let mut held = Held::default();
        assert_eq!(
            held.down(&event(Code::ControlLeft, KeyState::Pressed, false)),
            press(29)
        );
        // No key-down for `;`: the frame took it. Its key-up still comes.
        assert_eq!(
            held.up(&event(Code::Semicolon, KeyState::Released, false)),
            None
        );
        assert_eq!(
            held.up(&event(Code::ControlLeft, KeyState::Released, false)),
            release(29)
        );
    }

    #[test]
    fn a_held_key_is_pressed_once_and_released_once() {
        let mut held = Held::default();
        assert_eq!(
            held.down(&event(Code::KeyA, KeyState::Pressed, false)),
            press(30)
        );
        assert_eq!(held.down(&event(Code::KeyA, KeyState::Pressed, true)), None);
        assert_eq!(
            held.up(&event(Code::KeyA, KeyState::Released, false)),
            release(30)
        );
        assert_eq!(held.up(&event(Code::KeyA, KeyState::Released, false)), None);
        // After the app let go of everything, nothing is left to release.
        assert_eq!(
            held.down(&event(Code::KeyK, KeyState::Pressed, false)),
            press(37)
        );
        held.clear();
        assert_eq!(held.up(&event(Code::KeyK, KeyState::Released, false)), None);
    }
}
