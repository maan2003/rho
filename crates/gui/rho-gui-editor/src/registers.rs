//! Registers: where `y`, `d` and `c` keep the letters they take and
//! `p`, `P` and `R` find them, as Zed's Helix mode keeps them for rho-gui
//! (`use_system_clipboard: always`). `"` and a key names one for the next
//! of these keys; without a name it is the system clipboard.
//!
//! One store serves every editor and the reader, so `"ay` in a note and
//! `"ap` in a draft meet: it is the window's root context
//! ([`use_registers`]).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use dioxus_native::prelude::dioxus_vdom::{provide_root_context, try_consume_context};

/// A register, as `"` and a key name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Register {
    /// `"`, `+`, `*`, or none named: the system clipboard.
    Clipboard,
    /// `_`: nothing is kept, and nothing is put.
    Discard,
    /// `a` to `z`; `A` to `Z` writes after what the letter holds.
    Letter { letter: char, append: bool },
    /// `0`: the last yank to the clipboard.
    Yanked,
    /// `1` to `9`: the last deletes of more than a line, newest first.
    Deleted(u8),
    /// `-`: the last delete within a line.
    Small,
}

impl Register {
    /// The register `"` and `key` name; `None` for a key that names none.
    pub fn named(key: char) -> Option<Self> {
        Some(match key {
            '"' | '+' | '*' => Self::Clipboard,
            '_' => Self::Discard,
            'a'..='z' => Self::Letter {
                letter: key,
                append: false,
            },
            'A'..='Z' => Self::Letter {
                letter: key.to_ascii_lowercase(),
                append: true,
            },
            '0' => Self::Yanked,
            '1'..='9' => Self::Deleted(key as u8 - b'0'),
            '-' => Self::Small,
            _ => return None,
        })
    }

    /// The key the store keeps the register's letters under.
    fn key(self) -> Option<char> {
        match self {
            Self::Clipboard => Some('"'),
            Self::Discard => None,
            Self::Letter { letter, .. } => Some(letter),
            Self::Yanked => Some('0'),
            Self::Deleted(n) => Some((b'0' + n) as char),
            Self::Small => Some('-'),
        }
    }
}

/// What a register gives `p`, `P` or `R`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    /// The letters, a piece per selection they were taken from.
    Pieces(Vec<String>),
    /// The system clipboard's text, which the shell gives later
    /// ([`Registers::pasted`] makes it pieces).
    Clipboard,
    /// Nothing: an empty register or `_`.
    Nothing,
}

/// The letters of every register, shared by every editor of the window.
#[derive(Clone, Debug, Default)]
pub struct Registers(Rc<RefCell<HashMap<char, Vec<String>>>>);

/// The window's registers, made on first use.
pub fn use_registers() -> Registers {
    try_consume_context::<Registers>().unwrap_or_else(|| provide_root_context(Registers::default()))
}

impl Registers {
    /// Keeps `pieces`, a piece per selection, in `register`: a yank
    /// (`y`) or what a delete (`d`, `c`) took. Returns the text for the
    /// system clipboard, when it is the register.
    pub fn write(&self, register: Register, pieces: Vec<String>, yank: bool) -> Option<String> {
        let mut kept = self.0.borrow_mut();
        match register {
            Register::Discard => None,
            Register::Letter {
                letter,
                append: true,
            } => {
                // Appending makes one piece, as Zed's did.
                let mut joined = kept
                    .get(&letter)
                    .map(|old| old.join("\n"))
                    .unwrap_or_default();
                joined.push_str(&pieces.join("\n"));
                kept.insert(letter, vec![joined]);
                None
            }
            Register::Clipboard => {
                let text = pieces.join("\n");
                if yank {
                    kept.insert('0', pieces.clone());
                } else if !text.contains('\n') {
                    kept.insert('-', pieces.clone());
                } else {
                    // The deletes shift down, the oldest past `9` dropped.
                    let mut moving = pieces.clone();
                    for n in '1'..='9' {
                        match kept.insert(n, moving) {
                            Some(older) => moving = older,
                            None => break,
                        }
                    }
                }
                kept.insert('"', pieces);
                Some(text)
            }
            named => {
                let key = named.key().expect("a register that keeps letters");
                kept.insert(key, pieces);
                None
            }
        }
    }

    /// What `register` holds for `p`, `P` or `R`.
    pub fn read(&self, register: Register) -> Kept {
        match register {
            Register::Clipboard => Kept::Clipboard,
            Register::Discard => Kept::Nothing,
            named => match named
                .key()
                .and_then(|key| self.0.borrow().get(&key).cloned())
            {
                Some(pieces) => Kept::Pieces(pieces),
                None => Kept::Nothing,
            },
        }
    }

