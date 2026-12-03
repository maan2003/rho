//! rho's keys in `NOR`, as Helix reads them (rho-gui's editor ran Zed's
//! Helix mode): a selection takes the letters at both its ends, and a
//! motion selects what it moves over, as the reader's do
//! ([`rho_gui_motion`]). A count typed first repeats the key after it,
//! and `v` keeps the anchor where it is while the head moves.

use std::ops::Range;

use blitz_traits::events::{BlitzPasteEvent, Pasted};
use blitz_traits::shell::ClipboardRequest;
use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::{Key, Modifiers, NamedKey};
use parley_code_editor::{Command, EditCommand, EditorInput, EditorResponse, Movement};
use rho_gui_frame::search;
use rho_gui_motion::{Find, Indent, Letters as _, Object, Selection, letter_end as after};
use unicode_segmentation::UnicodeSegmentation as _;

use crate::Height;
use crate::registers::{Kept, Register};
use crate::widget::{Ask, Core};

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
    /// `s`: the screen asks for the text to select within the
    /// selections (`select:`) and gives it to
    /// `TextEditor::select_within`.
    Select,
}

/// A key that waits for the key after it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Pending {
    /// `g`.
    Goto,
    /// `f`, `t`, `F`, `T`: the letter to find.
    Find(Find),
    /// `m`: `i` or `a`.
    Match,
    /// `mi`, `ma`: the object.
    Object { around: bool },
    /// `r`: the letter to write over the selection.
    Replace,
    /// `z`: where the caret's row goes.
    View,
    /// `ms`: the letter whose pair goes around each selection.
    Surround,
    /// `mr`: the letter naming the pair to replace, then the new pair's.
    Resurround { old: Option<char> },
    /// `md`: the letter naming the pair to take away.
    Unsurround,
    /// `]` (`forward`) and `[`: the object to go to, or `space`.
    Next { forward: bool },
    /// `"`: the key naming the register for the next key.
    Register,
    /// `gq`: `i` or `a`, then the object whose lines to rewrap.
    Rewrap { around: Option<bool> },
    /// `gw`: the labels in view, for the letters of one.
    Jump(jump::Jump),
}

/// Where `zz`, `zt` and `zb` put the caret's row in the editor, and
/// the row of it `M`, `H` and `L` go to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Center,
    Top,
    Bottom,
}

/// What `NOR` holds between one key and the next.
#[derive(Clone, Debug, Default)]
pub(crate) struct Keys {
    pending: Option<Pending>,
    count: Option<usize>,
    /// The last change, for `.`.
    last: Option<Change>,
    /// The text as the last change left it to write in, until `NOR` again:
    /// what was typed is the difference.
    writing: Option<String>,
    /// The editor asked for the clipboard, which comes back later.
    pasting: Option<Pasting>,
    /// The register `"` named for the next key that keeps or puts letters.
    register: Option<Register>,
    /// The last `f`, `t`, `F` or `T` and its letter, for `alt-.`.
    found: Option<(Find, char)>,
    /// Where the edits were, for `g;` and `g,`.
    changes: changes::ChangeList,
    /// `V` (`shift-v`): extending by whole lines rather than letters.
    linewise: bool,
}

/// A request for the clipboard the editor waits on, and what its text
/// does once it comes.
#[derive(Clone, Copy, Debug)]
struct Pasting {
    request: ClipboardRequest,
    then: Paste,
}

/// What the clipboard's text does once it comes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Paste {
    /// `ctrl-shift-v` while writing: the editor pastes it.
    Typed,
    /// `ctrl-r "` while writing: typed at each caret
    /// ([`Core::type_register`]).
    Register,
    /// `p`, `P` or `R`: put a count of times.
    Put(Put, usize),
}

impl Keys {
    /// The request for the clipboard the editor waits on: its answer
    /// comes to the editor, though the page may hold the focus.
    pub(crate) fn awaits_paste(&self) -> Option<ClipboardRequest> {
        self.pasting.map(|pasting| pasting.request)
    }
}

/// Where `p`, `P` and `R` put the clipboard's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Put {
    /// `p`: after the selection; whole lines after its line.
    After,
    /// `P`: before it; whole lines before its line.
    Before,
    /// `R`: in its place.
    Replace,
}

/// A change `.` makes again: the key's act and what was typed after it.
#[derive(Clone, Debug)]
struct Change {
    act: Act,
    typed: Option<String>,
}

/// Which way `~`, `` ` `` and `` alt-` `` turn the letters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case {
    Switch,
    Lower,
    Upper,
}

impl Keys {
    /// Whether the next key ends one that waits, such as the letter
    /// after `f`.
    pub(crate) fn waiting(&self) -> bool {
        self.pending.is_some()
    }

    /// The count typed before a key the editor's screen acts on, such as
    /// `n`, spent on it.
    pub(crate) fn take_count(&mut self) -> Option<usize> {
        self.count.take()
    }

    /// Whether `g` waits, for a key the editor's screen acts on, such as
    /// the `x` of `g x`; it waits no more.
    pub(crate) fn take_goto(&mut self) -> bool {
        let goto = self.pending == Some(Pending::Goto);
        if goto {
            self.pending = None;
            self.count = None;
        }
        goto
    }
}

/// Where a motion goes from the head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordStart {
        big: bool,
    },
    WordEnd {
        big: bool,
    },
    WordBack {
        big: bool,
    },
    /// `gh`, `0`.
    LineStart,
    /// `gl`, `$`: the last letter before the line's break.
    LineEnd,
    /// `gs`, `^`.
    FirstLetter,
    /// `gg` and `ge`: a line counted from 1, the last when there are
    /// fewer, at the same column.
    Row(usize),
    /// `G`: the first letter that is not a space of a line counted from
    /// 1, or of the last, as rho-gui's `G` (vim's) went.
    Line(Option<usize>),
    /// `}` (`forward`) and `{`: the blank line after or before the
    /// paragraph, as vim's go.
    Paragraph {
        forward: bool,
    },
    /// `mm`: the bracket paired with the one at or after the point.
    Matching,
    /// `]` and `[` with an object: the next one after the selection, or
    /// the one before it.
    NextObject {
        object: Object,
        forward: bool,
    },
    Find {
        find: Find,
        target: char,
    },
    Object {
        object: Object,
        around: bool,
    },
    /// `)` (`forward`) and `(`: the start of the next sentence, or of this
    /// one or the one before, as vim's go.
    Sentence {
        forward: bool,
    },
    /// `+`, `enter` (`forward`) and `-`: the first letter that is not a
    /// space of the next line, or the line before.
    NextLine {
        forward: bool,
    },
    /// `|`: the letter this many letters into the line.
    Column(usize),
    /// `g_`: the last letter that is not a space of the line this many
    /// less one below.
    LastLetter(usize),
    /// A count then `%`: the line that far through the text, in
    /// hundredths.
    Percent(usize),
    /// `gE`: the last letter of the WORD before.
    WordEndBack {
        big: bool,
    },
    /// `]-`, `]+`, `]=` (`forward`) and `[`'s: the next line indented
    /// less, more or as much as the point's, a count of times.
    Indent {
        indent: Indent,
        forward: bool,
        count: usize,
    },
}

/// What a key asks of the editor.
#[derive(Clone, Debug, PartialEq)]
enum Act {
    /// The key waits for the next one.
    Wait,
    /// A motion, a count of times.
    Move(Motion, usize),
    /// The editor's own commands, then whether writing starts.
    Run(Vec<Command>, bool),
    /// `i` before the selection, `a` after it.
    Write { after: bool },
    /// `I`: before the line's first letter that is not a space.
    WriteFirst,
    /// `d`, or `c` to write in its place; the letters go to `to` (with
    /// `alt`, nowhere).
    Delete { write: bool, to: Register },
    /// `y`: the letters to the register.
    Yank(Register),
    /// `x`: the line, or the next as well, a count of times.
    Line(usize),
    /// `;`: the selection back to its head.
    Collapse,
    /// `alt-;`: the anchor and the head change places.
    Flip,
    /// `g;` (`older`) and `g,`: a point at each head an edit a count
    /// older or newer in the change list left.
    GoToChange { older: bool, count: usize },
    /// `v`.
    Extend,
    /// `V` (`shift-v`): select whole lines and extend by whole lines.
    ExtendLine,
    /// `escape` while extending.
    StopExtending,
    /// `r` and its letter over every letter selected but a break.
    Replace(char),
    /// `~`, `` ` ``, `` alt-` ``.
    Case(Case),
    /// `ctrl-a` up, `ctrl-x` down: the numbers by this much.
    Increment(i64),
    /// `.`: the last change again, a count of times.
    Repeat(usize),
    /// `p`, `P`, `R`: the register's letters, a count of times.
    Put(Put, usize, Register),
    /// `J`: the lines the selection is on, or this and the next, made one.
    Join,
    /// `ctrl-d`, `ctrl-u`: half the editor's height down or up;
    /// `ctrl-f`, `ctrl-b` all of it.
    Page { down: bool, half: bool },
    /// `ctrl-e`, `ctrl-y`: the text a row up (`down`) or down in the
    /// editor, the selection moved only to keep it in view.
    Scroll { down: bool },
    /// `zz`, `zt`, `zb`: the text scrolled to put the caret's row there.
    View(View),
    /// `H`, `M`, `L`: the row at the top, middle or bottom of the editor,
    /// the column kept; a count of rows less one in from the top or
    /// bottom.
    Window(View, usize),
    /// `,`: the primary selection alone.
    KeepPrimary,
    /// `C` below, `alt-C` above: each selection copied onto the next line
    /// it fits on, a count of times.
    Copy { below: bool, count: usize },
    /// `_`: each selection without the spaces at its ends.
    Trim,
    /// `alt-s`: each selection split into its lines, the breaks left out.
    SplitLines,
    /// `ms`: each selection between the pair its letter names, selected
    /// with it.
    Surround(char),
    /// `mr`: the pair the first letter names around each point made the
    /// second's.
    Resurround { old: char, new: char },
    /// `md`: the pair the letter names around each point taken away.
    Unsurround(char),
    /// `] space` (`below`) and `[ space`: a count of empty lines below or
    /// above each selection's line, the selections where they were.
    EmptyLines { below: bool, count: usize },
    /// `D`: from each selection's start to the end of its line, or of the
    /// line a count less one below, to the register and away.
    DeleteToLineEnd(usize, Register),
    /// `Y`: the lines each selection is on, and a count less one below,
    /// with their breaks to the register.
    YankLines(usize, Register),
    /// `S`: the lines each selection is on, after their indent, to the
    /// register and away, then writing there.
    SubstituteLines(Register),
    /// `s`: the screen is to ask what to select within the selections.
    Select,
    /// `alt-.`: the last `f`, `t`, `F` or `T` again from each head, a
    /// count of times, to a point there as gpui's Zed went.
    FindAgain {
        find: Find,
        target: char,
        count: usize,
    },
    /// `gqi`, `gqa` and an object: the lines of the object around each
    /// point rewrapped ([`rewrap`]).
    Rewrap { object: Object, around: bool },
    /// `gw`: labels over the words in view ([`jump`]).
    ShowJumps,
    /// A label's letters typed: its word selected, or in `v` reached.
    Jump(Range<usize>),
}

