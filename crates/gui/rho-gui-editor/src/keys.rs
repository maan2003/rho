//! rho's keys in `NOR`: a few Helix-style moves and edits, for a user
//! who reads and fixes text more than they write it.

use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::{Key, Modifiers, NamedKey};
use parley_code_editor::{Command, EditCommand, Movement, MultiSelectCommand};

use crate::widget::Core;

/// What the editor did with a key in `NOR`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NormalKey {
    /// It moved or edited: the frame stops the key.
    Handled,
    /// The key starts writing at the caret (`i a I A o O c`): the screen
    /// sets `Insert` and calls `TextEditor::focus`.
    Insert,
    /// Not the editor's: the screen or the frame may take it.
    Passed,
}

/// What a key in `NOR` does: commands to run, then whether it starts
/// writing. `None` when the key is not the editor's.
pub(crate) fn normal(
    key: &Key,
    mods: Modifiers,
    pending_g: &mut bool,
    has_selection: bool,
    read_only: bool,
) -> Option<(Vec<Command>, bool)> {
    use Command::{Edit, Extend, Move};
    use Movement::*;
    if mods.intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::META) {
        *pending_g = false;
        return None;
    }
    let shift = mods.contains(Modifiers::SHIFT);
    let step = |movement| {
        if shift {
            Extend(movement)
        } else {
            Move(movement)
        }
    };
    let after_g = std::mem::take(pending_g);
    if read_only && let Key::Character(c) = key {
        match c.as_str() {
            // Back to writing where the text comes from, not into it.
            "i" | "a" | "I" | "A" => return Some((Vec::new(), true)),
            "d" | "c" | "p" | "u" | "U" | "o" | "O" => return None,
            _ => {}
        }
    }
    let commands = match key {
        Key::Named(named) => match named {
            NamedKey::ArrowLeft => vec![step(Left)],
            NamedKey::ArrowRight => vec![step(Right)],
            NamedKey::ArrowUp => vec![step(Up)],
            NamedKey::ArrowDown => vec![step(Down)],
            NamedKey::Home => vec![step(LineStart)],
            NamedKey::End => vec![step(LineEnd)],
            NamedKey::PageUp => vec![step(PageUp)],
            NamedKey::PageDown => vec![step(PageDown)],
            _ => return None,
        },
        Key::Character(c) => match c.as_str() {
            "h" => vec![Move(Left)],
            "l" => vec![Move(Right)],
            "j" => vec![Move(Down)],
            "k" => vec![Move(Up)],
            "w" | "e" => vec![Move(WordRight)],
            "b" => vec![Move(WordLeft)],
            "W" | "E" => vec![Extend(WordRight)],
            "B" => vec![Extend(WordLeft)],
            "0" => vec![Move(LineStart)],
            "$" => vec![Move(LineEnd)],
            "g" if after_g => vec![Move(DocStart)],
            "g" => {
                *pending_g = true;
                return Some((Vec::new(), false));
            }
            "G" => vec![Move(DocEnd)],
            "x" => vec![Command::MultiSelect(MultiSelectCommand::SelectLine)],
            "%" => vec![Command::SelectAll],
            ";" => vec![Command::Collapse],
            "d" if has_selection => vec![Edit(EditCommand::DeleteBackward)],
            "d" => vec![Edit(EditCommand::DeleteForward)],
            "c" if has_selection => {
                return Some((vec![Edit(EditCommand::DeleteBackward)], true));
            }
            "c" => return Some((vec![Edit(EditCommand::DeleteForward)], true)),
            "y" => vec![Edit(EditCommand::ClipboardCopy)],
            "p" => vec![Command::Paste],
            "u" => vec![Edit(EditCommand::Undo)],
            "U" => vec![Edit(EditCommand::Redo)],
            "i" => return Some((vec![Command::Collapse], true)),
            "a" => return Some((vec![Command::Collapse, Move(Right)], true)),
            "I" => return Some((vec![Move(LineStart)], true)),
            "A" => return Some((vec![Move(LineEnd)], true)),
            "o" => return Some((vec![Edit(EditCommand::NewLineBelow)], true)),
            "O" => return Some((vec![Edit(EditCommand::NewLineAbove)], true)),
            _ => return None,
        },
    };
    Some((commands, false))
}

