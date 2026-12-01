//! Registers: where `y`, `d` and `c` keep the letters they take and
//! `p`, `P` and `R` find them, as Zed's Helix mode keeps them for rho-gui
//! (`use_system_clipboard: always`). `"` and a key names one for the next
//! of these keys; without a name it is the system clipboard.
//!
//! One store serves every editor and the reader, so `"ay` in a note and
//! `"ap` in a draft meet: it is the window's root context
//! ([`use_registers`]).
//!
//! A register remembers whether the user typed every letter it holds in
//! a text they write: put back, such letters are typed still, so `d` and
//! `p` moving the user's own `:rho` leave it acting. Anything else, a
//! message's words or the system clipboard's, is pasted where it is put
//! ([`crate::TextEditor::pasted`]).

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
    /// The letters, a piece per selection they were taken from, and
    /// whether the user typed every one of them.
    Pieces { pieces: Vec<String>, typed: bool },
    /// The system clipboard's text, which the shell gives later
    /// ([`Registers::pasted`] makes it pieces).
    Clipboard,
    /// Nothing: an empty register or `_`.
    Nothing,
}

/// The letters of every register, shared by every editor of the window.
#[derive(Clone, Debug, Default)]
pub struct Registers(Rc<RefCell<HashMap<char, Held>>>);

/// One register's letters.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Held {
    pieces: Vec<String>,
    /// The user typed every letter, in a text they write.
    typed: bool,
}

/// The window's registers, made on first use.
pub fn use_registers() -> Registers {
    try_consume_context::<Registers>().unwrap_or_else(|| provide_root_context(Registers::default()))
}

impl Registers {
    /// Keeps `pieces`, a piece per selection, in `register`: a yank
    /// (`y`) or what a delete (`d`, `c`) took; `typed` when the user typed
    /// every letter of them. Returns the text for the system clipboard,
    /// when it is the register.
    pub fn write(
        &self,
        register: Register,
        pieces: Vec<String>,
        yank: bool,
        typed: bool,
    ) -> Option<String> {
        let mut kept = self.0.borrow_mut();
        let held = Held { pieces, typed };
        match register {
            Register::Discard => None,
            Register::Letter {
                letter,
                append: true,
            } => {
                // Appending makes one piece, as Zed's did.
                let old = kept.get(&letter);
                let mut joined = old.map(|old| old.pieces.join("\n")).unwrap_or_default();
                joined.push_str(&held.pieces.join("\n"));
                let typed = typed && old.is_none_or(|old| old.typed);
                kept.insert(
                    letter,
                    Held {
                        pieces: vec![joined],
                        typed,
                    },
                );
                None
            }
            Register::Clipboard => {
                let text = held.pieces.join("\n");
                if yank {
                    kept.insert('0', held.clone());
                } else if !text.contains('\n') {
                    kept.insert('-', held.clone());
                } else {
                    // The deletes shift down, the oldest past `9` dropped.
                    let mut moving = held.clone();
                    for n in '1'..='9' {
                        match kept.insert(n, moving) {
                            Some(older) => moving = older,
                            None => break,
                        }
                    }
                }
                kept.insert('"', held);
                Some(text)
            }
            named => {
                let key = named.key().expect("a register that keeps letters");
                kept.insert(key, held);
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
                Some(Held { pieces, typed }) => Kept::Pieces { pieces, typed },
                None => Kept::Nothing,
            },
        }
    }