impl Act {
    /// Whether it ends `v`: Helix's select mode ends with an edit, and
    /// with `escape`.
    fn ends_extending(&self) -> bool {
        match self {
            Act::Run(commands, insert) => {
                *insert
                    || commands
                        .iter()
                        .any(|command| matches!(command, Command::Edit(_) | Command::Paste))
            }
            Act::StopExtending | Act::Repeat(_) => true,
            act => act.changes(),
        }
    }

    /// Whether `.` makes it again: it writes, or starts writing.
    fn changes(&self) -> bool {
        match self {
            Act::Run(commands, insert) => {
                *insert
                    || commands.iter().any(|command| match command {
                        Command::Edit(edit) => !matches!(
                            edit,
                            EditCommand::Undo | EditCommand::Redo | EditCommand::ClipboardCopy
                        ),
                        Command::Paste => true,
                        _ => false,
                    })
            }
            Act::Write { .. }
            | Act::WriteFirst
            | Act::Delete { .. }
            | Act::Replace(_)
            | Act::Case(_)
            | Act::Increment(_)
            | Act::Put(..)
            | Act::Join
            | Act::Surround(_)
            | Act::Resurround { .. }
            | Act::Unsurround(_)
            | Act::EmptyLines { .. }
            | Act::DeleteToLineEnd(..)
            | Act::SubstituteLines(_)
            | Act::Rewrap { .. } => true,
            Act::Wait
            | Act::Move(..)
            | Act::Line(_)
            | Act::Collapse
            | Act::Flip
            | Act::GoToChange { .. }
            | Act::Extend
            | Act::ExtendLine
            | Act::Yank(_)
            | Act::StopExtending
            | Act::Repeat(_)
            | Act::Page { .. }
            | Act::Scroll { .. }
            | Act::View(_)
            | Act::Window(..)
            | Act::KeepPrimary
            | Act::Copy { .. }
            | Act::Trim
            | Act::YankLines(..)
            | Act::SplitLines
            | Act::Select
            | Act::FindAgain { .. }
            | Act::ShowJumps
            | Act::Jump(_) => false,
        }
    }
}

/// What a key in `NOR` asks, given what came before it; `None` when the
/// key is not the editor's. `scrolls`: the editor scrolls its own text,
/// so `ctrl-d` and `ctrl-u` are its.
fn act(
    keys: &mut Keys,
    key: &Key,
    mods: Modifiers,
    extending: bool,
    read_only: bool,
    scrolls: bool,
) -> Option<Act> {
    // A modifier pressed on its way to a letter, such as the shift of
    // `f(`, leaves a key that waits waiting.
    if let Key::Named(
        NamedKey::Shift
        | NamedKey::Control
        | NamedKey::Alt
        | NamedKey::AltGraph
        | NamedKey::Meta
        | NamedKey::CapsLock,
    ) = key
    {
        return None;
    }
    // A register named goes to the next key that keeps or puts letters,
    // past a count; any other key drops it.
    let named = keys.register.take();
    let register = named.unwrap_or(Register::Clipboard);
    let act = act_with(keys, key, mods, extending, read_only, scrolls, register);
    if act == Some(Act::Wait) && keys.register.is_none() {
        keys.register = named;
    }
    act
}

