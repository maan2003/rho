//! Which keys are the frame's (`window.Screen`, `window.raw places share
//! one dual-escape model`).
//!
//! In `NOR` the frame takes `space` (the silent prefix), `:`, `q`, `tab`,
//! `ctrl-j` and `ctrl-shift-j`; after `space` it takes `f` (`Places`),
//! `j` and `J` (deal, close and deal), and any other letter a command is
//! bound to (`space d` runs the command whose keys are `space d`). Every
//! other key goes to the screen in view.
//!
//! In `INS` the keys are typed into the screen: the frame takes only
//! `escape` (to `NOR`), the [`os`] gestures, `ctrl-shift-;` (`Commands`),
//! `ctrl-alt-m` (a new thread) and `ctrl-shift-backspace` (close); those
//! work in `NOR` too. The rest goes to the screen, and a
//! key it passes reaches the focused element's default action, such as a
//! textarea typing it.

use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::NamedKey;
use dioxus_native::prelude::{Key, Modifiers};

/// Where the keys go on the screen in view: what the status bar's mode
/// word says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// The keys move through the screen and reach the window's own.
    #[default]
    Normal,
    /// The keys are typed into the screen.
    Insert,
}

impl Mode {
    pub fn word(self) -> &'static str {
        match self {
            Self::Normal => "NOR",
            Self::Insert => "INS",
        }
    }
}

/// What a screen did with a key the frame passed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keyed {
    /// The screen acted on it: the frame stops it, and no default action
    /// (such as typing it) follows.
    Handled,
    /// Not the screen's: its default action, if any, goes ahead.
    Passed,
}

/// The gestures the OS keyboard layer (`keyd`) turns into function keys
/// nothing types, so they reach the window even while a raw place takes
/// every key. The one table that says which key each gesture arrives as.
pub mod os {
    use super::NamedKey;

    /// `space-j` held: deal the next card.
    pub const SPACE_J: NamedKey = NamedKey::F20;
    /// `space-shift-j` held: close the screen and deal.
    pub const SPACE_SHIFT_J: NamedKey = NamedKey::F16;
    /// The physical `escape` key; a tapped `capslock` is the `escape` rho
    /// sees. A raw place sends it to its guest as a literal `escape`; the
    /// frame passes it to the screen as it is.
    pub const PHYSICAL_ESCAPE: NamedKey = NamedKey::F9;
}

/// What the frame makes of a key before the screen sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// `space` in `NOR`: the next key is a chord.
    Arm,
    /// A key after `space` the prefix does not bind, or `escape`: nothing.
    Disarm,
    /// A modifier alone after `space`, as `shift` before `J`: still armed.
    Pending,
    /// `space` then this key: the command bound to `space <key>`.
    Chord(String),
    Places,
    Commands,
    Close,
    Deal,
    CloseAndDeal,
    /// `tab`: the desk, and from the desk the place before it.
    Desk,
    /// `escape` in `INS`.
    Normal,
    /// `ctrl-alt-m`, anywhere: a blank new-thread draft.
    NewThread,
    /// Not the frame's: the screen in view gets it.
    Screen,
}