    /// The system clipboard's `text` as pieces, and whether the user
    /// typed them: those this window put there, if the clipboard still
    /// holds them, or the text as one, pasted.
    pub fn pasted(&self, text: &str) -> (Vec<String>, bool) {
        match self.0.borrow().get(&'"') {
            Some(held) if held.pieces.join("\n") == text => (held.pieces.clone(), held.typed),
            _ => (vec![text.to_owned()], false),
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
        assert_eq!(
            registers.write(a, pieces(&["one", "two"]), true, true),
            None
        );
        assert_eq!(
            registers.read(a),
            Kept::Pieces {
                pieces: pieces(&["one", "two"]),
                typed: true
            }
        );
        registers.write(Register::named('A').unwrap(), pieces(&["3"]), true, true);
        assert_eq!(
            registers.read(a),
            Kept::Pieces {
                pieces: pieces(&["one\ntwo3"]),
                typed: true
            }
        );
        // Appending to an empty letter keeps what was appended.
        registers.write(Register::named('B').unwrap(), pieces(&["x"]), true, true);
        assert_eq!(
            registers.read(Register::named('b').unwrap()),
            Kept::Pieces {
                pieces: pieces(&["x"]),
                typed: true
            }
        );
    }

    #[test]
    fn the_clipboard_keeps_yanks_in_0_and_shifts_line_deletes_through_1_to_9() {
        let registers = Registers::default();
        let clip = Register::Clipboard;
        assert_eq!(
            registers.write(clip, pieces(&["y1"]), true, true),
            Some("y1".into())
        );
        assert_eq!(
            registers.write(clip, pieces(&["a\n", "b"]), false, true),
            Some("a\n\nb".into())
        );
        registers.write(clip, pieces(&["c\n"]), false, true);
        registers.write(clip, pieces(&["small"]), false, true);
        assert_eq!(
            registers.read(Register::Yanked),
            Kept::Pieces {
                pieces: pieces(&["y1"]),
                typed: true
            }
        );
        assert_eq!(
            registers.read(Register::Deleted(1)),
            Kept::Pieces {
                pieces: pieces(&["c\n"]),
                typed: true
            }
        );
        assert_eq!(
            registers.read(Register::Deleted(2)),
            Kept::Pieces {
                pieces: pieces(&["a\n", "b"]),
                typed: true
            }
        );
        assert_eq!(registers.read(Register::Deleted(3)), Kept::Nothing);
        assert_eq!(
            registers.read(Register::Small),
            Kept::Pieces {
                pieces: pieces(&["small"]),
                typed: true
            }
        );
        // A yank leaves the deletes alone.
        assert_eq!(registers.read(Register::Clipboard), Kept::Clipboard);
    }

    #[test]
    fn nine_deletes_later_the_first_is_gone() {
        let registers = Registers::default();
        for n in 0..10 {
            registers.write(Register::Clipboard, vec![format!("{n}\n")], false, true);
        }
        assert_eq!(
            registers.read(Register::Deleted(1)),
            Kept::Pieces {
                pieces: vec!["9\n".into()],
                typed: true
            }
        );
        assert_eq!(
            registers.read(Register::Deleted(9)),
            Kept::Pieces {
                pieces: vec!["1\n".into()],
                typed: true
            }
        );
    }

    #[test]
    fn the_clipboard_gives_back_pieces_only_while_it_holds_them() {
        let registers = Registers::default();
        registers.write(Register::Clipboard, pieces(&["one", "two"]), true, true);
        assert_eq!(
            registers.pasted("one\ntwo"),
            (pieces(&["one", "two"]), true)
        );
        assert_eq!(
            registers.pasted("from elsewhere"),
            (pieces(&["from elsewhere"]), false)
        );
        // A letter is not the clipboard.
        registers.write(
            Register::named('a').unwrap(),
            pieces(&["x", "y"]),
            true,
            true,
        );
        assert_eq!(registers.pasted("x\ny"), (pieces(&["x\ny"]), false));
    }

    /// Letters the user typed stay typed wherever they are kept, until
    /// letters they did not type join them; the clipboard's words from
    /// elsewhere never are.
    #[test]
    fn a_register_says_whether_the_user_typed_its_letters() {
        let registers = Registers::default();
        let a = Register::named('a').unwrap();
        registers.write(a, pieces(&[":rho"]), false, true);
        registers.write(
            Register::named('A').unwrap(),
            pieces(&[" fix"]),
            false,
            true,
        );
        assert_eq!(
            registers.read(a),
            Kept::Pieces {
                pieces: pieces(&[":rho fix"]),
                typed: true
            }
        );
        registers.write(
            Register::named('A').unwrap(),
            pieces(&[":tide"]),
            true,
            false,
        );
        assert!(matches!(
            registers.read(a),
            Kept::Pieces { typed: false, .. }
        ));
        registers.write(Register::Clipboard, pieces(&[":rho"]), false, true);
        assert_eq!(registers.pasted(":rho"), (pieces(&[":rho"]), true));
        assert!(matches!(
            registers.read(Register::Small),
            Kept::Pieces { typed: true, .. }
        ));
        registers.write(Register::Clipboard, pieces(&[":rho"]), true, false);
        assert_eq!(registers.pasted(":rho"), (pieces(&[":rho"]), false));
    }

    #[test]
    fn discard_keeps_nothing() {
        let registers = Registers::default();
        assert_eq!(
            registers.write(Register::Discard, pieces(&["gone"]), false, true),
            None
        );
        assert_eq!(registers.read(Register::Discard), Kept::Nothing);
        assert_eq!(registers.read(Register::Small), Kept::Nothing);
    }
}