/// [`act`], `register` the one named for it or the clipboard.
fn act_with(
    keys: &mut Keys,
    key: &Key,
    mods: Modifiers,
    extending: bool,
    read_only: bool,
    scrolls: bool,
    register: Register,
) -> Option<Act> {
    use Command::{Edit, Extend, Move};
    let counted = keys.count.take();
    let count = counted.unwrap_or(1);
    let waiting = keys.pending.take();
    let ctrl = mods.contains(Modifiers::CONTROL);
    let alt = mods.contains(Modifiers::ALT);
    if mods.contains(Modifiers::META) {
        return None;
    }
    let character = match key {
        Key::Character(c) if !ctrl && !alt => Some(c.as_str()),
        _ => None,
    };
    if let Some(waiting) = waiting {
        let letter = character.and_then(|c| c.chars().next());
        return Some(match (waiting, character, letter) {
            (Pending::Goto, Some("g"), _) => Act::Move(Motion::Row(counted.unwrap_or(1)), 1),
            (Pending::Goto, Some("e"), _) => {
                Act::Move(Motion::Row(counted.unwrap_or(usize::MAX)), 1)
            }
            (Pending::Goto, Some("h"), _) => Act::Move(Motion::LineStart, 1),
            (Pending::Goto, Some("l"), _) => Act::Move(Motion::LineEnd, 1),
            (Pending::Goto, Some("s"), _) => Act::Move(Motion::FirstLetter, 1),
            (Pending::Goto, Some("_"), _) => Act::Move(Motion::LastLetter(count), 1),
            (Pending::Goto, Some("E"), _) => Act::Move(Motion::WordEndBack { big: true }, count),
            (Pending::Goto, Some("t"), _) if scrolls => Act::Window(View::Top, count),
            (Pending::Goto, Some("c"), _) if scrolls => Act::Window(View::Center, count),
            (Pending::Goto, Some("b"), _) if scrolls => Act::Window(View::Bottom, count),
            (Pending::Goto, Some(c @ (";" | ",")), _) => Act::GoToChange {
                older: c == ";",
                count,
            },
            (Pending::Goto, Some("j"), _) => Act::Move(Motion::Down, count),
            (Pending::Goto, Some("k"), _) => Act::Move(Motion::Up, count),
            (Pending::Goto, Some("w"), _) => Act::ShowJumps,
            (Pending::Jump(jump), _, Some(letter)) => match jump.press(letter) {
                jump::Press::Wait(jump) => {
                    keys.pending = Some(Pending::Jump(jump));
                    Act::Wait
                }
                jump::Press::To(word) => Act::Jump(word),
                jump::Press::Miss => Act::Wait,
            },
            (Pending::Goto, Some("q"), _) if !read_only => {
                keys.pending = Some(Pending::Rewrap { around: None });
                Act::Wait
            }
            (Pending::Rewrap { around: None }, Some("i" | "a"), _) => {
                keys.pending = Some(Pending::Rewrap {
                    around: Some(character == Some("a")),
                });
                Act::Wait
            }
            (
                Pending::Rewrap {
                    around: Some(around),
                },
                Some(c),
                _,
            ) => match Object::of(c) {
                Some(object) => Act::Rewrap { object, around },
                None => Act::Wait,
            },
            (Pending::Find(find), _, Some(target)) => {
                keys.found = Some((find, target));
                Act::Move(Motion::Find { find, target }, count)
            }
            (Pending::Match, Some("m"), _) => Act::Move(Motion::Matching, 1),
            (Pending::Match, Some("s" | "r" | "d"), _) if !read_only => {
                keys.pending = Some(match character {
                    Some("s") => Pending::Surround,
                    Some("r") => Pending::Resurround { old: None },
                    _ => Pending::Unsurround,
                });
                Act::Wait
            }
            (Pending::Surround, _, Some(letter)) => Act::Surround(letter),
            (Pending::Resurround { old: None }, _, Some(letter)) => {
                keys.pending = Some(Pending::Resurround { old: Some(letter) });
                Act::Wait
            }
            (Pending::Resurround { old: Some(old) }, _, Some(new)) => Act::Resurround { old, new },
            (Pending::Unsurround, _, Some(letter)) => Act::Unsurround(letter),
            (Pending::Next { forward }, Some(" "), _) if !read_only => Act::EmptyLines {
                below: forward,
                count,
            },
            (Pending::Next { forward }, Some(c @ ("-" | "+" | "=")), _) => {
                let indent = match c {
                    "-" => Indent::Lesser,
                    "+" => Indent::Greater,
                    _ => Indent::Same,
                };
                Act::Move(
                    Motion::Indent {
                        indent,
                        forward,
                        count,
                    },
                    1,
                )
            }
            (Pending::Next { forward }, Some(c), _) => match Object::of(c) {
                Some(object) => Act::Move(Motion::NextObject { object, forward }, 1),
                None => Act::Wait,
            },
            (Pending::Match, Some("i" | "a"), _) => {
                keys.pending = Some(Pending::Object {
                    around: character == Some("a"),
                });
                Act::Wait
            }
            (Pending::Object { around }, Some(c), _) => match Object::of(c) {
                Some(object) => Act::Move(Motion::Object { object, around }, 1),
                None => Act::Wait,
            },
            (Pending::Replace, _, Some(letter)) => Act::Replace(letter),
            (Pending::View, Some("z" | "c"), _) => Act::View(View::Center),
            (Pending::View, Some("t"), _) => Act::View(View::Top),
            (Pending::View, Some("b"), _) => Act::View(View::Bottom),
            (Pending::Replace, None, None) if *key == Key::Named(NamedKey::Enter) => {
                Act::Replace('\n')
            }
            (Pending::Register, _, Some(name)) => {
                keys.register = Register::named(name);
                keys.count = counted;
                Act::Wait
            }
            // Any other key ends the wait and is spent on it.
            _ => Act::Wait,
        });
    }
    if let Some(digit) = character.and_then(|c| c.parse::<usize>().ok())
        && (digit > 0 || counted.is_some())
    {
        keys.count = Some(counted.unwrap_or(0) * 10 + digit);
        return Some(Act::Wait);
    }
    let shift = mods.contains(Modifiers::SHIFT);
    let step = |movement| match shift {
        true => Act::Run(vec![Extend(movement)], false),
        false => Act::Run(vec![Move(movement)], false),
    };
    let writes = |act: Act| (!read_only).then_some(act);
    match key {
        Key::Named(named) => match named {
            NamedKey::ArrowLeft if shift => Some(step(Movement::Left)),
            NamedKey::ArrowRight if shift => Some(step(Movement::Right)),
            NamedKey::ArrowUp if shift => Some(step(Movement::Up)),
            NamedKey::ArrowDown if shift => Some(step(Movement::Down)),
            NamedKey::ArrowLeft => Some(Act::Move(Motion::Left, count)),
            NamedKey::ArrowRight => Some(Act::Move(Motion::Right, count)),
            NamedKey::ArrowUp => Some(Act::Move(Motion::Up, count)),
            NamedKey::ArrowDown => Some(Act::Move(Motion::Down, count)),
            NamedKey::Enter if !shift => Some(Act::Move(Motion::NextLine { forward: true }, count)),
            NamedKey::Backspace if !shift => Some(Act::Move(Motion::Left, count)),
            NamedKey::Insert if !shift => Some(Act::Write { after: false }),
            NamedKey::Home => Some(Act::Move(Motion::LineStart, 1)),
            NamedKey::End => Some(Act::Move(Motion::LineEnd, 1)),
            NamedKey::PageUp => Some(step(Movement::PageUp)),
            NamedKey::PageDown => Some(step(Movement::PageDown)),
            NamedKey::Escape if extending => Some(Act::StopExtending),
            _ => None,
        },
        Key::Character(c) if ctrl && !alt => match c.as_str() {
            "d" if scrolls => Some(Act::Page {
                down: true,
                half: true,
            }),
            "u" if scrolls => Some(Act::Page {
                down: false,
                half: true,
            }),
            "f" if scrolls => Some(Act::Page {
                down: true,
                half: false,
            }),
            "b" if scrolls => Some(Act::Page {
                down: false,
                half: false,
            }),
            "e" if scrolls => Some(Act::Scroll { down: true }),
            "y" if scrolls => Some(Act::Scroll { down: false }),
            "r" => writes(Act::Run(vec![Edit(EditCommand::Redo); count], false)),
            "m" => Some(Act::Move(Motion::NextLine { forward: true }, count)),
            "a" => writes(Act::Increment(count as i64)),
            "x" => writes(Act::Increment(-(count as i64))),
            _ => None,
        },
        Key::Character(c) if alt && !ctrl && c == ";" => Some(Act::Flip),
        Key::Character(c) if alt && !ctrl && c == "." => Some(match keys.found {
            Some((find, target)) => Act::FindAgain {
                find,
                target,
                count,
            },
            None => Act::Wait,
        }),
        Key::Character(c) if alt && !ctrl && c == "C" => Some(Act::Copy {
            below: false,
            count,
        }),
        Key::Character(c) if alt && !ctrl && c == "s" => Some(Act::SplitLines),
        Key::Character(c) if alt && !ctrl && (c == "d" || c == "c") => writes(Act::Delete {
            write: c == "c",
            to: Register::Discard,
        }),
        Key::Character(c) if alt && !ctrl && c == "`" => writes(Act::Case(Case::Upper)),
        Key::Character(_) if ctrl || alt => None,
        Key::Character(c) => match c.as_str() {
            "h" => Some(Act::Move(Motion::Left, count)),
            "l" => Some(Act::Move(Motion::Right, count)),
            "j" => Some(Act::Move(Motion::Down, count)),
            "k" => Some(Act::Move(Motion::Up, count)),
            "w" => Some(Act::Move(Motion::WordStart { big: false }, count)),
            "e" => Some(Act::Move(Motion::WordEnd { big: false }, count)),
            "b" => Some(Act::Move(Motion::WordBack { big: false }, count)),
            "W" => Some(Act::Move(Motion::WordStart { big: true }, count)),
            "E" => Some(Act::Move(Motion::WordEnd { big: true }, count)),
            "B" => Some(Act::Move(Motion::WordBack { big: true }, count)),
            "0" => Some(Act::Move(Motion::LineStart, 1)),
            "$" => Some(Act::Move(Motion::LineEnd, 1)),
            "^" => Some(Act::Move(Motion::FirstLetter, 1)),
            ")" => Some(Act::Move(Motion::Sentence { forward: true }, count)),
            "(" => Some(Act::Move(Motion::Sentence { forward: false }, count)),
            "+" => Some(Act::Move(Motion::NextLine { forward: true }, count)),
            "-" => Some(Act::Move(Motion::NextLine { forward: false }, count)),
            "|" => Some(Act::Move(Motion::Column(count), 1)),
            "}" => Some(Act::Move(Motion::Paragraph { forward: true }, count)),
            "{" => Some(Act::Move(Motion::Paragraph { forward: false }, count)),
            "H" if scrolls => Some(Act::Window(View::Top, count)),
            "M" if scrolls => Some(Act::Window(View::Center, count)),
            "L" if scrolls => Some(Act::Window(View::Bottom, count)),
            "z" if scrolls => {
                keys.pending = Some(Pending::View);
                Some(Act::Wait)
            }
            "G" => Some(Act::Move(Motion::Line(counted), 1)),
            "g" => {
                keys.pending = Some(Pending::Goto);
                // For the key that ends it, as `2g_`.
                keys.count = counted;
                Some(Act::Wait)
            }
            "f" | "t" | "F" | "T" | "m" | "]" | "[" => {
                keys.pending = Some(match c.as_str() {
                    "f" => Pending::Find(Find::To),
                    "t" => Pending::Find(Find::Till),
                    "F" => Pending::Find(Find::BackTo),
                    "T" => Pending::Find(Find::BackTill),
                    "]" => Pending::Next { forward: true },
                    "[" => Pending::Next { forward: false },
                    _ => Pending::Match,
                });
                // The count is for the key that ends it.
                keys.count = counted;
                Some(Act::Wait)
            }
            "x" => Some(Act::Line(count)),
            // As rho-gui's `X` selected: the line, then the next, a line
            // a press.
            "X" => Some(Act::Line(1)),
            "D" => writes(Act::DeleteToLineEnd(count, register)),
            "Y" => Some(Act::YankLines(count, register)),
            "S" => writes(Act::SubstituteLines(register)),
            "," => Some(Act::KeepPrimary),
            "C" => Some(Act::Copy { below: true, count }),
            "_" => Some(Act::Trim),
            "s" => Some(Act::Select),
            "%" => Some(match counted {
                Some(percent) => Act::Move(Motion::Percent(percent), 1),
                None => Act::Run(vec![Command::SelectAll], false),
            }),
            ";" => Some(Act::Collapse),
            "v" => Some(Act::Extend),
            "V" => Some(Act::ExtendLine),
            "y" => Some(Act::Yank(register)),
            // Back to writing where the text comes from, not into it.
            "i" | "a" | "I" | "A" if read_only => Some(Act::Run(Vec::new(), true)),
            _ if read_only => None,
            "r" => {
                keys.pending = Some(Pending::Replace);
                Some(Act::Wait)
            }
            "~" => writes(Act::Case(Case::Switch)),
            "`" => writes(Act::Case(Case::Lower)),
            "." => writes(Act::Repeat(count)),
            "J" => writes(Act::Join),
            ">" => writes(Act::Run(vec![Edit(EditCommand::IndentLine)], false)),
            "<" => writes(Act::Run(vec![Edit(EditCommand::OutdentLine)], false)),
            "d" => writes(Act::Delete {
                write: false,
                to: register,
            }),
            "c" => writes(Act::Delete {
                write: true,
                to: register,
            }),
            "p" => writes(Act::Put(Put::After, count, register)),
            "P" => writes(Act::Put(Put::Before, count, register)),
            "R" => writes(Act::Put(Put::Replace, 1, register)),
            "\"" => {
                keys.pending = Some(Pending::Register);
                // The count goes on to the key after the register.
                keys.count = counted;
                Some(Act::Wait)
            }
            "u" => writes(Act::Run(vec![Edit(EditCommand::Undo); count], false)),
            "U" => writes(Act::Run(vec![Edit(EditCommand::Redo); count], false)),
            "i" => Some(Act::Write { after: false }),
            "a" => Some(Act::Write { after: true }),
            "I" => Some(Act::WriteFirst),
            "A" => Some(Act::Run(vec![Move(Movement::LineEnd)], true)),
            "o" => writes(Act::Run(vec![Edit(EditCommand::NewLineBelow)], true)),
            "O" => writes(Act::Run(vec![Edit(EditCommand::NewLineAbove)], true)),
            _ => None,
        },
    }
}