pub(crate) fn route(mode: Mode, armed: bool, key: &Key, modifiers: Modifiers) -> Route {
    let ctrl = modifiers.contains(Modifiers::CONTROL);
    let shift = modifiers.contains(Modifiers::SHIFT);
    let alt = modifiers.contains(Modifiers::ALT);
    match key {
        Key::Named(named) if *named == os::SPACE_J => return Route::Deal,
        Key::Named(named) if *named == os::SPACE_SHIFT_J => return Route::CloseAndDeal,
        Key::Character(c) if ctrl && shift && (c == ";" || c == ":") => return Route::Commands,
        Key::Named(NamedKey::Backspace) if ctrl && shift => return Route::Close,
        Key::Character(c) if ctrl && alt && c.eq_ignore_ascii_case("m") => return Route::NewThread,
        _ => {}
    }
    if mode == Mode::Insert {
        return match key {
            Key::Named(NamedKey::Escape) => Route::Normal,
            _ => Route::Screen,
        };
    }
    if armed {
        return match key {
            Key::Named(NamedKey::Shift) => Route::Pending,
            Key::Character(c) if !ctrl => match c.as_str() {
                "f" => Route::Places,
                "j" => Route::Deal,
                "J" => Route::CloseAndDeal,
                " " => Route::Disarm,
                _ => Route::Chord(c.clone()),
            },
            _ => Route::Disarm,
        };
    }
    match key {
        Key::Character(c) if ctrl && c.eq_ignore_ascii_case("j") => {
            if shift {
                Route::CloseAndDeal
            } else {
                Route::Deal
            }
        }
        Key::Character(c) if !ctrl => match c.as_str() {
            " " => Route::Arm,
            ":" => Route::Commands,
            "q" => Route::Close,
            _ => Route::Screen,
        },
        Key::Named(NamedKey::Tab) if !ctrl && !shift => Route::Desk,
        _ => Route::Screen,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(c: &str) -> Key {
        Key::Character(c.to_owned())
    }

    #[test]
    fn typing_keeps_the_letters_the_window_binds_in_nor() {
        for c in [" ", ":", "q", "f", "j"] {
            assert_eq!(
                route(Mode::Insert, false, &ch(c), Modifiers::empty()),
                Route::Screen,
                "{c:?}"
            );
        }
        assert_eq!(
            route(
                Mode::Insert,
                false,
                &Key::Named(NamedKey::Tab),
                Modifiers::empty()
            ),
            Route::Screen
        );
        assert_eq!(
            route(
                Mode::Insert,
                false,
                &Key::Named(NamedKey::Escape),
                Modifiers::empty()
            ),
            Route::Normal
        );
    }

    #[test]
    fn the_gestures_and_commands_chord_work_while_typing() {
        let ctrl_shift = Modifiers::CONTROL | Modifiers::SHIFT;
        assert_eq!(
            route(
                Mode::Insert,
                false,
                &Key::Named(NamedKey::F20),
                Modifiers::empty()
            ),
            Route::Deal
        );
        assert_eq!(
            route(
                Mode::Insert,
                false,
                &Key::Named(NamedKey::F16),
                Modifiers::empty()
            ),
            Route::CloseAndDeal
        );
        assert_eq!(
            route(Mode::Insert, false, &ch(":"), ctrl_shift),
            Route::Commands
        );
        assert_eq!(
            route(
                Mode::Insert,
                false,
                &Key::Named(NamedKey::Backspace),
                ctrl_shift
            ),
            Route::Close
        );
        assert_eq!(
            route(
                Mode::Insert,
                false,
                &ch("m"),
                Modifiers::CONTROL | Modifiers::ALT
            ),
            Route::NewThread
        );
        // The physical escape is the guest's, never the window's.
        assert_eq!(
            route(
                Mode::Insert,
                false,
                &Key::Named(NamedKey::F9),
                Modifiers::empty()
            ),
            Route::Screen
        );
    }

    #[test]
    fn space_is_a_prefix_whose_letters_are_commands() {
        assert_eq!(
            route(Mode::Normal, false, &ch(" "), Modifiers::empty()),
            Route::Arm
        );
        assert_eq!(
            route(Mode::Normal, true, &ch("f"), Modifiers::empty()),
            Route::Places
        );
        assert_eq!(
            route(Mode::Normal, true, &ch("j"), Modifiers::empty()),
            Route::Deal
        );
        assert_eq!(
            route(
                Mode::Normal,
                true,
                &Key::Named(NamedKey::Shift),
                Modifiers::SHIFT
            ),
            Route::Pending
        );
        assert_eq!(
            route(Mode::Normal, true, &ch("J"), Modifiers::SHIFT),
            Route::CloseAndDeal
        );
        assert_eq!(
            route(Mode::Normal, true, &ch("d"), Modifiers::empty()),
            Route::Chord("d".into())
        );
        assert_eq!(
            route(
                Mode::Normal,
                true,
                &Key::Named(NamedKey::Escape),
                Modifiers::empty()
            ),
            Route::Disarm
        );
        // Unarmed, the same letters are the screen's.
        assert_eq!(
            route(Mode::Normal, false, &ch("d"), Modifiers::empty()),
            Route::Screen
        );
        assert_eq!(
            route(Mode::Normal, false, &ch("j"), Modifiers::empty()),
            Route::Screen
        );
    }

    #[test]
    fn the_window_keys_in_nor() {
        assert_eq!(
            route(Mode::Normal, false, &ch(":"), Modifiers::SHIFT),
            Route::Commands
        );
        assert_eq!(
            route(Mode::Normal, false, &ch("q"), Modifiers::empty()),
            Route::Close
        );
        assert_eq!(
            route(
                Mode::Normal,
                false,
                &Key::Named(NamedKey::Tab),
                Modifiers::empty()
            ),
            Route::Desk
        );
        assert_eq!(
            route(Mode::Normal, false, &ch("j"), Modifiers::CONTROL),
            Route::Deal
        );
        assert_eq!(
            route(
                Mode::Normal,
                false,
                &ch("J"),
                Modifiers::CONTROL | Modifiers::SHIFT
            ),
            Route::CloseAndDeal
        );
        assert_eq!(
            route(
                Mode::Normal,
                false,
                &Key::Named(NamedKey::Escape),
                Modifiers::empty()
            ),
            Route::Screen
        );
    }
}
