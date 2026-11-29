//! rho's keys in `NOR`, as Helix reads them (rho-gui's editor ran Zed's
//! Helix mode): a selection takes the letters at both its ends, and a
//! motion selects what it moves over, as the reader's do
//! ([`rho_gui_motion`]). A count typed first repeats the key after it,
//! and `v` keeps the anchor where it is while the head moves.

use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::{Key, Modifiers, NamedKey};
use parley_code_editor::{Command, EditCommand, Movement};
use rho_gui_motion::{Find, Letters as _, Object, Selection};

use crate::Height;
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

/// A key that waits for the key after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
}

/// What `NOR` holds between one key and the next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Keys {
    pending: Option<Pending>,
    count: Option<usize>,
}

impl Keys {
    /// Whether the next key ends one that waits, such as the letter
    /// after `f`.
    pub(crate) fn waiting(&self) -> bool {
        self.pending.is_some()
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
    /// `gs`.
    FirstLetter,
    /// `gg`.
    Top,
    /// `G`: the start of a line counted from 1, or of the last.
    Line(Option<usize>),
    /// `ge`: the last letter.
    Bottom,
    Find {
        find: Find,
        target: char,
    },
    Object {
        object: Object,
        around: bool,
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
    /// `d`, or `c` to write in its place.
    Delete { write: bool },
    /// `x`: the line, or the next as well, a count of times.
    Line(usize),
    /// `;`: the selection back to its head.
    Collapse,
    /// `alt-;`: the anchor and the head change places.
    Flip,
    /// `v`.
    Extend,
    /// `escape` while extending.
    StopExtending,
    /// `r` and its letter over every letter selected but a break.
    Replace(char),
    /// `~`.
    SwitchCase,
    /// `J`: the lines the selection is on, or this and the next, made one.
    Join,
    /// `ctrl-d`, `ctrl-u`: half the editor's height down or up.
    HalfPage { down: bool },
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
            Act::Write { .. }
            | Act::WriteFirst
            | Act::Delete { .. }
            | Act::Replace(_)
            | Act::SwitchCase
            | Act::Join
            | Act::StopExtending => true,
            Act::Wait
            | Act::Move(..)
            | Act::Line(_)
            | Act::Collapse
            | Act::Flip
            | Act::Extend
            | Act::HalfPage { .. } => false,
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
    use Command::{Edit, Extend, Move};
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
            (Pending::Goto, Some("g"), _) => Act::Move(Motion::Top, 1),
            (Pending::Goto, Some("e"), _) => Act::Move(Motion::Bottom, 1),
            (Pending::Goto, Some("h"), _) => Act::Move(Motion::LineStart, 1),
            (Pending::Goto, Some("l"), _) => Act::Move(Motion::LineEnd, 1),
            (Pending::Goto, Some("s"), _) => Act::Move(Motion::FirstLetter, 1),
            (Pending::Find(find), _, Some(target)) => {
                Act::Move(Motion::Find { find, target }, count)
            }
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
            (Pending::Replace, None, None) if *key == Key::Named(NamedKey::Enter) => {
                Act::Replace('\n')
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
            NamedKey::Home => Some(Act::Move(Motion::LineStart, 1)),
            NamedKey::End => Some(Act::Move(Motion::LineEnd, 1)),
            NamedKey::PageUp => Some(step(Movement::PageUp)),
            NamedKey::PageDown => Some(step(Movement::PageDown)),
            NamedKey::Escape if extending => Some(Act::StopExtending),
            _ => None,
        },
        Key::Character(c) if ctrl && !alt && scrolls => match c.as_str() {
            "d" => Some(Act::HalfPage { down: true }),
            "u" => Some(Act::HalfPage { down: false }),
            _ => None,
        },
        Key::Character(c) if alt && !ctrl && c == ";" => Some(Act::Flip),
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
            "G" => Some(Act::Move(Motion::Line(counted), 1)),
            "g" => {
                keys.pending = Some(Pending::Goto);
                Some(Act::Wait)
            }
            "f" | "t" | "F" | "T" | "m" => {
                keys.pending = Some(match c.as_str() {
                    "f" => Pending::Find(Find::To),
                    "t" => Pending::Find(Find::Till),
                    "F" => Pending::Find(Find::BackTo),
                    "T" => Pending::Find(Find::BackTill),
                    _ => Pending::Match,
                });
                // The count is for the key that ends it.
                keys.count = counted;
                Some(Act::Wait)
            }
            "x" => Some(Act::Line(count)),
            "%" => Some(Act::Run(vec![Command::SelectAll], false)),
            ";" => Some(Act::Collapse),
            "v" => Some(Act::Extend),
            "y" => Some(Act::Run(vec![Edit(EditCommand::ClipboardCopy)], false)),
            // Back to writing where the text comes from, not into it.
            "i" | "a" | "I" | "A" if read_only => Some(Act::Run(Vec::new(), true)),
            _ if read_only => None,
            "r" => {
                keys.pending = Some(Pending::Replace);
                Some(Act::Wait)
            }
            "~" => writes(Act::SwitchCase),
            "J" => writes(Act::Join),
            ">" => writes(Act::Run(vec![Edit(EditCommand::IndentLine)], false)),
            "<" => writes(Act::Run(vec![Edit(EditCommand::OutdentLine)], false)),
            "d" => writes(Act::Delete { write: false }),
            "c" => writes(Act::Delete { write: true }),
            "p" => writes(Act::Run(vec![Command::Paste], false)),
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

/// Where the letter at `at` ends: the byte after it.
fn after(text: &str, at: usize) -> usize {
    at + text[at..].chars().next().map_or(0, char::len_utf8)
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

/// `~`: lower case to upper and upper to lower.
fn switch_case(text: &str) -> String {
    text.chars()
        .flat_map(|c| -> Box<dyn Iterator<Item = char>> {
            if c.is_lowercase() {
                Box::new(c.to_uppercase())
            } else if c.is_uppercase() {
                Box::new(c.to_lowercase())
            } else {
                Box::new(std::iter::once(c))
            }
        })
        .collect()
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
        let scrolls = self.height == Height::Fill;
        let Some(act) = act(
            &mut self.keys,
            key,
            mods,
            *extending,
            self.read_only,
            scrolls,
        ) else {
            return (NormalKey::Passed, false);
        };
        if act.ends_extending() {
            *extending = false;
        }
        let (insert, changed) = self.act(act, extending);
        let answer = match insert {
            true => NormalKey::Insert,
            false => NormalKey::Handled,
        };
        (answer, changed)
    }

    /// The primary selection, as Helix holds it.
    fn selection(&self, text: &str) -> Selection<usize> {
        let caret = self.editor.caret();
        let regions = self.editor.selections();
        let region = regions
            .iter()
            .find(|&&(_, end)| end == caret)
            .copied()
            .unwrap_or((caret, caret));
        from_region(text, region)
    }

    fn set_selection(&mut self, text: &str, selection: Selection<usize>) {
        let (anchor, caret) = to_region(text, selection);
        self.editor.select(&mut self.cx, anchor, caret);
    }

    /// Does `act`; returns whether writing starts and whether the text
    /// changed.
    fn act(&mut self, act: Act, extending: &mut bool) -> (bool, bool) {
        let text = self.editor.text();
        let selection = self.selection(&text);
        match act {
            Act::Wait => (false, false),
            Act::Move(motion, count) => {
                self.move_by(&text, selection, motion, count, *extending);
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
                let at = selection.start();
                self.editor.select(&mut self.cx, at, at);
                (true, false)
            }
            Act::Write { after: true } => {
                let at = after(&text, selection.end());
                self.editor.select(&mut self.cx, at, at);
                (true, false)
            }
            Act::WriteFirst => {
                let at = match text.is_empty() {
                    true => 0,
                    false => {
                        let start = text.letter(selection.start(), selection.start());
                        rho_gui_motion::first_letter(&*text, start)
                    }
                };
                self.editor.select(&mut self.cx, at, at);
                (true, false)
            }
            Act::Delete { write } => {
                let (anchor, caret) = to_region(&text, selection);
                let changed = match anchor == caret {
                    true => self.run(Command::Edit(EditCommand::DeleteForward)),
                    false => {
                        self.editor.select(&mut self.cx, anchor, caret);
                        self.run(Command::Edit(EditCommand::DeleteBackward))
                    }
                };
                (write, changed)
            }
            Act::Line(count) => {
                if !text.is_empty() {
                    let mut line = selection;
                    line.head = text.letter(line.head, line.head);
                    line.anchor = text.letter(line.anchor, line.anchor);
                    for _ in 0..count {
                        line = rho_gui_motion::select_line(&*text, line);
                    }
                    self.set_selection(&text, line);
                }
                (false, false)
            }
            Act::Collapse => {
                self.set_selection(&text, Selection::point(selection.head));
                (false, false)
            }
            Act::Flip => {
                self.set_selection(
                    &text,
                    Selection {
                        anchor: selection.head,
                        head: selection.anchor,
                    },
                );
                (false, false)
            }
            Act::Extend => {
                *extending = !*extending;
                (false, false)
            }
            Act::StopExtending => (false, false),
            Act::Replace(letter) => {
                let changed = self.rewrite(&text, selection, |taken| {
                    taken
                        .chars()
                        .map(|c| if c == '\n' { c } else { letter })
                        .collect()
                });
                (false, changed)
            }
            Act::SwitchCase => (false, self.rewrite(&text, selection, switch_case)),
            Act::Join => {
                let edits = joins(&text, selection.start(), selection.end());
                (false, self.replace(&edits))
            }
            Act::HalfPage { down } => {
                let line_height = self.editor.line_height(&mut self.cx);
                let rows = (self.size.height / line_height / 2.0).floor().max(1.0) as usize;
                let movement = match down {
                    true => Movement::Down,
                    false => Movement::Up,
                };
                self.set_selection(&text, Selection::point(selection.head));
                for _ in 0..rows {
                    self.run(Command::Move(movement));
                }
                (false, false)
            }
        }
    }

    /// Writes `with` of the letters selected in their place, and selects
    /// what it wrote as they were selected.
    fn rewrite(
        &mut self,
        text: &str,
        selection: Selection<usize>,
        with: impl Fn(&str) -> String,
    ) -> bool {
        let (start, end) = (selection.start(), after(text, selection.end()));
        if start == end {
            return false;
        }
        let written = with(&text[start..end]);
        let changed = self.replace(&[(start..end, &written)]);
        let text = self.editor.text();
        let last = text
            .previous(start + written.len())
            .unwrap_or(start)
            .max(start);
        let rewritten = match (
            selection.anchor == selection.head,
            selection.anchor < selection.head,
        ) {
            (true, _) => Selection::point(start),
            (false, true) => Selection {
                anchor: start,
                head: last,
            },
            (false, false) => Selection {
                anchor: last,
                head: start,
            },
        };
        self.set_selection(&text, rewritten);
        changed
    }

    fn replace(&mut self, edits: &[(std::ops::Range<usize>, &str)]) -> bool {
        let response = self.editor.replace(&mut self.cx, edits);
        self.respond(&response);
        response.text_changed
    }

    /// Moves by `motion`, `count` times: in `v`, the head alone.
    fn move_by(
        &mut self,
        text: &str,
        from: Selection<usize>,
        motion: Motion,
        count: usize,
        extending: bool,
    ) {
        if let Motion::Up | Motion::Down = motion {
            let movement = match motion {
                Motion::Up => Movement::Up,
                _ => Movement::Down,
            };
            // The editor goes by drawn line, keeping its column from one
            // line to the next while the point alone moves.
            if from.anchor != from.head || extending {
                self.set_selection(text, Selection::point(from.head));
            }
            for _ in 0..count {
                self.run(Command::Move(movement));
            }
            if extending {
                let head = self.editor.caret();
                self.set_selection(
                    text,
                    Selection {
                        anchor: from.anchor,
                        head,
                    },
                );
            }
            return;
        }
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
        self.set_selection(text, next);
    }
}

/// Where `motion` goes from `selection`'s head, as a selection; `None`
/// where it cannot go.
fn motion_to(text: &str, selection: Selection<usize>, motion: Motion) -> Option<Selection<usize>> {
    use rho_gui_motion as m;
    let point = |at| Some(Selection::point(at));
    if text.is_empty() {
        return None;
    }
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
        Motion::Top => point(0),
        Motion::Line(line) => {
            // A last break ends the last line rather than starting one.
            let lines = text.strip_suffix('\n').unwrap_or(text);
            let starts = std::iter::once(0).chain(lines.match_indices('\n').map(|(i, _)| i + 1));
            match line {
                Some(line) => starts.take(line.max(1)).last().and_then(point),
                None => starts.last().and_then(point),
            }
        }
        Motion::Bottom => text.previous(text.len()).map(Selection::point),
        Motion::Find { find, target } => m::find_letter(text, head, find, target),
        Motion::Object { object, around } => m::object(text, head, object, around),
    }
}

#[cfg(test)]
mod tests;