/// The selection the editor holds as `(anchor, caret)`, caret after the
/// letters it takes: a caret alone is the point on its letter.
fn from_region(text: &str, (anchor, caret): (usize, usize)) -> Selection<usize> {
    use std::cmp::Ordering::*;
    match anchor.cmp(&caret) {
        Equal => Selection::point(caret),
        Less => Selection {
            anchor,
            head: text.previous(caret).unwrap_or(anchor),
        },
        Greater => Selection {
            anchor: text.previous(anchor).unwrap_or(caret),
            head: caret,
        },
    }
}

/// The editor's `(anchor, caret)` for a selection: the point alone is a
/// caret on its letter.
fn to_region(text: &str, selection: Selection<usize>) -> (usize, usize) {
    use std::cmp::Ordering::*;
    let Selection { anchor, head } = selection;
    match anchor.cmp(&head) {
        Equal => (head, head),
        Less => (anchor, after(text, head)),
        Greater => (after(text, anchor), head),
    }
}

/// `text` turned to `case`.
fn turn(text: &str, case: Case) -> String {
    match case {
        Case::Lower => text.to_lowercase(),
        Case::Upper => text.to_uppercase(),
        Case::Switch => text
            .chars()
            .flat_map(|c| -> Box<dyn Iterator<Item = char>> {
                if c.is_lowercase() {
                    Box::new(c.to_uppercase())
                } else if c.is_uppercase() {
                    Box::new(c.to_lowercase())
                } else {
                    Box::new(std::iter::once(c))
                }
            })
            .collect(),
    }
}

