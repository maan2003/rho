//! Macros, as Zed's Helix mode gave rho-gui: `Q` and a key starts
//! recording the keys typed after it under that key, until `Q` again; `@`
//! and the key types them again, and `@@` what was replayed last. `q`
//! stays the frame's `close`.
//!
//! A replay types the keys as the window would: each goes to the node
//! with the focus as a key event of its own, one per tick, so the screens
//! act on one before the next comes, and typing in `INS` reaches the
//! editor as it did.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use blitz_traits::events::{BlitzKeyEvent, DomEvent, DomEventData, EventDispatchSource, KeyState};
use dioxus_native::NodeHandle;
use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::{
    Code, Key, Location, Modifiers, NamedKey,
};
use dioxus_native::prelude::*;

/// How long a replay waits between keys: a frame, so that what a key
/// changed (the focus, a mode) is in place for the next.
const BETWEEN_KEYS: Duration = Duration::from_millis(16);

/// A key as it was typed.
#[derive(Clone, Debug)]
pub(crate) struct Typed {
    key: Key,
    code: Code,
    modifiers: Modifiers,
    location: Location,
}

impl Typed {
    fn of(key: &KeyboardData) -> Self {
        Self {
            key: key.key(),
            code: key.code(),
            modifiers: key.modifiers(),
            location: key.location(),
        }
    }

    fn event(&self) -> BlitzKeyEvent {
        let text = match &self.key {
            Key::Character(c) => Some(c.as_str().into()),
            _ => None,
        };
        BlitzKeyEvent {
            key: self.key.clone(),
            code: self.code,
            modifiers: self.modifiers,
            location: self.location,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Pressed,
            text,
        }
    }
}

/// What the key after `Q` or `@` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Waiting {
    /// `Q`: the register to record into.
    Record,
    /// `@`: the register to replay; `@` again for the last replayed.
    Replay,
}

/// The window's macros.
#[derive(Default)]
pub(crate) struct Macros {
    /// The register being recorded into, and the keys so far.
    recording: Option<(char, Vec<Typed>)>,
    recorded: HashMap<char, Rc<[Typed]>>,
    last_replayed: Option<char>,
    waiting: Option<Waiting>,
    /// Keys a replay types are not recorded again.
    replaying: bool,
}

/// What [`Macros::named`] made of the key after `Q` or `@`.
pub(crate) enum Named {
    /// Recording starts, into [`Macros::recording`].
    Recording,
    /// These keys go again.
    Replay(Rc<[Typed]>),
    /// Nothing to replay under the key.
    Empty(char),
    /// `@` typed by a replay: not replayed.
    Nested,
    /// A modifier alone, as `shift` before `A`: still waiting.
    Still,
    /// The key named no register: the wait ends.
    Nothing,
}

/// Whether `key` is a modifier alone, which names nothing yet.
fn modifier(key: &Key) -> bool {
    matches!(
        key,
        Key::Named(
            NamedKey::Shift
                | NamedKey::Control
                | NamedKey::Alt
                | NamedKey::AltGraph
                | NamedKey::Meta
                | NamedKey::CapsLock
        )
    )
}

impl Macros {
    /// Records `key`, typed by the user, while recording.
    pub(crate) fn typed(&mut self, key: &KeyboardData) {
        if self.replaying {
            return;
        }
        if let Some((_, keys)) = &mut self.recording
            && !modifier(&key.key())
        {
            keys.push(Typed::of(key));
        }
    }

    /// Whether a key waits to name a register.
    pub(crate) fn waiting(&self) -> bool {
        self.waiting.is_some()
    }

    /// `Q` (not `@`): stops a recording, without the `Q` itself; otherwise
    /// waits for the key naming the register. Returns the register a
    /// recording stopped into.
    pub(crate) fn toggle(&mut self) -> Option<char> {
        match self.recording.take() {
            Some((register, mut keys)) => {
                keys.pop();
                self.recorded.insert(register, keys.into());
                Some(register)
            }
            None => {
                self.waiting = Some(Waiting::Record);
                None
            }
        }
    }

    /// `@`: waits for the key naming the register to replay.
    pub(crate) fn replay(&mut self) {
        self.waiting = Some(Waiting::Replay);
    }

    /// The key after `Q` or `@`.
    pub(crate) fn named(&mut self, key: &Key) -> Named {
        let Some(waiting) = self.waiting.take() else {
            return Named::Nothing;
        };
        if modifier(key) {
            self.waiting = Some(waiting);
            return Named::Still;
        }
        let register = match key {
            Key::Character(c) if c.chars().count() == 1 => c.chars().next().expect("one letter"),
            _ => return Named::Nothing,
        };
        match waiting {
            Waiting::Record => {
                self.recording = Some((register, Vec::new()));
                Named::Recording
            }
            Waiting::Replay => {
                let register = match register {
                    '@' => match self.last_replayed {
                        Some(last) => last,
                        None => return Named::Empty('@'),
                    },
                    register => register,
                };
                match self.recorded.get(&register) {
                    // A macro that replays itself would type forever.
                    Some(_) if self.replaying => Named::Nested,
                    Some(keys) => {
                        self.last_replayed = Some(register);
                        Named::Replay(keys.clone())
                    }
                    None => Named::Empty(register),
                }
            }
        }
    }

