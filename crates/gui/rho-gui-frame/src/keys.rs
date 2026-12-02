//! Which keys are the frame's (`window.Screen`, `window.raw places share
//! one dual-escape model`).
//!
//! On a place with a strip of attached panes (a thread with its
//! terminals and desktops), `alt-h` and `alt-l` slide between its column
//! and its panes in every mode, a live guest's `INS` too (`window.raw
//! places share one dual-escape model`). Beside them `alt-n` (`new
//! thread`) works the same way everywhere, strip or not.
//!
//! In `NOR` the frame takes `space` (the silent prefix), `:`, `q`, `tab`,
//! `ctrl-j` and `ctrl-shift-j`; after `space` it takes `f` (`Places`),
//! `j` and `J` (deal, close and deal), and any other letter a command is
//! bound to (`space d` runs the command whose keys are `space d`). Every
//! other key goes to the screen in view.
//!
//! In `MOCK` the keys go to a `chat.Mock`'s control as a browser's do, no
//! Helix key among them and `tab` the mock's own; the frame takes `escape`
//! (to `NOR`) and the keys it takes in `INS` from an editor
//! (`window.raw places share one dual-escape model`).
//!
//! In `INS` the keys are typed into the screen: the frame takes only
//! `escape` (to `NOR`), the [`os`] gestures, `ctrl-shift-;` (`Commands`),
//! `alt-n` (`new thread`), and, while the user writes in an editor,
//! `ctrl-j`, `ctrl-shift-j` and `ctrl-shift-backspace` (close); those work
//! in `NOR` too. A raw place's live input sends those last three to its
//! guest, as rho-gui did. The rest goes to the screen, and a key it passes
//! reaches the focused element's default action, such as an editor typing
//! it. After an editor's `ctrl-v` in `INS`, or a key that waits for
//! another in `NOR`, the next key is none of the frame's: it goes to the
//! screen ([`NextKey`]).

use std::cell::Cell;
use std::rc::Rc;

use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::NamedKey;
use dioxus_native::prelude::dioxus_vdom::provide_root_context;
use dioxus_native::prelude::{Key, Modifiers, try_consume_context};

/// Where the keys go on the screen in view: what the status bar's mode
/// word says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// The keys move through the screen and reach the window's own.
    #[default]
    Normal,
    /// The keys are typed into the screen.
    Insert,
    /// The keys go to a `chat.Mock`'s control, as a browser types: no Helix
    /// key, and `tab` moves inside the mock. Its word is never `INS`, so a
    /// mock cannot pass for one of rho's own prompts.
    Mock,
}

impl Mode {
    pub fn word(self) -> &'static str {
        match self {
            Self::Normal => "NOR",
            Self::Insert => "INS",
            Self::Mock => "MOCK",
        }
    }

    /// Whether the keys are typed into the screen, as an editor's or a
    /// mock's: the frame takes only its few chords then.
    pub fn typing(self) -> bool {
        matches!(self, Self::Insert | Self::Mock)
    }
}

/// Whose the next key is, when an editor asked for it whole.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Next {
    /// The frame takes its own keys first, as ever.
    #[default]
    Any,
    /// `ctrl-v` while writing: the editor types it as itself, even
    /// `escape` or `ctrl-j`, as rho-gui's `vim::PushLiteral` took it.
    Literal,
    /// `ctrl-r` while writing: the editor types the register it names;
    /// `escape` only stops it, as rho-gui's `vim::PushRegister` took it.
    Register,
    /// A key in `NOR` that waits for another (`f`, `g`, `mi`): the
    /// editor's, even `space`, `:`, `q` or `tab`, as rho-gui's pending vim
    /// operator took it.
    Awaited,
}

/// The window's [`Next`]: the editor that took the key sets it, and the
/// frame hands the next key to the screen, or the prompt's line, while it
/// is set.
#[derive(Clone, Default)]
pub struct NextKey(Rc<Cell<Next>>);

impl NextKey {
    /// The window's, made by the first to ask for it.
    pub fn of_window() -> Self {
        try_consume_context().unwrap_or_else(|| provide_root_context(Self::default()))
    }

    pub fn get(&self) -> Next {
        self.0.get()
    }

    pub fn set(&self, next: Next) {
        self.0.set(next);
    }