impl Core {
    /// Runs a key in `NOR`; returns what it was and whether the text
    /// changed.
    pub(crate) fn normal_key(&mut self, key: &Key, mods: Modifiers) -> (NormalKey, bool) {
        let has_selection = self.editor.selections().iter().any(|(a, b)| a != b);
        let Some((commands, insert)) = normal(
            key,
            mods,
            &mut self.pending_g,
            has_selection,
            self.read_only,
        ) else {
            return (NormalKey::Passed, false);
        };
        let mut changed = false;
        for command in commands {
            changed |= self.run(command);
        }
        let answer = if insert {
            NormalKey::Insert
        } else {
            NormalKey::Handled
        };
        (answer, changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: &str, pending_g: &mut bool) -> Option<(Vec<Command>, bool)> {
        normal(
            &Key::Character(key.to_owned()),
            Modifiers::empty(),
            pending_g,
            false,
            false,
        )
    }

    #[test]
    fn g_g_goes_to_the_top_and_g_alone_waits() {
        let mut pending = false;
        assert_eq!(press("g", &mut pending), Some((Vec::new(), false)));
        assert!(pending);
        assert_eq!(
            press("g", &mut pending),
            Some((vec![Command::Move(Movement::DocStart)], false))
        );
        assert!(!pending);
        // Another key after one `g` drops it.
        press("g", &mut pending);
        assert_eq!(
            press("j", &mut pending),
            Some((vec![Command::Move(Movement::Down)], false))
        );
        assert!(!pending);
    }

    #[test]
    fn the_window_keys_are_not_the_editors() {
        let mut pending = false;
        for key in [" ", ":", "q", "/", "n"] {
            assert_eq!(press(key, &mut pending), None, "{key}");
        }
        assert_eq!(
            normal(
                &Key::Character("j".into()),
                Modifiers::CONTROL,
                &mut pending,
                false,
                false
            ),
            None,
            "ctrl-j deals"
        );
        assert_eq!(
            normal(
                &Key::Named(NamedKey::Tab),
                Modifiers::empty(),
                &mut pending,
                false,
                false
            ),
            None
        );
    }

    #[test]
    fn d_deletes_the_selection_or_the_letter_at_the_caret() {
        let mut pending = false;
        let key = Key::Character("d".into());
        assert_eq!(
            normal(&key, Modifiers::empty(), &mut pending, true, false),
            Some((vec![Command::Edit(EditCommand::DeleteBackward)], false))
        );
        assert_eq!(
            normal(&key, Modifiers::empty(), &mut pending, false, false),
            Some((vec![Command::Edit(EditCommand::DeleteForward)], false))
        );
    }

    #[test]
    fn read_only_text_moves_and_copies_but_takes_no_edit() {
        let mut pending = false;
        let read = |key: &str, pending: &mut bool| {
            normal(
                &Key::Character(key.to_owned()),
                Modifiers::empty(),
                pending,
                true,
                true,
            )
        };
        for key in ["d", "c", "p", "u", "U", "o", "O"] {
            assert_eq!(read(key, &mut pending), None, "{key}");
        }
        // Writing starts elsewhere, with the selection left as it is.
        for key in ["i", "a", "I", "A"] {
            assert_eq!(read(key, &mut pending), Some((Vec::new(), true)), "{key}");
        }
        assert_eq!(
            read("y", &mut pending),
            Some((vec![Command::Edit(EditCommand::ClipboardCopy)], false))
        );
        assert_eq!(
            read("j", &mut pending),
            Some((vec![Command::Move(Movement::Down)], false))
        );
    }
}