    /// The register being recorded into.
    pub(crate) fn recording(&self) -> Option<char> {
        self.recording.as_ref().map(|(register, _)| *register)
    }

    /// A replay started or ended.
    pub(crate) fn set_replaying(&mut self, replaying: bool) {
        self.replaying = replaying;
    }
}

/// Types `keys` again into the document `root` is in, a key a tick, each
/// to the node with the focus then; `runtime` keeps the time between
/// them. `replaying` is told as the replay starts and as it ends.
pub(crate) fn replay(
    root: &MountedData,
    runtime: &tokio::runtime::Handle,
    keys: Rc<[Typed]>,
    mut replaying: impl FnMut(bool) + 'static,
) {
    let Some(handle) = root.downcast::<NodeHandle>().cloned() else {
        return;
    };
    let runtime = runtime.clone();
    replaying(true);
    spawn(async move {
        for key in keys.iter() {
            {
                let mut doc = handle.doc_mut();
                let target = doc.get_focussed_node_id().unwrap_or(handle.node_id());
                doc.queue_event(DomEvent::new(
                    target,
                    DomEventData::KeyDown(key.event()),
                    EventDispatchSource::Input,
                ));
            }
            // The sleep is made on the runtime: the window's tasks run
            // outside it.
            let _ = runtime
                .spawn(async { tokio::time::sleep(BETWEEN_KEYS).await })
                .await;
        }
        replaying(false);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(c: &str) -> Key {
        Key::Character(c.into())
    }

    fn typed(macros: &mut Macros, c: &str) {
        if let Some((_, keys)) = &mut macros.recording {
            keys.push(Typed {
                key: key(c),
                code: Code::Unidentified,
                modifiers: Modifiers::empty(),
                location: Location::Standard,
            });
        }
    }

    fn letters(named: Named) -> String {
        match named {
            Named::Replay(keys) => keys
                .iter()
                .map(|typed| match &typed.key {
                    Key::Character(c) => c.to_string(),
                    other => format!("<{other:?}>"),
                })
                .collect(),
            Named::Recording => "recording".into(),
            Named::Empty(r) => format!("empty {r}"),
            Named::Nested => "nested".into(),
            Named::Still => "still".into(),
            Named::Nothing => "nothing".into(),
        }
    }

    #[test]
    fn a_recording_keeps_the_keys_between_its_q_and_the_q_that_ends_it() {
        let mut macros = Macros::default();
        assert_eq!(macros.toggle(), None);
        assert!(macros.waiting());
        assert_eq!(letters(macros.named(&key("a"))), "recording");
        assert_eq!(macros.recording(), Some('a'));
        for c in ["i", "x", "Q"] {
            typed(&mut macros, c);
        }
        // The `Q` that ends it was typed, and is not kept.
        assert_eq!(macros.toggle(), Some('a'));
        assert_eq!(macros.recording(), None);
        macros.replay();
        assert_eq!(letters(macros.named(&key("a"))), "ix");
        // `@@`: the last replayed.
        macros.replay();
        assert_eq!(letters(macros.named(&key("@"))), "ix");
    }

    #[test]
    fn a_register_with_nothing_recorded_or_no_register_replays_nothing() {
        let mut macros = Macros::default();
        macros.replay();
        assert_eq!(letters(macros.named(&key("@"))), "empty @");
        macros.replay();
        assert_eq!(letters(macros.named(&key("b"))), "empty b");
        macros.replay();
        assert_eq!(
            letters(macros.named(&Key::Named(NamedKey::Escape))),
            "nothing"
        );
        assert!(!macros.waiting());
    }

    #[test]
    fn shift_before_a_capital_register_keeps_waiting() {
        let mut macros = Macros::default();
        macros.toggle();
        assert_eq!(letters(macros.named(&Key::Named(NamedKey::Shift))), "still");
        assert_eq!(letters(macros.named(&key("A"))), "recording");
        assert_eq!(macros.recording(), Some('A'));
    }

    #[test]
    fn a_replay_does_not_replay_a_macro_again() {
        let mut macros = Macros::default();
        macros.toggle();
        macros.named(&key("a"));
        typed(&mut macros, "Q");
        macros.toggle();
        macros.set_replaying(true);
        macros.replay();
        assert_eq!(letters(macros.named(&key("a"))), "nested");
        macros.set_replaying(false);
        macros.replay();
        assert_eq!(letters(macros.named(&key("a"))), "");
    }

    #[test]
    fn recording_again_into_a_register_replaces_it() {
        let mut macros = Macros::default();
        for keys in [["j", "j"], ["k", "Q"]] {
            macros.toggle();
            macros.named(&key("a"));
            for c in keys {
                typed(&mut macros, c);
            }
            typed(&mut macros, "Q");
            macros.toggle();
        }
        macros.replay();
        assert_eq!(letters(macros.named(&key("a"))), "kQ");
    }
}