    /// What it was; it is [`Next::Any`] again.
    pub fn take(&self) -> Next {
        self.0.replace(Next::Any)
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
    /// `alt-n`, anywhere, a live guest's typing too: a blank new thread.
    NewThread,
    /// `alt-h` on a strip: one pane to the left, the column at the end.
    SlideLeft,
    /// `alt-l` on a strip: one pane to the right.
    SlideRight,
    /// Not the frame's: the screen in view gets it.
    Screen,
}

/// What the frame knows of the screen in view when it routes a key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Where {
    pub(crate) mode: Mode,
    /// A raw place's live input: the screen in view is one
    /// ([`crate::Behaviour::live`]) and in `INS`.
    pub(crate) live: bool,
    /// `space` came before this key in `NOR`.
    pub(crate) armed: bool,
    /// The place in view has panes attached beside it, so `alt-h` and
    /// `alt-l` slide; elsewhere they are the screen's.
    pub(crate) strip: bool,
}

/// Where `key` goes.
pub(crate) fn route(at: Where, key: &Key, modifiers: Modifiers) -> Route {
    let Where {
        mode,
        live,
        armed,
        strip,
    } = at;
    let ctrl = modifiers.contains(Modifiers::CONTROL);
    let shift = modifiers.contains(Modifiers::SHIFT);
    let alt = modifiers.contains(Modifiers::ALT);
    match key {
        Key::Character(c) if alt && !ctrl && strip && c.eq_ignore_ascii_case("h") => {
            return Route::SlideLeft;
        }
        Key::Character(c) if alt && !ctrl && strip && c.eq_ignore_ascii_case("l") => {
            return Route::SlideRight;
        }
        Key::Character(c) if alt && !ctrl && c.eq_ignore_ascii_case("n") => {
            return Route::NewThread;
        }
        Key::Named(named) if *named == os::SPACE_J => return Route::Deal,
        Key::Named(named) if *named == os::SPACE_SHIFT_J => return Route::CloseAndDeal,
        Key::Character(c) if ctrl && shift && (c == ";" || c == ":") => return Route::Commands,
        Key::Character(c) if ctrl && !alt && !live && c.eq_ignore_ascii_case("j") => {
            return if shift {
                Route::CloseAndDeal
            } else {
                Route::Deal
            };
        }
        Key::Named(NamedKey::Backspace) if ctrl && shift && !live => return Route::Close,
        _ => {}
    }
    if mode.typing() {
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

    /// A screen with no strip beside it.
    fn at(mode: Mode, live: bool, armed: bool) -> Where {
        Where {
            mode,
            live,
            armed,
            strip: false,
        }
    }

    /// `alt-h` and `alt-l` slide along a strip from every mode, a live
    /// guest's typing and a pending `space` too; where nothing is
    /// attached they are the screen's, and `ctrl-alt-h` is never a slide.
    #[test]
    fn alt_h_and_alt_l_slide_along_a_strip_in_every_mode() {
        let alt = Modifiers::ALT;
        for (mode, live, armed) in [
            (Mode::Normal, false, false),
            (Mode::Normal, false, true),
            (Mode::Insert, false, false),
            (Mode::Insert, true, false),
            (Mode::Mock, false, false),
        ] {
            let on_strip = Where {
                mode,
                live,
                armed,
                strip: true,
            };
            assert_eq!(
                route(on_strip, &ch("h"), alt),
                Route::SlideLeft,
                "{on_strip:?}"
            );
            assert_eq!(
                route(on_strip, &ch("l"), alt),
                Route::SlideRight,
                "{on_strip:?}"
            );
            let bare = Where {
                strip: false,
                ..on_strip
            };
            assert_ne!(route(bare, &ch("l"), alt), Route::SlideRight, "{bare:?}");
            assert_ne!(
                route(on_strip, &ch("h"), alt | Modifiers::CONTROL),
                Route::SlideLeft
            );
        }
        // Without `alt` the letters are what they always were.
        let typing = Where {
            mode: Mode::Insert,
            live: true,
            armed: false,
            strip: true,
        };
        assert_eq!(route(typing, &ch("l"), Modifiers::empty()), Route::Screen);
    }

    /// `alt-n` opens a new thread from every mode, a live guest's typing,
    /// a mock and a pending `space` too, with or without a strip; `n`
    /// alone is the screen's, `ctrl-alt-n` is never the window's, and the
    /// old `ctrl-alt-m` is a key like any other.
    #[test]
    fn alt_n_opens_a_new_thread_from_every_mode() {
        for (mode, live, armed) in [
            (Mode::Normal, false, false),
            (Mode::Normal, false, true),
            (Mode::Insert, false, false),
            (Mode::Insert, true, false),
            (Mode::Mock, false, false),
        ] {
            for strip in [false, true] {
                let here = Where {
                    mode,
                    live,
                    armed,
                    strip,
                };
                assert_eq!(
                    route(here, &ch("n"), Modifiers::ALT),
                    Route::NewThread,
                    "{here:?}"
                );
                assert_ne!(
                    route(here, &ch("n"), Modifiers::ALT | Modifiers::CONTROL),
                    Route::NewThread,
                    "{here:?}"
                );
                assert_ne!(
                    route(here, &ch("m"), Modifiers::ALT | Modifiers::CONTROL),
                    Route::NewThread,
                    "{here:?}"
                );
            }
        }
        assert_eq!(
            route(at(Mode::Insert, true, false), &ch("n"), Modifiers::empty()),
            Route::Screen
        );
        // `space n` is a chord, run as the command bound to it.
        assert_eq!(
            route(at(Mode::Normal, false, true), &ch("n"), Modifiers::empty()),
            Route::Chord("n".into())
        );
    }

    #[test]
    fn typing_keeps_the_letters_the_window_binds_in_nor() {
        for c in [" ", ":", "q", "f", "j"] {
            assert_eq!(
                route(at(Mode::Insert, false, false), &ch(c), Modifiers::empty()),
                Route::Screen,
                "{c:?}"
            );
        }
        assert_eq!(
            route(
                at(Mode::Insert, false, false),
                &Key::Named(NamedKey::Tab),
                Modifiers::empty()
            ),
            Route::Screen
        );
        assert_eq!(
            route(
                at(Mode::Insert, false, false),
                &Key::Named(NamedKey::Escape),
                Modifiers::empty()
            ),
            Route::Normal
        );
    }

    /// In `MOCK` every key a browser would take is the screen's, `tab`,
    /// `shift-tab`, `space`, `i` and `q` included, so the mock's own keys
    /// stay in it; `escape` goes straight to `NOR`, where `tab` is the desk
    /// again, and the dealing chords still deal.
    #[test]
    fn a_mock_takes_every_key_but_escape_and_the_windows_chords() {
        let plain = Modifiers::empty();
        let tab = Key::Named(NamedKey::Tab);
        for (key, modifiers) in [
            (tab.clone(), plain),
            (tab.clone(), Modifiers::SHIFT),
            (ch(" "), plain),
            (ch("i"), plain),
            (ch("q"), plain),
            (ch(":"), Modifiers::SHIFT),
            (Key::Named(NamedKey::Enter), plain),
        ] {
            assert_eq!(
                route(at(Mode::Mock, false, false), &key, modifiers),
                Route::Screen,
                "{key:?} {modifiers:?}"
            );
        }
        assert_eq!(
            route(
                at(Mode::Mock, false, false),
                &Key::Named(NamedKey::Escape),
                plain
            ),
            Route::Normal
        );
        assert_eq!(
            route(at(Mode::Normal, false, false), &tab, plain),
            Route::Desk
        );
        assert_eq!(
            route(at(Mode::Mock, false, false), &ch("j"), Modifiers::CONTROL),
            Route::Deal
        );
        assert_eq!(Mode::Mock.word(), "MOCK");
    }

    #[test]
    fn the_gestures_and_commands_chord_work_while_typing() {
        let ctrl_shift = Modifiers::CONTROL | Modifiers::SHIFT;
        assert_eq!(
            route(
                at(Mode::Insert, false, false),
                &Key::Named(NamedKey::F20),
                Modifiers::empty()
            ),
            Route::Deal
        );
        assert_eq!(
            route(
                at(Mode::Insert, false, false),
                &Key::Named(NamedKey::F16),
                Modifiers::empty()
            ),
            Route::CloseAndDeal
        );
        assert_eq!(
            route(at(Mode::Insert, false, false), &ch(":"), ctrl_shift),
            Route::Commands
        );
        assert_eq!(
            route(
                at(Mode::Insert, false, false),
                &Key::Named(NamedKey::Backspace),
                ctrl_shift
            ),
            Route::Close
        );
        // The physical escape is the guest's, never the window's.
        assert_eq!(
            route(
                at(Mode::Insert, false, false),
                &Key::Named(NamedKey::F9),
                Modifiers::empty()
            ),
            Route::Screen
        );
    }

    #[test]
    fn space_is_a_prefix_whose_letters_are_commands() {
        assert_eq!(
            route(at(Mode::Normal, false, false), &ch(" "), Modifiers::empty()),
            Route::Arm
        );
        assert_eq!(
            route(at(Mode::Normal, false, true), &ch("f"), Modifiers::empty()),
            Route::Places
        );
        assert_eq!(
            route(at(Mode::Normal, false, true), &ch("j"), Modifiers::empty()),
            Route::Deal
        );
        assert_eq!(
            route(
                at(Mode::Normal, false, true),
                &Key::Named(NamedKey::Shift),
                Modifiers::SHIFT
            ),
            Route::Pending
        );
        assert_eq!(
            route(at(Mode::Normal, false, true), &ch("J"), Modifiers::SHIFT),
            Route::CloseAndDeal
        );
        assert_eq!(
            route(at(Mode::Normal, false, true), &ch("d"), Modifiers::empty()),
            Route::Chord("d".into())
        );
        assert_eq!(
            route(
                at(Mode::Normal, false, true),
                &Key::Named(NamedKey::Escape),
                Modifiers::empty()
            ),
            Route::Disarm
        );
        // Unarmed, the same letters are the screen's.
        assert_eq!(
            route(at(Mode::Normal, false, false), &ch("d"), Modifiers::empty()),
            Route::Screen
        );
        assert_eq!(
            route(at(Mode::Normal, false, false), &ch("j"), Modifiers::empty()),
            Route::Screen
        );
    }

    #[test]
    fn the_window_keys_in_nor() {
        assert_eq!(
            route(at(Mode::Normal, false, false), &ch(":"), Modifiers::SHIFT),
            Route::Commands
        );
        assert_eq!(
            route(at(Mode::Normal, false, false), &ch("q"), Modifiers::empty()),
            Route::Close
        );
        assert_eq!(
            route(
                at(Mode::Normal, false, false),
                &Key::Named(NamedKey::Tab),
                Modifiers::empty()
            ),
            Route::Desk
        );
        assert_eq!(
            route(at(Mode::Normal, false, false), &ch("j"), Modifiers::CONTROL),
            Route::Deal
        );
        assert_eq!(
            route(
                at(Mode::Normal, false, false),
                &ch("J"),
                Modifiers::CONTROL | Modifiers::SHIFT
            ),
            Route::CloseAndDeal
        );
        assert_eq!(
            route(
                at(Mode::Normal, false, false),
                &Key::Named(NamedKey::Escape),
                Modifiers::empty()
            ),
            Route::Screen
        );
    }

    #[test]
    fn writing_deals_and_closes_but_a_live_raw_place_gives_those_keys_to_its_guest() {
        let ctrl = Modifiers::CONTROL;
        let ctrl_shift = Modifiers::CONTROL | Modifiers::SHIFT;
        let backspace = Key::Named(NamedKey::Backspace);
        // Writing in an editor, as rho-gui's `!RhoLive` bindings had it.
        assert_eq!(
            route(at(Mode::Insert, false, false), &ch("j"), ctrl),
            Route::Deal
        );
        assert_eq!(
            route(at(Mode::Insert, false, false), &ch("J"), ctrl_shift),
            Route::CloseAndDeal
        );
        assert_eq!(
            route(at(Mode::Insert, false, false), &backspace, ctrl_shift),
            Route::Close
        );
        // A raw place's live input: the guest's.
        for (key, modifiers) in [
            (ch("j"), ctrl),
            (ch("J"), ctrl_shift),
            (backspace.clone(), ctrl_shift),
        ] {
            assert_eq!(
                route(at(Mode::Insert, true, false), &key, modifiers),
                Route::Screen,
                "{key:?}"
            );
        }
        // Plain `backspace` and `ctrl-backspace` delete, live or not.
        assert_eq!(
            route(at(Mode::Insert, false, false), &backspace, ctrl),
            Route::Screen
        );
        // The gestures and `Commands` reach the window from a live place.
        assert_eq!(
            route(
                at(Mode::Insert, true, false),
                &Key::Named(NamedKey::F20),
                Modifiers::empty()
            ),
            Route::Deal
        );
        assert_eq!(
            route(at(Mode::Insert, true, false), &ch(":"), ctrl_shift),
            Route::Commands
        );
        assert_eq!(
            route(
                at(Mode::Insert, true, false),
                &Key::Named(NamedKey::Escape),
                Modifiers::empty()
            ),
            Route::Normal
        );
    }
}