/// What was typed between `before` and `after`: the text added in one
/// place, or `None` when text there before went too.
fn typed(before: &str, after: &str) -> Option<String> {
    let prefix: usize = before
        .chars()
        .zip(after.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let room = before.len().min(after.len()) - prefix;
    let suffix: usize = before[prefix..]
        .chars()
        .rev()
        .zip(after[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .take_while({
            let mut taken = 0;
            move |len| {
                taken += len;
                taken <= room
            }
        })
        .sum();
    (prefix + suffix == before.len()).then(|| after[prefix..after.len() - suffix].to_owned())
}

/// `J`: each break from the line of `start` up to the line of `end` (or
/// the next line, when they are one), with the spaces that indent the
/// line after it, as a space; a line of spaces joins with none.
fn joins(text: &str, start: usize, end: usize) -> Vec<(std::ops::Range<usize>, &'static str)> {
    let breaks: Vec<usize> = text.match_indices('\n').map(|(i, _)| i).collect();
    let line = |at: usize| breaks.partition_point(|&b| b < at);
    let (first, mut last) = (line(start), line(end));
    if first == last {
        last += 1;
    }
    (first..last)
        .filter_map(|line| {
            let at = *breaks.get(line)?;
            let rest = &text[at + 1..];
            let indent = rest.len() - rest.trim_start_matches([' ', '\t']).len();
            let joined = &rest[indent..];
            let blank = joined.is_empty() || joined.starts_with('\n');
            Some((at..at + 1 + indent, if blank { "" } else { " " }))
        })
        .collect()
}

impl Core {
    /// Runs a key in `NOR`; returns what it was and whether the text
    /// changed. `extending` is whether `v` is on, before and after.
    pub(crate) fn normal_key(
        &mut self,
        key: &Key,
        mods: Modifiers,
        extending: &mut bool,
    ) -> (NormalKey, bool) {
        // Back from writing: what was typed goes with the change.
        if let Some(before) = self.keys.writing.take()
            && let Some(last) = &mut self.keys.last
        {
            last.typed = typed(&before, &self.editor.text());
        }
        if !*extending {
            self.keys.linewise = false;
        }
        let scrolls = self.height == Height::Fill;
        let act = act(
            &mut self.keys,
            key,
            mods,
            *extending,
            self.read_only,
            scrolls,
        );
        // The labels of `gw` show while it waits for their letters.
        if !matches!(self.keys.pending, Some(Pending::Jump(_))) {
            self.editor.set_labels(Vec::new());
        }
        let Some(act) = act else {
            return (NormalKey::Passed, false);
        };
        if act.ends_extending() {
            *extending = false;
            self.keys.linewise = false;
        }
        if act == Act::Select {
            return (NormalKey::Select, false);
        }
        let (insert, changed) = match act {
            Act::Repeat(count) => (false, self.repeat(count)),
            act if act.changes() => {
                let (insert, changed) = self.act(act.clone(), extending);
                self.keys.last = Some(Change { act, typed: None });
                if insert {
                    self.keys.writing = Some(self.editor.text());
                }
                (insert, changed)
            }
            act => self.act(act, extending),
        };
        if changed {
            self.edited(false);
        }
        let answer = match insert {
            true => NormalKey::Insert,
            false => NormalKey::Handled,
        };
        (answer, changed)
    }

    /// After an edit, the heads to the change list: in `NOR` each
    /// selection's head, and `writing` the letter before each caret (or
    /// the caret at a line's start), as Zed's vim noted them. It reads the
    /// rope alone: writing in a long text stays cheap.
    pub(crate) fn edited(&mut self, writing: bool) {
        let rope = self.editor.rope();
        let heads = self
            .editor
            .selections()
            .into_iter()
            .map(|(anchor, caret)| {
                // As `from_region`: a selection's head is its last letter.
                let head = match anchor < caret {
                    true => rope.prev_codepoint_offset(caret).unwrap_or(anchor),
                    false => caret,
                };
                match rope.prev_codepoint_offset(head) {
                    Some(before) if writing && rope.byte_at(before) != b'\n' => before,
                    _ => head,
                }
            })
            .collect();
        self.keys.changes.push(&mut self.editor, heads);
    }

    /// Keeps the letters each selection takes in `register`, a piece
    /// each; the clipboard gets them a line each. `yank`: kept by `y`,
    /// not taken by a delete.
    fn keep(&mut self, text: &str, selections: &Selections, register: Register, yank: bool) {
        let pieces: Vec<String> = selections
            .all
            .iter()
            .map(|selection| text[selection.start()..after(text, selection.end())].to_owned())
            .collect();
        if pieces.iter().all(String::is_empty) {
            return;
        }
        // Typed by the user when the text is theirs to write and nothing
        // taken was pasted into it.
        let typed = !self.read_only
            && selections.all.iter().all(|selection| {
                let taken = selection.start()..after(text, selection.end());
                !self
                    .editor
                    .ranges()
                    .iter()
                    .any(|pasted| pasted.start < taken.end && taken.start < pasted.end)
            });
        if let Some(text) = self.registers.write(register, pieces, yank, typed) {
            self.respond(&EditorResponse {
                set_clipboard: Some(text),
                ..EditorResponse::default()
            });
        }
    }

    /// Keeps what `range` makes of each selection in `register`, as `y`
    /// (`yank`) or `d` keep the selections.
    fn keep_ranges(
        &mut self,
        text: &str,
        selections: &Selections,
        register: Register,
        yank: bool,
        range: impl Fn(Selection<usize>) -> Range<usize>,
    ) {
        let all = selections
            .all
            .iter()
            .map(|&selection| range(selection))
            .filter(|range| !range.is_empty())
            .map(|range| Selection {
                anchor: range.start,
                head: text
                    .previous(range.end)
                    .unwrap_or(range.start)
                    .max(range.start),
            })
            .collect();
        self.keep(
            text,
            &Selections {
                all,
                primary: selections.primary,
            },
            register,
            yank,
        );
    }

    /// Asks the shell for the clipboard's text, for what `then` does with
    /// it; a request made before goes unanswered.
    pub(crate) fn ask_clipboard(&mut self, then: Paste) {
        self.keys.pasting = self
            .request_clipboard()
            .map(|request| Pasting { request, then });
    }

    /// Clipboard text for the editor: typed or put as the editor asked, if
    /// it answers the request the editor waits on. A paste that answers no
    /// request is typed; one that answers another goes nowhere.
    pub(crate) fn paste(&mut self, paste: &BlitzPasteEvent) {
        let then = match paste.request {
            None => Paste::Typed,
            Some(request) => match self.keys.pasting {
                Some(pasting) if pasting.request == request => {
                    self.keys.pasting = None;
                    pasting.then
                }
                _ => return,
            },
        };
        let text = match &paste.content {
            Some(Pasted::Text(text)) => text,
            // An image goes to what the editor is in, which attaches it
            // if it takes images, wherever the paste would put text.
            Some(Pasted::Image(image)) => {
                if !self.read_only {
                    self.ask(Ask::Attach(image.clone()));
                }
                return;
            }
            // The shell could not read the clipboard
            None => {
                self.ask(Ask::Echo("paste: the clipboard holds no text or image"));
                return;
            }
        };
        let flattened;
        let text: &String = if self.height == Height::Line {
            flattened = single_line_paste(text);
            &flattened
        } else {
            text
        };
        let response = match then {
            Paste::Put(put, count) => {
                let (pieces, typed) = self.registers.pasted(text);
                self.put(put, count, &pieces, typed)
            }
            _ if self.read_only => return,
            Paste::Register => {
                let (pieces, typed) = self.registers.pasted(text);
                self.type_pieces(&pieces, typed)
            }
            Paste::Typed => {
                let response = self
                    .editor
                    .handle_input(&mut self.cx, EditorInput::Paste(text.clone()));
                self.pasted(response.text_changed);
                response
            }
        };
        if response.text_changed {
            self.edited(!matches!(then, Paste::Put(..)));
        }
        self.answered(&response);
    }

    /// `ctrl-r` and `name` while writing: what the register holds typed
    /// at each caret, as rho-gui's insert mode put a register
    /// (`vim::PushRegister`). A name no register has, or `_`, types
    /// nothing.
    pub(crate) fn type_register(&mut self, name: char) -> EditorResponse {
        let handled = EditorResponse {
            handled: true,
            ..EditorResponse::default()
        };
        let Some(register) = Register::named(name) else {
            return handled;
        };
        match self.registers.read(register) {
            Kept::Clipboard => {
                self.ask_clipboard(Paste::Register);
                handled
            }
            Kept::Pieces { pieces, typed } => self.type_pieces(&pieces, typed),
            Kept::Nothing => handled,
        }
    }

    /// Types `pieces` over each selection, a piece each when there are as
    /// many as selections, else all of them a line each at every one, as
    /// Zed pasted a register's selections; each caret goes after what it
    /// typed. They are pasted unless the user `typed` them.
    fn type_pieces(&mut self, pieces: &[String], typed: bool) -> EditorResponse {
        let regions = self.editor.selections();
        let joined = pieces.join("\n");
        let mut grown = 0isize;
        let mut edits = Vec::with_capacity(regions.len());
        let mut carets = Vec::with_capacity(regions.len());
        for (index, &(anchor, caret)) in regions.iter().enumerate() {
            let typed = match pieces.len() == regions.len() {
                true => pieces[index].as_str(),
                false => joined.as_str(),
            };
            let range = anchor.min(caret)..anchor.max(caret);
            let at = range.start.saturating_add_signed(grown) + typed.len();
            carets.push((at, at));
            grown += typed.len() as isize - range.len() as isize;
            edits.push((range, typed));
        }
        let primary = self.editor.primary();
        let changed = self.replace(&edits);
        self.pasted(changed && !typed);
        self.editor.set_selections(&mut self.cx, &carets, primary);
        EditorResponse {
            text_changed: changed,
            handled: true,
            redraw: true,
            ..EditorResponse::default()
        }
    }

    /// A register's pieces for `p`, `P` or `R`: put where it asked at
    /// each selection, and selected. As Helix pairs them: the first piece
    /// at the first selection and so on, the last at every selection
    /// past the pieces; whole lines when any piece ends a line. They are
    /// pasted unless the user `typed` them.
    fn put(&mut self, put: Put, count: usize, pieces: &[String], typed: bool) -> EditorResponse {
        let text = self.editor.text();
        let lines = pieces.iter().any(|piece| piece.ends_with('\n'));
        let changed = self.edit_each(
            &text,
            |index, selection| {
                let Some(piece) = pieces.get(index).or(pieces.last()) else {
                    return Vec::new();
                };
                let mut written = piece.repeat(count);
                let range = match put {
                    Put::Replace => selection.start()..after(&text, selection.end()),
                    Put::Before if lines => {
                        let at = text[..selection.start()].rfind('\n').map_or(0, |i| i + 1);
                        at..at
                    }
                    Put::Before => selection.start()..selection.start(),
                    Put::After if lines => {
                        let end = selection.end();
                        let at = match text[end..].find('\n') {
                            Some(i) => end + i + 1,
                            // The last line has no break to put lines after.
                            None => {
                                written.pop();
                                written.insert(0, '\n');
                                text.len()
                            }
                        };
                        at..at
                    }
                    Put::After => {
                        let at = after(&text, selection.end());
                        at..at
                    }
                };
                vec![(range, written)]
            },
            |text, selection, written| match written.first() {
                Some(written) => Selection {
                    anchor: written.start,
                    head: text
                        .previous(written.end)
                        .unwrap_or(written.start)
                        .max(written.start),
                },
                None => selection,
            },
        );
        self.pasted(changed && !typed);
        EditorResponse {
            text_changed: changed,
            handled: true,
            redraw: true,
            ..EditorResponse::default()
        }
    }

    /// What the last edit wrote was pasted, not typed, when it `changed` the
    /// text: a register's or the clipboard's letters, which the text keeps
    /// apart ([`crate::TextEditor::pasted`]).
    fn pasted(&mut self, changed: bool) {
        if !changed {
            return;
        }
        let mut pasted = self.editor.ranges().to_vec();
        pasted.extend_from_slice(self.editor.inserted());
        self.editor.set_ranges(pasted);
    }

    /// `.`: the last change made again, with what was typed after it,
    /// without writing on.
    fn repeat(&mut self, count: usize) -> bool {
        let Some(Change { act, typed }) = self.keys.last.clone() else {
            return false;
        };
        let mut changed = false;
        for _ in 0..count {
            let (insert, made) = self.act(act.clone(), &mut false);
            changed |= made;
            if insert && let Some(typed) = &typed {
                changed |= self.type_in(typed.clone());
            }
        }
        changed
    }

    /// `s`: selects each match of `query` within the selections, as `/`
    /// matches; the primary is the first in the primary selection, or the
    /// last before it. Returns how many it selected; with none, the
    /// selections stay.
    pub(crate) fn select_within(&mut self, query: &str) -> usize {
        let text = self.editor.text();
        let Selections { all, primary } = self.selections(&text);
        let mut found = Vec::new();
        let mut first = 0;
        for (index, selection) in all.iter().enumerate() {
            let (start, end) = (selection.start(), after(&text, selection.end()));
            if index == primary {
                first = found.len();
            }
            for at in search::matches(&text[start..end], query) {
                let (start, end) = (start + at.start, start + at.end);
                found.push(Selection {
                    anchor: start,
                    head: text.previous(end).unwrap_or(start).max(start),
                });
            }
        }
        if found.is_empty() {
            return 0;
        }
        let primary = first.min(found.len() - 1);
        self.set_selections(&text, &found, primary);
        found.len()
    }

    /// The letters the primary selection takes: what `*` searches for.
    pub(crate) fn primary_letters(&self) -> String {
        let text = self.editor.text();
        let Selections { all, primary } = self.selections(&text);
        let selection = all[primary];
        text[selection.start()..after(&text, selection.end())].to_owned()
    }

    /// The web address the primary selection's head is in, for `g x`.
    pub(crate) fn link_at_head(&self) -> Option<String> {
        let text = self.editor.text();
        let Selections { all, primary } = self.selections(&text);
        let head = text.letter(all[primary].head, all[primary].head);
        link_at(&text, head).map(str::to_owned)
    }

    /// The word the primary selection's head is in: what `#` searches
    /// for.
    pub(crate) fn word_at_head(&self) -> String {
        let text = self.editor.text();
        let Selections { all, primary } = self.selections(&text);
        let head = text.letter(all[primary].head, all[primary].head);
        match rho_gui_motion::object(text.as_str(), head, Object::Word { big: false }, false) {
            Some(word) => text[word.start()..after(&text, word.end())].to_owned(),
            None => String::new(),
        }
    }

    /// Every selection, as Helix holds them.
    fn selections(&self, text: &str) -> Selections {
        Selections {
            all: self
                .editor
                .selections()
                .into_iter()
                .map(|region| from_region(text, region))
                .collect(),
            primary: self.editor.primary(),
        }
    }

    fn set_selection(&mut self, text: &str, selection: Selection<usize>) {
        self.set_selections(text, &[selection], 0);
    }

    /// Selects `all`, `primary` the primary one; selections that overlap
    /// become one.
    fn set_selections(&mut self, text: &str, all: &[Selection<usize>], primary: usize) {
        let regions: Vec<_> = all.iter().map(|&s| to_region(text, s)).collect();
        self.editor.set_selections(&mut self.cx, &regions, primary);
    }

    /// Makes each selection anew with `to`; the primary stays primary.
    fn each(&mut self, text: &str, to: impl FnMut(Selection<usize>) -> Selection<usize>) {
        let Selections { all, primary } = self.selections(text);
        let all: Vec<_> = all.into_iter().map(to).collect();
        self.set_selections(text, &all, primary);
    }

    /// Writes what `edits` asks for at each selection as one change, and
    /// selects what `then` makes of each: given the text after, the
    /// selection moved with it, and where its edits wrote. An edit that
    /// would overlap one asked for before it is left out. Returns whether
    /// the text changed.
    fn edit_each(
        &mut self,
        text: &str,
        edits: impl Fn(usize, Selection<usize>) -> Vec<(Range<usize>, String)>,
        then: impl Fn(&str, Selection<usize>, &[Range<usize>]) -> Selection<usize>,
    ) -> bool {
        let Selections { all, primary } = self.selections(text);
        let mut asked: Vec<(usize, Range<usize>, String)> = all
            .iter()
            .enumerate()
            .flat_map(|(index, &selection)| {
                edits(index, selection)
                    .into_iter()
                    .filter(|(range, with)| !(range.is_empty() && with.is_empty()))
                    .map(move |(range, with)| (index, range, with))
            })
            .collect();
        asked.sort_by_key(|(_, range, _)| (range.start, range.end));
        let mut kept: Vec<(usize, Range<usize>, String)> = Vec::new();
        for edit in asked {
            if kept
                .last()
                .is_none_or(|(_, last, _)| edit.1.start >= last.end && edit.1.start != last.start)
            {
                kept.push(edit);
            }
        }
        if kept.is_empty() {
            return false;
        }
        // Where each edit wrote, in the text after.
        let mut grown = 0isize;
        let mut written: Vec<Vec<Range<usize>>> = vec![Vec::new(); all.len()];
        for (index, range, with) in &kept {
            let start = range.start.saturating_add_signed(grown);
            written[*index].push(start..start + with.len());
            grown += with.len() as isize - range.len() as isize;
        }
        // An offset no edit took, in the text after.
        let moved = |at: usize| {
            let grown: isize = kept
                .iter()
                .filter(|(_, range, _)| range.end <= at)
                .map(|(_, range, with)| with.len() as isize - range.len() as isize)
                .sum();
            at.saturating_add_signed(grown)
        };
        let replaced: Vec<_> = kept
            .iter()
            .map(|(_, range, with)| (range.clone(), with.as_str()))
            .collect();
        let changed = self.replace(&replaced);
        let after_text = self.editor.text();
        let all: Vec<_> = all
            .iter()
            .zip(&written)
            .map(|(&selection, written)| {
                let selection = Selection {
                    anchor: moved(selection.anchor),
                    head: moved(selection.head),
                };
                then(&after_text, selection, written)
            })
            .collect();
        self.set_selections(&after_text, &all, primary);
        changed
    }

    /// `mr` (`with` a new pair) and `md`: the pair `key` names around each
    /// point, written over or taken away; the selections stay on their
    /// letters.
    fn resurround(&mut self, text: &str, key: char, with: Option<(char, char)>) -> bool {
        self.edit_each(
            text,
            |_, selection| {
                let head = text.letter(selection.head, selection.head);
                let Some((open, close)) = rho_gui_motion::surrounding(text, head, key) else {
                    return Vec::new();
                };
                let (new_open, new_close) = match with {
                    Some((open, close)) => (open.to_string(), close.to_string()),
                    None => (String::new(), String::new()),
                };
                vec![(open, new_open), (close, new_close)]
            },
            |_, selection, _| selection,
        )
    }

    /// Does `act`; returns whether writing starts and whether the text
    /// changed.
    fn act(&mut self, act: Act, extending: &mut bool) -> (bool, bool) {
        let text = self.editor.text();
        let selections = self.selections(&text);
        let snaps_lines = matches!(
            act,
            Act::Move(..)
                | Act::Jump(..)
                | Act::FindAgain { .. }
                | Act::Page { .. }
                | Act::Window(..)
                | Act::Run(_, false)
        );
        let result = match act {
            Act::Wait => (false, false),
            Act::ShowJumps => {
                self.keys.pending = self.show_jumps(&text, &selections).map(Pending::Jump);
                (false, false)
            }
            Act::Jump(word) => {
                self.jump(&text, word, *extending);
                (false, false)
            }
            Act::Move(motion @ (Motion::Up | Motion::Down), count)
                if *extending && self.keys.linewise =>
            {
                if !text.is_empty() {
                    let forward = motion == Motion::Down;
                    self.each(&text, |from| {
                        let mut head = text.letter(from.head, from.head);
                        for _ in 0..count {
                            let Some(next) = rho_gui_motion::step_text_line(&*text, head, forward)
                            else {
                                break;
                            };
                            head = next;
                        }
                        rho_gui_motion::extend_lines(
                            &*text,
                            Selection {
                                anchor: text.letter(from.anchor, from.anchor),
                                head,
                            },
                        )
                    });
                }
                (false, false)
            }
            Act::Move(motion @ (Motion::Up | Motion::Down), count) => {
                self.move_lines(&text, &selections, motion, count, *extending);
                (false, false)
            }
            Act::Move(motion, count) => {
                let extending = *extending;
                self.each(&text, |from| moved(&text, from, motion, count, extending));
                (false, false)
            }
            Act::FindAgain {
                find,
                target,
                count,
            } => {
                let extending = *extending;
                let motion = Motion::Find { find, target };
                self.each(&text, |from| {
                    let mut to = moved(&text, from, motion, count, extending);
                    // A `t` or `T` already at its letter goes on to the next.
                    if to.head == from.head {
                        to = moved(&text, from, motion, count + 1, extending);
                    }
                    match extending {
                        true => to,
                        false => Selection::point(to.head),
                    }
                });
                (false, false)
            }
            Act::Run(commands, insert) => {
                let mut changed = false;
                for command in commands {
                    changed |= self.run(command);
                }
                (insert, changed)
            }
            Act::Write { after: false } => {
                self.each(&text, |selection| Selection::point(selection.start()));
                (true, false)
            }
            Act::Write { after: true } => {
                self.each(&text, |selection| {
                    Selection::point(after(&text, selection.end()))
                });
                (true, false)
            }
            Act::WriteFirst => {
                self.each(&text, |selection| {
                    Selection::point(match text.is_empty() {
                        true => 0,
                        false => {
                            let start = text.letter(selection.start(), selection.start());
                            rho_gui_motion::first_letter(&*text, start)
                        }
                    })
                });
                (true, false)
            }
            Act::Yank(register) => {
                self.keep(&text, &selections, register, true);
                (false, false)
            }
            Act::Delete { write, to } => {
                self.keep(&text, &selections, to, false);
                let changed = self.edit_each(
                    &text,
                    |_, selection| {
                        vec![(
                            selection.start()..after(&text, selection.end()),
                            String::new(),
                        )]
                    },
                    |_, selection, written| {
                        Selection::point(written.first().map_or(selection.start(), |w| w.start))
                    },
                );
                (write, changed)
            }
            Act::Line(count) => {
                if !text.is_empty() {
                    self.each(&text, |selection| {
                        let mut line = selection;
                        line.head = text.letter(line.head, line.head);
                        line.anchor = text.letter(line.anchor, line.anchor);
                        for _ in 0..count {
                            line = rho_gui_motion::select_line(&*text, line);
                        }
                        line
                    });
                }
                (false, false)
            }
            Act::Collapse => {
                self.keys.linewise = false;
                self.each(&text, |selection| Selection::point(selection.head));
                (false, false)
            }
            Act::Flip => {
                self.each(&text, |selection| Selection {
                    anchor: selection.head,
                    head: selection.anchor,
                });
                (false, false)
            }
            Act::Extend => {
                if *extending && self.keys.linewise {
                    self.keys.linewise = false;
                } else {
                    *extending = !*extending;
                    self.keys.linewise = false;
                }
                (false, false)
            }
            Act::ExtendLine => {
                if *extending && self.keys.linewise {
                    *extending = false;
                    self.keys.linewise = false;
                } else {
                    *extending = true;
                    self.keys.linewise = true;
                    if !text.is_empty() {
                        self.each(&text, |selection| {
                            let selection = Selection {
                                anchor: text.letter(selection.anchor, selection.anchor),
                                head: text.letter(selection.head, selection.head),
                            };
                            rho_gui_motion::extend_lines(&*text, selection)
                        });
                    }
                }
                (false, false)
            }
            Act::StopExtending => {
                self.keys.linewise = false;
                (false, false)
            }
            Act::Replace(letter) => {
                let changed = self.rewrite(&text, |taken| {
                    taken
                        .graphemes(true)
                        .map(|g| {
                            if g.starts_with(['\r', '\n']) {
                                g.chars().next()
                            } else {
                                Some(letter)
                            }
                        })
                        .flatten()
                        .collect()
                });
                (false, changed)
            }
            Act::Case(case) => (false, self.rewrite(&text, |taken| turn(taken, case))),
            Act::Increment(delta) => {
                let selected = |selection: Selection<usize>| {
                    (selection.anchor != selection.head)
                        .then(|| selection.start()..after(&text, selection.end()))
                };
                let changed = self.edit_each(
                    &text,
                    |_, selection| {
                        let head = text.letter(selection.head, selection.head);
                        number::increments(&text, head, selected(selection), delta)
                    },
                    |text, selection, written| match written.last() {
                        // On the number's last letter; from a selection, its start.
                        Some(last) if selection.anchor == selection.head => {
                            Selection::point(text.previous(last.end).unwrap_or(0))
                        }
                        Some(_) => Selection::point(selection.start()),
                        None => selection,
                    },
                );
                (false, changed)
            }
            Act::Repeat(count) => (false, self.repeat(count)),
            Act::Put(put, count, register) => match self.registers.read(register) {
                Kept::Clipboard => {
                    self.ask_clipboard(Paste::Put(put, count));
                    (false, false)
                }
                Kept::Pieces { pieces, typed } => {
                    (false, self.put(put, count, &pieces, typed).text_changed)
                }
                Kept::Nothing => (false, false),
            },
            Act::Join => {
                let mut edits: Vec<_> = selections
                    .all
                    .iter()
                    .flat_map(|selection| joins(&text, selection.start(), selection.end()))
                    .collect();
                // Selections on one line join it once.
                edits.sort_by_key(|(range, _)| range.start);
                edits.dedup_by_key(|(range, _)| range.start);
                (false, self.replace(&edits))
            }
            Act::Page { down, half } => {
                let line_height = self.editor.line_height(&mut self.cx);
                let rows = (self.size.height / line_height).floor();
                let rows = match half {
                    true => rows / 2.0,
                    // As vim's, two rows stay in view.
                    false => rows - 2.0,
                };
                let motion = match down {
                    true => Motion::Down,
                    false => Motion::Up,
                };
                self.move_lines(
                    &text,
                    &selections,
                    motion,
                    rows.floor().max(1.0) as usize,
                    false,
                );
                (false, false)
            }
            Act::Scroll { down } => {
                let line_height = self.editor.line_height(&mut self.cx);
                let mut offset = self.editor.scroll_offset();
                offset.y += if down { line_height } else { -line_height };
                self.editor.set_scroll_offset(offset);
                // The caret stays in view, as vim keeps it.
                let caret = self.editor.caret_rect(&mut self.cx);
                if caret.y0 < 0.0 {
                    self.move_lines(&text, &selections, Motion::Down, 1, false);
                } else if caret.y1 > self.size.height {
                    self.move_lines(&text, &selections, Motion::Up, 1, false);
                }
                (false, false)
            }
            Act::View(view) => {
                let line_height = self.editor.line_height(&mut self.cx);
                // The caret first, as laying it out may scroll to it.
                let caret = self.editor.caret_rect(&mut self.cx);
                let mut offset = self.editor.scroll_offset();
                let top = caret.y0 + offset.y;
                offset.y = match view {
                    View::Top => top,
                    View::Center => top - (self.size.height - line_height) / 2.0,
                    View::Bottom => top + line_height - self.size.height,
                };
                self.editor.set_scroll_offset(offset);
                (false, false)
            }
            Act::GoToChange { older, count } => {
                if let Some(heads) = self.keys.changes.go(&self.editor, older, count) {
                    let last = text.previous(text.len()).unwrap_or(0);
                    let points: Vec<_> = heads
                        .iter()
                        .map(|&head| Selection::point(head.min(last)))
                        .collect();
                    let primary = points.len() - 1;
                    self.set_selections(&text, &points, primary);
                }
                (false, false)
            }
            Act::Window(view, count) => {
                let line_height = self.editor.line_height(&mut self.cx);
                let caret = self.editor.caret_rect(&mut self.cx);
                let scroll = self.editor.scroll_offset().y;
                let last = self.editor.rows(&mut self.cx).saturating_sub(1) as isize;
                // In rows, as Zed's `window_top`, `window_middle` and
                // `window_bottom` count them, with its scroll margin of 3.
                let row = |y: f64| (y / line_height + 1e-6).floor() as isize;
                let (top, caret) = (row(scroll), row(caret.y0 + scroll));
                let visible = self.size.height / line_height;
                let times = count as isize - 1;
                let to = match view {
                    View::Top => {
                        let times = if top != 0 { times.max(3) } else { times };
                        (top + times).min(top + visible as isize).min(last)
                    }
                    View::Center => top + (visible as isize).min(last - top) / 2,
                    View::Bottom => {
                        let into = scroll / line_height - top as f64;
                        let bottom = top + (visible + into - 1.0).floor() as isize;
                        let times = if bottom < last { times.max(3) } else { times };
                        (bottom.min(last) - times).max(top)
                    }
                };
                let motion = if to < caret { Motion::Up } else { Motion::Down };
                let rows = to.abs_diff(caret);
                self.move_lines(&text, &selections, motion, rows, *extending);
                (false, false)
            }
            Act::Surround(letter) => {
                let (open, close) = rho_gui_motion::surround_pair(letter);
                let changed = self.edit_each(
                    &text,
                    |_, selection| {
                        let (start, end) = (selection.start(), after(&text, selection.end()));
                        vec![(start..end, format!("{open}{}{close}", &text[start..end]))]
                    },
                    // The pair is selected with what it holds, as Helix
                    // does, so surrounds compose.
                    |text, selection, written| {
                        let Some(written) = written.first() else {
                            return selection;
                        };
                        let last = text.previous(written.end).unwrap_or(written.start);
                        match selection.anchor <= selection.head {
                            true => Selection {
                                anchor: written.start,
                                head: last,
                            },
                            false => Selection {
                                anchor: last,
                                head: written.start,
                            },
                        }
                    },
                );
                (false, changed)
            }
            Act::Resurround { old, new } => {
                let (open, close) = rho_gui_motion::surround_pair(new);
                (false, self.resurround(&text, old, Some((open, close))))
            }
            Act::Unsurround(letter) => (false, self.resurround(&text, letter, None)),
            Act::Rewrap { object, around } => {
                let changed = self.edit_each(
                    &text,
                    |_, selection| {
                        let head = text.letter(selection.head, selection.head);
                        rho_gui_motion::object(text.as_str(), head, object, around).map_or_else(
                            Vec::new,
                            |taken| {
                                rewrap::rewraps(
                                    &text,
                                    lines_of(&text, taken.start(), taken.end(), 1),
                                )
                            },
                        )
                    },
                    // To the start of the line the point's letter is on.
                    |text, selection, _| {
                        let at = selection.head.min(text.len());
                        Selection::point(text[..at].rfind('\n').map_or(0, |i| i + 1))
                    },
                );
                (false, changed)
            }
            Act::DeleteToLineEnd(count, register) => {
                let taken = |selection: Selection<usize>| {
                    selection.start()
                        ..lines_of(&text, selection.start(), selection.start(), count).end
                };
                self.keep_ranges(&text, &selections, register, false, taken);
                let changed = self.edit_each(
                    &text,
                    |_, selection| vec![(taken(selection), String::new())],
                    // On the letter before the break it would sit on, as
                    // the point does in `NOR`.
                    |text, selection, _| {
                        let at = selection.start();
                        let on_break = text[at..].starts_with('\n') || at >= text.len();
                        match on_break && at > 0 && !text[..at].ends_with('\n') {
                            true => Selection::point(text.previous(at).unwrap_or(at)),
                            false => Selection::point(at),
                        }
                    },
                );
                (false, changed)
            }
            Act::YankLines(count, register) => {
                self.keep_ranges(&text, &selections, register, true, |selection| {
                    let lines = lines_of(&text, selection.start(), selection.end(), count);
                    // With the last line's break.
                    lines.start..(lines.end + usize::from(text[lines.end..].starts_with('\n')))
                });
                (false, false)
            }
            Act::SubstituteLines(register) => {
                let taken = |selection: Selection<usize>| {
                    let lines = lines_of(&text, selection.start(), selection.end(), 1);
                    let indent = text[lines.clone()].len() - text[lines.clone()].trim_start().len();
                    (lines.start + indent).min(lines.end)..lines.end
                };
                self.keep_ranges(&text, &selections, register, false, taken);
                let changed = self.edit_each(
                    &text,
                    |_, selection| vec![(taken(selection), String::new())],
                    |_, selection, written| {
                        Selection::point(written.first().map_or(selection.start(), |w| w.start))
                    },
                );
                (true, changed)
            }
            Act::EmptyLines { below, count } => {
                let changed = self.edit_each(
                    &text,
                    |_, selection| {
                        let head = text.letter(selection.head, selection.head);
                        let at = match below {
                            true => text[head..].find('\n').map_or(text.len(), |end| head + end),
                            false => text[..head].rfind('\n').map_or(0, |end| end + 1),
                        };
                        vec![(at..at, "\n".repeat(count))]
                    },
                    |_, selection, _| selection,
                );
                (false, changed)
            }
            Act::KeepPrimary => {
                self.set_selection(&text, selections.all[selections.primary]);
                (false, false)
            }
            Act::Copy { below, count } => {
                let (all, primary) = copies(&text, &selections, below, count);
                self.set_selections(&text, &all, primary);
                (false, false)
            }
            Act::Trim => {
                let (all, primary) = trimmed(&text, &selections);
                self.set_selections(&text, &all, primary);
                (false, false)
            }
            Act::SplitLines => {
                let (all, primary) = split_lines(&text, &selections);
                self.set_selections(&text, &all, primary);
                (false, false)
            }
            // `normal_key` hands it to the screen.
            Act::Select => (false, false),
        };
        if snaps_lines && *extending && self.keys.linewise && !text.is_empty() {
            self.each(&text, |selection| {
                let selection = Selection {
                    anchor: text.letter(selection.anchor, selection.anchor),
                    head: text.letter(selection.head, selection.head),
                };
                rho_gui_motion::extend_lines(&*text, selection)
            });
        }
        result
    }

    /// Writes `with` of the letters each selection takes in their place,
    /// and selects what it wrote as they were selected.
    fn rewrite(&mut self, text: &str, with: impl Fn(&str) -> String) -> bool {
        self.edit_each(
            text,
            |_, selection| {
                let (start, end) = (selection.start(), after(text, selection.end()));
                match start == end {
                    true => Vec::new(),
                    false => vec![(start..end, with(&text[start..end]))],
                }
            },
            |text, selection, written| {
                let Some(written) = written.first() else {
                    return selection;
                };
                let last = text
                    .previous(written.end)
                    .unwrap_or(written.start)
                    .max(written.start);
                match (
                    selection.anchor == selection.head,
                    selection.anchor < selection.head,
                ) {
                    (true, _) => Selection::point(written.start),
                    (false, true) => Selection {
                        anchor: written.start,
                        head: last,
                    },
                    (false, false) => Selection {
                        anchor: last,
                        head: written.start,
                    },
                }
            },
        )
    }

    fn replace(&mut self, edits: &[(Range<usize>, impl AsRef<str>)]) -> bool {
        let edits: Vec<_> = edits
            .iter()
            .map(|(range, with)| (range.clone(), with.as_ref()))
            .collect();
        let response = self.editor.replace(&mut self.cx, &edits);
        self.respond(&response);
        response.text_changed
    }

    /// `j`, `k`, `ctrl-d`, `ctrl-u`: each head down or up `count` drawn
    /// lines, keeping its column from one line to the next; in `v`, each
    /// anchor stays.
    fn move_lines(
        &mut self,
        text: &str,
        from: &Selections,
        motion: Motion,
        count: usize,
        extending: bool,
    ) {
        // Rows stop on the first and last row, as Helix's do, where the arrows
        // would go on to the start or end of the text.
        let rows = count as isize;
        let movement = Movement::Rows(if motion == Motion::Up { -rows } else { rows });
        let heads: Vec<_> = from.all.iter().map(|s| Selection::point(s.head)).collect();
        if heads != from.all || extending {
            self.set_selections(text, &heads, from.primary);
        }
        self.run(Command::Move(movement));
        let carets = self.editor.selections();
        if extending && carets.len() == from.all.len() {
            let all: Vec<_> = from
                .all
                .iter()
                .zip(carets)
                .map(|(from, (_, head))| Selection {
                    anchor: from.anchor,
                    head,
                })
                .collect();
            self.set_selections(text, &all, self.editor.primary());
        }
    }
}

/// Every selection, in order through the text, and which is primary.
#[derive(Clone, Debug, PartialEq)]
struct Selections {
    all: Vec<Selection<usize>>,
    primary: usize,
}

/// Where `motion` goes from `from`, `count` times: in `v`, the head alone.
fn moved(
    text: &str,
    from: Selection<usize>,
    motion: Motion,
    count: usize,
    extending: bool,
) -> Selection<usize> {
    let mut next = from;
    for _ in 0..count {
        let Some(to) = motion_to(text, next, motion) else {
            break;
        };
        next = match extending {
            true => Selection {
                anchor: from.anchor,
                head: to.head,
            },
            false => to,
        };
    }
    // A count of finds selects from where the first started.
    if let (Motion::Find { .. }, false) = (motion, extending)
        && next != from
    {
        next.anchor = from.head;
    }
    next
}

/// `C`, `alt-C`: each selection, then copies of it on the lines below or
/// above, a count of them, each on the next lines whose letters reach as
/// far as both its ends; the copy of the primary made last is primary.
fn copies(
    text: &str,
    from: &Selections,
    below: bool,
    count: usize,
) -> (Vec<Selection<usize>>, usize) {
    let starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    // The line an offset is on, and how many letters into it.
    let place = |at: usize| {
        let line = starts.partition_point(|&start| start <= at) - 1;
        (line, text[starts[line]..at].chars().count())
    };
    // The letter `column` letters into `line`, its break counted.
    let letter = |line: usize, column: usize| {
        let start = *starts.get(line)?;
        let end = starts.get(line + 1).copied().unwrap_or(text.len());
        text[start..end]
            .char_indices()
            .nth(column)
            .map(|(i, _)| start + i)
    };
    let mut all = Vec::new();
    let mut primary = 0;
    for (index, &selection) in from.all.iter().enumerate() {
        if index == from.primary {
            primary = all.len();
        }
        all.push(selection);
        let (anchor, head) = (place(selection.anchor), place(selection.head));
        let height = anchor.0.abs_diff(head.0) + 1;
        let mut made = 0;
        let mut step = 1;
        while made < count {
            let shifted = |line: usize| match below {
                true => Some(line + step * height).filter(|&line| line < starts.len()),
                false => line.checked_sub(step * height),
            };
            let (Some(anchor_line), Some(head_line)) = (shifted(anchor.0), shifted(head.0)) else {
                break;
            };
            if let (Some(anchor), Some(head)) =
                (letter(anchor_line, anchor.1), letter(head_line, head.1))
            {
                if index == from.primary {
                    primary = all.len();
                }
                all.push(Selection { anchor, head });
                made += 1;
            }
            step += 1;
        }
    }
    (all, primary)
}

/// `_`: each selection without the spaces and breaks at its ends. One of
/// spaces alone goes, unless every one is; the primary, gone, passes to
/// the one before it.
fn trimmed(text: &str, from: &Selections) -> (Vec<Selection<usize>>, usize) {
    let trim = |selection: Selection<usize>| {
        let (start, end) = (selection.start(), after(text, selection.end()));
        let taken = &text[start..end];
        let first = start + (taken.len() - taken.trim_start().len());
        let past = end - (taken.len() - taken.trim_end().len());
        if first >= past {
            return None;
        }
        let last = text.previous(past).unwrap_or(first).max(first);
        Some(match selection.anchor <= selection.head {
            true => Selection {
                anchor: first,
                head: last,
            },
            false => Selection {
                anchor: last,
                head: first,
            },
        })
    };
    let kept: Vec<(usize, Selection<usize>)> = from
        .all
        .iter()
        .enumerate()
        .filter_map(|(index, &selection)| Some((index, trim(selection)?)))
        .collect();
    if kept.is_empty() {
        return (from.all.clone(), from.primary);
    }
    let primary = kept
        .iter()
        .rposition(|&(index, _)| index <= from.primary)
        .unwrap_or(0);
    (
        kept.into_iter().map(|(_, selection)| selection).collect(),
        primary,
    )
}

/// `alt-s`: each selection split into the lines it takes, its breaks
/// left out; a selection of breaks alone stays. The primary's last line
/// is primary.
fn split_lines(text: &str, from: &Selections) -> (Vec<Selection<usize>>, usize) {
    let mut all = Vec::new();
    let mut primary = 0;
    for (index, &selection) in from.all.iter().enumerate() {
        let (start, end) = (selection.start(), after(text, selection.end()));
        let mut lines = Vec::new();
        let mut line = start;
        for (at, _) in text[start..end].match_indices('\n') {
            let at = start + at;
            let past = match text[..at].ends_with('\r') {
                true => at - 1,
                false => at,
            };
            if past > line {
                lines.push(line..past);
            }
            line = at + 1;
        }
        if line < end {
            lines.push(line..end);
        }
        match lines.is_empty() {
            true => all.push(selection),
            false => all.extend(lines.into_iter().map(|line| {
                Selection {
                    anchor: line.start,
                    head: text
                        .previous(line.end)
                        .unwrap_or(line.start)
                        .max(line.start),
                }
            })),
        }
        if index == from.primary {
            primary = all.len() - 1;
        }
    }
    (all, primary)
}

/// Where `motion` goes from `selection`'s head, as a selection; `None`
/// where it cannot go.
/// The http or https address byte `at` of `text` is in, as rho-gui's
/// `g x` found one: in the run of letters between spaces, from its
/// scheme, without the stops and closing brackets after it.
fn link_at(text: &str, at: usize) -> Option<&str> {
    let start = text[..at].rfind(char::is_whitespace).map_or(0, |space| {
        space + text[space..].chars().next().map_or(1, char::len_utf8)
    });
    let end = text[at..]
        .find(char::is_whitespace)
        .map_or(text.len(), |space| at + space);
    let run = &text[start..end];
    let scheme = ["https://", "http://"]
        .iter()
        .filter_map(|scheme| run.find(scheme))
        .min()?;
    let mut link = &run[scheme..];
    // A closing bracket ends the link unless the link opened it.
    loop {
        let trimmed = link.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '"']);
        let trimmed = match trimmed.chars().last() {
            Some(close @ (')' | ']' | '}' | '>')) => {
                let open = match close {
                    ')' => '(',
                    ']' => '[',
                    '}' => '{',
                    _ => '<',
                };
                match trimmed.matches(open).count() < trimmed.matches(close).count() {
                    true => &trimmed[..trimmed.len() - 1],
                    false => trimmed,
                }
            }
            _ => trimmed,
        };
        if trimmed.len() == link.len() {
            break;
        }
        link = trimmed;
    }
    let link_start = start + scheme;
    (link_start <= at && at < link_start + link.len() && link.len() > "https://".len())
        .then_some(link)
}

/// The bytes of the lines from the one `first` is on through the one
/// `count - 1` below the one `last` is on, without the last one's break.
fn lines_of(text: &str, first: usize, last: usize, count: usize) -> Range<usize> {
    let start = text[..first.min(text.len())]
        .rfind('\n')
        .map_or(0, |i| i + 1);
    let line_end = |at: usize| text[at..].find('\n').map_or(text.len(), |i| at + i);
    let mut end = line_end(last.min(text.len()));
    for _ in 1..count {
        if end >= text.len() {
            break;
        }
        end = line_end(end + 1);
    }
    start..end
}

fn motion_to(text: &str, selection: Selection<usize>, motion: Motion) -> Option<Selection<usize>> {
    use rho_gui_motion as m;
    let point = |at| Some(Selection::point(at));
    if text.is_empty() {
        return None;
    }
    // The text's end, where a motion may run out, is its last letter.
    let last = |at: usize| match at < text.len() {
        true => at,
        false => text.previous(text.len()).unwrap_or(0),
    };
    // The caret may sit after the last letter, where writing left it: it
    // moves from that letter.
    let head = text.letter(selection.head, selection.head);
    match motion {
        Motion::Left => text.previous(selection.head).map(Selection::point),
        Motion::Right => text.next(head).map(Selection::point),
        Motion::Up | Motion::Down => None,
        Motion::WordStart { big } => m::next_word_start(text, head, big),
        Motion::WordEnd { big } => m::next_word_end(text, head, big),
        Motion::WordBack { big } => m::previous_word_start(text, selection.head, big),
        Motion::LineStart => point(m::text_line(text, head).0),
        Motion::LineEnd => point(m::line_end(text, head)),
        Motion::FirstLetter => point(m::first_letter(text, head)),
        Motion::Row(line) => point(m::line_at_column(text, head, line)),
        Motion::Line(line) => {
            // A last break ends the last line rather than starting one.
            let lines = text.strip_suffix('\n').unwrap_or(text);
            let starts = std::iter::once(0).chain(lines.match_indices('\n').map(|(i, _)| i + 1));
            let start = match line {
                Some(line) => starts.take(line.max(1)).last(),
                None => starts.last(),
            };
            start.and_then(|start| point(m::first_letter(text, start)))
        }
        Motion::Matching => point(m::matching_bracket(text, head)?),
        Motion::NextObject { object, forward } => m::next_object(text, selection, object, forward),
        Motion::Paragraph { forward: true } => point(m::next_paragraph(text, head)),
        Motion::Paragraph { forward: false } => point(m::previous_paragraph(text, selection.head)),
        Motion::Find { find, target } => m::find_letter(text, head, find, target),
        Motion::Object { object, around } => m::object(text, head, object, around),
        Motion::Sentence { forward: true } => point(last(m::next_sentence(text, head))),
        Motion::Sentence { forward: false } => point(m::previous_sentence(text, head)),
        Motion::NextLine { forward } => {
            point(m::line_start(text, head, if forward { 1 } else { -1 }))
        }
        Motion::Column(column) => point(m::column(text, head, column)),
        Motion::LastLetter(count) => point(m::last_letter(text, head, count)),
        Motion::Percent(percent) => point(m::percent(text, head, percent)),
        Motion::WordEndBack { big } => point(m::previous_word_end(text, head, big)),
        Motion::Indent {
            indent,
            forward,
            count,
        } => point(m::indent_line(text, head, count, forward, indent)),
    }
}

mod changes;
mod jump;
mod number;
mod rewrap;
/// Flattens clipboard text pasted into a single-line prompt editor so trailing
/// or embedded line breaks never push the caret onto an invisible second line.
fn single_line_paste(text: &str) -> String {
    let trimmed = text.trim_matches(['\r', '\n']);
    let mut out = String::with_capacity(trimmed.len());
    let mut chars = trimmed.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(' ');
            }
            '\n' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests;