    /// The system clipboard's `text` as pieces: those this window put
    /// there, if the clipboard still holds them, or the text as one.
    pub fn pasted(&self, text: &str) -> Vec<String> {
        match self.0.borrow().get(&'"') {
            Some(pieces) if pieces.join("\n") == text => pieces.clone(),
            _ => vec![text.to_owned()],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pieces(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|t| t.to_string()).collect()
    }

    #[test]
    fn keys_name_their_registers() {
        assert_eq!(Register::named('"'), Some(Register::Clipboard));
        assert_eq!(Register::named('*'), Some(Register::Clipboard));
        assert_eq!(
            Register::named('Q'),
            Some(Register::Letter {
                letter: 'q',
                append: true
            })
        );
        assert_eq!(Register::named('7'), Some(Register::Deleted(7)));
        assert_eq!(Register::named('%'), None);
        assert_eq!(Register::named('é'), None);
    }

    #[test]
    fn a_capital_appends_to_its_letter_as_one_piece() {
        let registers = Registers::default();
        let a = Register::named('a').unwrap();
        assert_eq!(registers.write(a, pieces(&["one", "two"]), true), None);
        assert_eq!(registers.read(a), Kept::Pieces(pieces(&["one", "two"])));
        registers.write(Register::named('A').unwrap(), pieces(&["3"]), true);
        assert_eq!(registers.read(a), Kept::Pieces(pieces(&["one\ntwo3"])));
        // Appending to an empty letter keeps what was appended.
        registers.write(Register::named('B').unwrap(), pieces(&["x"]), true);
        assert_eq!(
            registers.read(Register::named('b').unwrap()),
            Kept::Pieces(pieces(&["x"]))
        );
    }

    #[test]
    fn the_clipboard_keeps_yanks_in_0_and_shifts_line_deletes_through_1_to_9() {
        let registers = Registers::default();
        let clip = Register::Clipboard;
        assert_eq!(
            registers.write(clip, pieces(&["y1"]), true),
            Some("y1".into())
        );
        assert_eq!(
            registers.write(clip, pieces(&["a\n", "b"]), false),
            Some("a\n\nb".into())
        );
        registers.write(clip, pieces(&["c\n"]), false);
        registers.write(clip, pieces(&["small"]), false);
        assert_eq!(
            registers.read(Register::Yanked),
            Kept::Pieces(pieces(&["y1"]))
        );
        assert_eq!(
            registers.read(Register::Deleted(1)),
            Kept::Pieces(pieces(&["c\n"]))
        );
        assert_eq!(
            registers.read(Register::Deleted(2)),
            Kept::Pieces(pieces(&["a\n", "b"]))
        );
        assert_eq!(registers.read(Register::Deleted(3)), Kept::Nothing);
        assert_eq!(
            registers.read(Register::Small),
            Kept::Pieces(pieces(&["small"]))
        );
        // A yank leaves the deletes alone.
        assert_eq!(registers.read(Register::Clipboard), Kept::Clipboard);
    }

    #[test]
    fn nine_deletes_later_the_first_is_gone() {
        let registers = Registers::default();
        for n in 0..10 {
            registers.write(Register::Clipboard, vec![format!("{n}\n")], false);
        }
        assert_eq!(
            registers.read(Register::Deleted(1)),
            Kept::Pieces(vec!["9\n".into()])
        );
        assert_eq!(
            registers.read(Register::Deleted(9)),
            Kept::Pieces(vec!["1\n".into()])
        );
    }

    #[test]
    fn the_clipboard_gives_back_pieces_only_while_it_holds_them() {
        let registers = Registers::default();
        registers.write(Register::Clipboard, pieces(&["one", "two"]), true);
        assert_eq!(registers.pasted("one\ntwo"), pieces(&["one", "two"]));
        assert_eq!(
            registers.pasted("from elsewhere"),
            pieces(&["from elsewhere"])
        );
        // A letter is not the clipboard.
        registers.write(Register::named('a').unwrap(), pieces(&["x", "y"]), true);
        assert_eq!(registers.pasted("x\ny"), pieces(&["x\ny"]));
    }

    #[test]
    fn discard_keeps_nothing() {
        let registers = Registers::default();
        assert_eq!(
            registers.write(Register::Discard, pieces(&["gone"]), false),
            None
        );
        assert_eq!(registers.read(Register::Discard), Kept::Nothing);
        assert_eq!(registers.read(Register::Small), Kept::Nothing);
    }
}
