//! Where Helix's keys move and what they select, over any text made of
//! letters in blocks: the reader's laid-out page, where a block is an
//! inline root and a letter a drawn grapheme, and the editor's text,
//! one block of graphemes ([`Letters`] for `str`).
//!
//! A selection runs from its anchor through its head, both letters
//! included, as Helix's does.

use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation as _};

/// Text the keys move over: letters in order, grouped in blocks that a
/// word never crosses.
pub trait Letters {
    /// Where a letter is.
    type At: Copy + Ord + std::fmt::Debug;

    /// The letter after `at`, into the next block after the last.
    fn next(&self, at: Self::At) -> Option<Self::At>;

    /// The letter before `at`, into the block before the first.
    fn previous(&self, at: Self::At) -> Option<Self::At>;

    /// The text of the block `at` is in, and the byte `at` starts at in
    /// it.
    fn block(&self, at: Self::At) -> (&str, usize);

    /// Whether `a` and `b` are in one block.
    fn same_block(&self, a: Self::At, b: Self::At) -> bool;

    /// The letter of `at`'s block that holds its byte `offset`.
    fn letter(&self, at: Self::At, offset: usize) -> Self::At;
}

/// The editor's text: one block, a letter a grapheme, each where its
/// first byte is.
impl Letters for str {
    type At = usize;

    fn next(&self, at: usize) -> Option<usize> {
        let next = letter_end(self, at);
        (next < self.len()).then_some(next)
    }

    fn previous(&self, at: usize) -> Option<usize> {
        GraphemeCursor::new(at, self.len(), true)
            .prev_boundary(self, 0)
            .ok()
            .flatten()
    }

    fn block(&self, at: usize) -> (&str, usize) {
        (self, at)
    }

    fn same_block(&self, _: usize, _: usize) -> bool {
        true
    }

    fn letter(&self, _: usize, offset: usize) -> usize {
        let mut offset = offset.min(self.len().saturating_sub(1));
        while !self.is_char_boundary(offset) {
            offset -= 1;
        }
        let mut cursor = GraphemeCursor::new(offset, self.len(), true);
        match cursor.is_boundary(self, 0) {
            Ok(true) => offset,
            _ => cursor.prev_boundary(self, 0).ok().flatten().unwrap_or(0),
        }
    }
}

/// Where the letter of `text` at `at` ends: the byte after it, or `at`
/// at the end.
pub fn letter_end(text: &str, at: usize) -> usize {
    at + text[at..].graphemes(true).next().map_or(0, str::len)
}

/// The selection: from `anchor` through `head`, both letters included.
/// The point is `head`; a selection of one letter is the point alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection<At> {
    pub anchor: At,
    pub head: At,
}

impl<At: Copy + Ord> Selection<At> {
    pub fn point(at: At) -> Self {
        Self {
            anchor: at,
            head: at,
        }
    }

    pub fn start(self) -> At {
        self.anchor.min(self.head)
    }

    pub fn end(self) -> At {
        self.anchor.max(self.head)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Word,
    Punctuation,
    Space,
    /// A hard break: words stop at it and `w`, `e` and `b` step over it,
    /// as over Helix's line endings.
    Break,
}

/// The letter at `at`: the character its text starts with.
fn letter_char<L: Letters + ?Sized>(text: &L, at: L::At) -> char {
    let (block, offset) = text.block(at);
    block[offset..].chars().next().unwrap_or(' ')
}

fn class<L: Letters + ?Sized>(text: &L, at: L::At, big: bool) -> Class {
    let c = letter_char(text, at);
    if c == '\n' {
        Class::Break
    } else if c.is_whitespace() {
        Class::Space
    } else if big || c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punctuation
    }
}

/// Whether a word ends between `a` and the letter `b` next to it: a new
/// block starts a new line.
fn boundary<L: Letters + ?Sized>(text: &L, a: L::At, b: L::At, big: bool) -> bool {
    !text.same_block(a, b) || class(text, a, big) != class(text, b, big)
}

/// `w`: from the start of the next word through the space after it.
pub fn next_word_start<L: Letters + ?Sized>(
    text: &L,
    at: L::At,
    big: bool,
) -> Option<Selection<L::At>> {
    let next = text.next(at)?;
    let mut start = if boundary(text, at, next, big) {
        next
    } else {
        at
    };
    while class(text, start, big) == Class::Break {
        start = text.next(start)?;
    }
    let mut end = start;
    while let Some(next) = text
        .next(end)
        .filter(|&next| !boundary(text, end, next, big))
    {
        end = next;
    }
    if class(text, start, big) != Class::Space {
        while let Some(next) = text
            .next(end)
            .filter(|&next| text.same_block(next, end) && class(text, next, big) == Class::Space)
        {
            end = next;
        }
    }
    Some(Selection {
        anchor: start,
        head: end,
    })
}

/// `e`: through the end of the word, skipping the space before it.
pub fn next_word_end<L: Letters + ?Sized>(
    text: &L,
    at: L::At,
    big: bool,
) -> Option<Selection<L::At>> {
    let next = text.next(at)?;
    let mut start = if boundary(text, at, next, big) {
        next
    } else {
        at
    };
    while class(text, start, big) == Class::Break {
        start = text.next(start)?;
    }
    let mut end = start;
    while class(text, end, big) == Class::Space {
        end = text.next(end)?;
    }
    while let Some(next) = text
        .next(end)
        .filter(|&next| !boundary(text, end, next, big))
    {
        end = next;
    }
    Some(Selection {
        anchor: start,
        head: end,
    })
}

/// `b`: back to the start of the word, skipping the space after it.
pub fn previous_word_start<L: Letters + ?Sized>(
    text: &L,
    at: L::At,
    big: bool,
) -> Option<Selection<L::At>> {
    let previous = text.previous(at)?;
    let mut start = if boundary(text, previous, at, big) {
        previous
    } else {
        at
    };
    while class(text, start, big) == Class::Break {
        start = text.previous(start)?;
    }
    let mut end = start;
    while class(text, end, big) == Class::Space {
        end = text.previous(end)?;
    }
    while let Some(previous) = text
        .previous(end)
        .filter(|&previous| !boundary(text, previous, end, big))
    {
        end = previous;
    }
    Some(Selection {
        anchor: start,
        head: end,
    })
}

/// The line of text `at` is on, as its first and last letters: a block,
/// or the part of one between hard breaks. Its break is its last letter.
pub fn text_line<L: Letters + ?Sized>(text: &L, at: L::At) -> (L::At, L::At) {
    let (block, offset) = text.block(at);
    let start = block[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = block[offset..]
        .find('\n')
        .map_or(block.len(), |i| offset + i + 1);
    // `at` is on the line, so a letter of it follows the break before it.
    let first = match start {
        0 => text.letter(at, 0),
        _ => text
            .next(text.letter(at, start - 1))
            .filter(|&first| text.same_block(first, at))
            .unwrap_or(at),
    };
    let last = text.letter(at, end.saturating_sub(1));
    (first.min(last), last)
}

/// `x`: the line of text the selection is on, or, when it already is
/// whole lines, those and the next.
pub fn select_line<L: Letters + ?Sized>(text: &L, selection: Selection<L::At>) -> Selection<L::At> {
    let (first, _) = text_line(text, selection.start());
    let (_, last) = text_line(text, selection.end());
    let whole = selection.start() == first && selection.end() == last;
    let last = match whole {
        true => match text.next(last) {
            Some(next) => text_line(text, next).1,
            None => last,
        },
        false => last,
    };
    Selection {
        anchor: first,
        head: last,
    }
}

/// Whole lines of text covering `selection` (`shift-v` / linewise extend):
/// keeps the direction when `head` is above `anchor`'s line, and stays
/// forward on a single line or going down.
pub fn extend_lines<L: Letters + ?Sized>(
    text: &L,
    selection: Selection<L::At>,
) -> Selection<L::At> {
    let (a_first, a_last) = text_line(text, selection.anchor);
    let (h_first, h_last) = text_line(text, selection.head);
    if h_first < a_first {
        Selection {
            anchor: a_last,
            head: h_first,
        }
    } else {
        Selection {
            anchor: a_first,
            head: h_last,
        }
    }
}

/// Steps `at` down (`forward`) or up one line of text (`j`/`k` in `V`),
/// returning `None` at the text's edge.
pub fn step_text_line<L: Letters + ?Sized>(text: &L, at: L::At, forward: bool) -> Option<L::At> {
    let (first, last) = text_line(text, at);
    match forward {
        true => text.next(last).map(|next| text_line(text, next).1),
        false => text.previous(first).map(|prev| text_line(text, prev).0),
    }
}

/// `gs`: the first letter of the line of text that is not a space.
pub fn first_letter<L: Letters + ?Sized>(text: &L, at: L::At) -> L::At {
    let (mut first, last) = text_line(text, at);
    while first < last && class(text, first, false) == Class::Space {
        match text.next(first) {
            Some(next) => first = next,
            None => break,
        }
    }
    first
}

/// `}`: the start of the first blank line after a line that is not
/// blank, below the line of `at`, as vim's paragraph moves go; or the
/// last letter, with none.
pub fn next_paragraph(text: &str, at: usize) -> usize {
    let lines = lines(text);
    let here = line_index(&lines, at);
    let blank = |i: usize| text[lines[i].clone()].trim().is_empty();
    (here + 1..lines.len())
        .find(|&i| blank(i) && !blank(i - 1))
        .map_or_else(
            || text.previous(text.len()).unwrap_or(0),
            |i| lines[i].start,
        )
}

/// `{`: the start of the last blank line before a line that is not
/// blank, above the line of `at`; or the text's start, with none.
pub fn previous_paragraph(text: &str, at: usize) -> usize {
    let lines = lines(text);
    let here = line_index(&lines, at);
    let blank = |i: usize| text[lines[i].clone()].trim().is_empty();
    (0..here)
        .rev()
        .find(|&i| blank(i) && !blank(i + 1))
        .map_or(0, |i| lines[i].start)
}

/// The byte ranges of `text`'s lines, each with its break.
fn lines(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut lines = Vec::new();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        lines.push(start..start + line.len());
        start += line.len();
    }
    lines
}

/// Which of `lines` byte `at` is in; the last past the end.
fn line_index(lines: &[std::ops::Range<usize>], at: usize) -> usize {
    lines
        .iter()
        .position(|line| line.contains(&at))
        .unwrap_or(lines.len().saturating_sub(1))
}

/// `gl`: the last letter of the line of text before its break.
pub fn line_end<L: Letters + ?Sized>(text: &L, at: L::At) -> L::At {
    let (first, last) = text_line(text, at);
    match letter_char(text, last) == '\n' && last > first {
        true => text.previous(last).unwrap_or(last),
        false => last,
    }
}

/// `)`: the start of the sentence after `at`, as vim's goes: after a `.`,
/// `?` or `!`, the brackets and quotes that close on it and a space, or
/// the first letter after an empty line; or the text's end.
pub fn next_sentence(text: &str, at: usize) -> usize {
    let mut chars = text[at..]
        .char_indices()
        .map(|(i, c)| (at + i, c))
        .peekable();
    let mut was_empty_line = text[..at].ends_with('\n') && text[at..].starts_with('\n');
    while let Some((offset, c)) = chars.next() {
        if was_empty_line && c == '\n' {
            continue;
        }
        let next_is_break = chars.peek().is_some_and(|&(_, next)| next == '\n');
        let start = if was_empty_line {
            Some(next_non_blank(text, offset))
        } else if c == '\n' && next_is_break {
            Some(next_non_blank(text, offset + 1))
        } else if matches!(c, '.' | '?' | '!') {
            sentence_start_after(text, offset + 1)
        } else {
            None
        };
        if let Some(start) = start {
            return start;
        }
        was_empty_line = c == '\n' && next_is_break;
    }
    text.len()
}

/// `(`: the start of the sentence `at` is in, or of the one before when
/// `at` starts one; or the text's start.
pub fn previous_sentence(text: &str, at: usize) -> usize {
    let mut start = at;
    let mut was_break = text[at..].starts_with('\n');
    let mut chars = text[..at].char_indices().rev().peekable();
    while let Some((offset, c)) = chars.next() {
        let sentence = if was_break && c == '\n' {
            Some(offset + 1)
        } else if c == '\n' && chars.peek().is_some_and(|&(_, before)| before == '\n') {
            Some(next_non_blank(text, offset + 1))
        } else if matches!(c, '.' | '?' | '!') {
            sentence_start_after(text, offset + 1)
        } else {
            None
        };
        if let Some(sentence) = sentence
            && (sentence < start || offset == 0)
        {
            return sentence;
        }
        if was_break {
            start = offset;
        }
        was_break = c == '\n';
    }
    0
}

/// The first letter from `start` on that is a break or no space.
fn next_non_blank(text: &str, start: usize) -> usize {
    text[start..]
        .char_indices()
        .find(|&(_, c)| c == '\n' || !c.is_whitespace())
        .map_or(text.len(), |(i, _)| start + i)
}

/// Where the next sentence starts after a `.`, `?` or `!` that ends
/// before `end`, if one does: after the brackets and quotes that close on
/// it, a space, then the next letter that is not one.
fn sentence_start_after(text: &str, end: usize) -> Option<usize> {
    let mut spaced = false;
    for (i, c) in text[end..].char_indices() {
        if !spaced && matches!(c, ')' | ']' | '"' | '\'') {
            continue;
        }
        if c == '\n' && spaced {
            return Some(end + i);
        } else if c.is_whitespace() {
            spaced = true;
        } else if spaced {
            return Some(end + i);
        } else {
            return None;
        }
    }
    Some(text.len())
}

/// `gE`: the last letter of the WORD before the one `at` is in, as vim's
/// `gE` goes (`ge` without `big`); an empty line is a word of its own.
pub fn previous_word_end(text: &str, at: usize, big: bool) -> usize {
    #[derive(PartialEq)]
    enum Kind {
        Word,
        Punctuation,
        Space,
    }
    let kind = |c: char| {
        if c.is_whitespace() {
            Kind::Space
        } else if big || c.is_alphanumeric() || c == '_' {
            Kind::Word
        } else {
            Kind::Punctuation
        }
    };
    let from = match text[at..].chars().next() {
        Some(c) if c != '\n' => at + c.len_utf8(),
        _ => at,
    };
    let mut boundary = from;
    let mut right: Option<char> = None;
    for (i, left) in text[..from].char_indices().rev() {
        if let Some(right) = right {
            let ends = match (kind(left), kind(right)) {
                (Kind::Space, Kind::Space) => left == '\n' && right == '\n',
                (Kind::Space, _) => false,
                (_, Kind::Space) => true,
                (left, right) => left != right,
            };
            if ends {
                break;
            }
        }
        boundary = i;
        right = Some(left);
    }
    // On the letter before, unless the boundary starts a line.
    match text[..boundary].chars().next_back() {
        Some(c) if c != '\n' => boundary - c.len_utf8(),
        _ => boundary,
    }
}

/// `+` (`rows` below) and `-` (above): the first letter that is not a
/// space of the line that many lines from `at`'s, the first or last line
/// when there are fewer.
pub fn line_start(text: &str, at: usize, rows: isize) -> usize {
    let lines = lines(text);
    let Some(last) = lines.len().checked_sub(1) else {
        return 0;
    };
    let here = line_index(&lines, at);
    let line = here.saturating_add_signed(rows).min(last);
    first_letter(text, lines[line].start)
}

/// `|`: the letter `column` letters into `at`'s line, counted from 1, or
/// the line's last.
pub fn column(text: &str, at: usize, column: usize) -> usize {
    let (first, _) = text_line(text, at);
    let last = line_end(text, at);
    text[first..last]
        .char_indices()
        .nth(column.saturating_sub(1))
        .map_or(last, |(i, _)| first + i)
}

/// `gg` and `ge`: line `line` counted from 1, or the last when there are
/// fewer, at `at`'s column in bytes, held to a letter and to the line's
/// last, as Zed's `StartOfDocument` and `EndOfDocument` went in rho-gui.
pub fn line_at_column(text: &str, at: usize, line: usize) -> usize {
    let lines = lines(text);
    let Some(last) = lines.len().checked_sub(1) else {
        return 0;
    };
    let column = at - lines[line_index(&lines, at)].start;
    let start = lines[line.saturating_sub(1).min(last)].start;
    let mut to = (start + column).min(line_end(text, start));
    while !text.is_char_boundary(to) {
        to -= 1;
    }
    to
}

/// `g_`: the last letter that is not a space of the line `count - 1`
/// lines below `at`'s, or the line's start when it is all spaces.
pub fn last_letter(text: &str, at: usize, count: usize) -> usize {
    let lines = lines(text);
    let Some(last) = lines.len().checked_sub(1) else {
        return 0;
    };
    let line = (line_index(&lines, at) + count.saturating_sub(1)).min(last);
    let range = lines[line].clone();
    text[range.clone()]
        .char_indices()
        .rev()
        .find(|&(_, c)| !c.is_whitespace())
        .map_or(range.start, |(i, _)| range.start + i)
}

/// A count then `%`: the line that far through the text, in hundredths
/// rounded up, at `at`'s column or its last letter.
pub fn percent(text: &str, at: usize, percent: usize) -> usize {
    let lines = lines(text);
    let Some(last) = lines.len().checked_sub(1) else {
        return 0;
    };
    let (first, _) = text_line(text, at);
    let column = text[first..at].chars().count();
    let line = (percent * lines.len())
        .div_ceil(100)
        .saturating_sub(1)
        .min(last);
    self::column(text, lines[line].start, column + 1)
}

/// Which lines `]-`, `]+` and `]=` (and `[`'s) go to: indented less
/// than the line they start on, more, or as much.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Indent {
    Lesser,
    Greater,
    Same,
}

/// `]-`, `]+`, `]=` (`forward`) and `[-`, `[+`, `[=`: the first letter
/// that is not a space of the next line below (or above) that is not
/// blank and is indented as `indent` says against `at`'s line, `times`
/// over, as Zed's `indent_motion` goes; `at` when its line is blank.
/// An indent is its count of spaces and of tabs: less when either count
/// is less.
pub fn indent_line(text: &str, at: usize, times: usize, forward: bool, indent: Indent) -> usize {
    let lines = lines(text);
    let measure = |line: usize| {
        let text = text[lines[line].clone()].trim_end_matches(['\n', '\r']);
        let rest = text.trim_start_matches([' ', '\t']);
        let lead = &text[..text.len() - rest.len()];
        let count = |c| lead.chars().filter(|&l| l == c).count();
        (!rest.is_empty()).then(|| (count(' '), count('\t')))
    };
    let Some(here) = lines.len().checked_sub(1).map(|_| line_index(&lines, at)) else {
        return at;
    };
    let Some((spaces, tabs)) = measure(here) else {
        return at;
    };
    let fits = |(s, t): (usize, usize)| match indent {
        Indent::Lesser => s < spaces || t < tabs,
        Indent::Greater => s > spaces || t > tabs,
        Indent::Same => s == spaces && t == tabs,
    };
    let (mut line, mut point) = (here, at);
    for _ in 0..times {
        let found = |i: &usize| measure(*i).is_some_and(fits);
        let to = match forward {
            true => (line + 1..lines.len()).find(found),
            false => (0..line).rev().find(found),
        }
        .unwrap_or(line);
        let next = first_letter(text, lines[to].start);
        if next == point {
            break;
        }
        (line, point) = (to, next);
    }
    point
}

/// Which of `f`, `t`, `F` and `T`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Find {
    /// `f`: through the letter.
    To,
    /// `t`: up to the letter before it.
    Till,
    /// `F`: back to the letter.
    BackTo,
    /// `T`: back to the letter after it.
    BackTill,
}

/// `f`, `t`, `F`, `T`: from `at` to the next `target` letter (or the one
/// before), across lines as Helix finds; `None` if there is none. `t` next
/// to its letter goes on to the next one.
pub fn find_letter<L: Letters + ?Sized>(
    text: &L,
    at: L::At,
    find: Find,
    target: char,
) -> Option<Selection<L::At>> {
    let is_target = |at: L::At| letter_char(text, at) == target;
    let step = |at: L::At| match find {
        Find::To | Find::Till => text.next(at),
        Find::BackTo | Find::BackTill => text.previous(at),
    };
    let mut from = step(at)?;
    if matches!(find, Find::Till | Find::BackTill) && is_target(from) {
        from = step(from)?;
    }
    while !is_target(from) {
        from = step(from)?;
    }
    let head = match find {
        Find::To | Find::BackTo => from,
        Find::Till => text.previous(from)?,
        Find::BackTill => text.next(from)?,
    };
    Some(Selection { anchor: at, head })
}

/// What `mi` and `ma` select around the point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Object {
    /// `w`, `W`.
    Word { big: bool },
    /// `p`: the lines around the point up to a blank one, in its block.
    Paragraph,
    /// A pair of brackets, or of quotes when both are the same.
    Pair { open: char, close: char },
    /// `m`: the nearest pair of any kind around the point.
    AnyPair,
    /// `q`: the nearest pair of quotes around the point, or else the
    /// next on its line.
    Quote,
    /// `i`, `I`: the lines around the point indented at least as far, for
    /// `ma` with the line above, and for `maI` the one below too.
    Indent { below: bool },
    /// `e`: all the text.
    Entire,
    /// `s`: the sentence the point is in, as vim reads one.
    Sentence,
    /// `a`: the argument the point is in, between the commas of the
    /// nearest brackets.
    Argument,
}

impl Object {
    /// The object a key after `mi` or `ma` names.
    pub fn of(key: &str) -> Option<Self> {
        let pair = |open, close| Some(Self::Pair { open, close });
        match key {
            "w" => Some(Self::Word { big: false }),
            "W" => Some(Self::Word { big: true }),
            "p" => Some(Self::Paragraph),
            "m" => Some(Self::AnyPair),
            "q" => Some(Self::Quote),
            "i" => Some(Self::Indent { below: false }),
            "I" => Some(Self::Indent { below: true }),
            "e" => Some(Self::Entire),
            "s" => Some(Self::Sentence),
            "a" => Some(Self::Argument),
            "(" | ")" | "b" => pair('(', ')'),
            "[" | "]" | "r" => pair('[', ']'),
            "{" | "}" | "B" => pair('{', '}'),
            "<" | ">" => pair('<', '>'),
            "'" => pair('\'', '\''),
            "\"" => pair('"', '"'),
            "`" => pair('`', '`'),
            "|" => pair('|', '|'),
            _ => None,
        }
    }
}

/// The pairs `mim` and `mam` look for.
const PAIRS: [(char, char); 7] = [
    ('(', ')'),
    ('[', ']'),
    ('{', '}'),
    ('<', '>'),
    ('"', '"'),
    ('\'', '\''),
    ('`', '`'),
];

/// `mi` (inside) or `ma` (`around`): the object around `at`, within its
/// block of text.
pub fn object<L: Letters + ?Sized>(
    text: &L,
    at: L::At,
    object: Object,
    around: bool,
) -> Option<Selection<L::At>> {
    let (block, offset) = text.block(at);
    match object {
        Object::Word { big } => Some(word(text, at, big, around)),
        Object::Paragraph => {
            let (start, end) = paragraph(block, offset, around);
            Some(Selection {
                anchor: text.letter(at, start),
                head: text.letter(at, end - 1),
            })
        }
        Object::Pair { open, close } => {
            let (start, end) = pair(block, offset, open, close)?;
            span(text, at, block, start, end, open.len_utf8(), around)
        }
        Object::AnyPair => {
            let (open, (start, end)) = PAIRS
                .iter()
                .filter_map(|&(open, close)| Some((open, pair(block, offset, open, close)?)))
                .min_by_key(|(_, (start, end))| end - start)?;
            span(text, at, block, start, end, open.len_utf8(), around)
        }
        Object::Quote => {
            let (start, end) = quote(block, offset)?;
            span(text, at, block, start, end, 1, around)
        }
        Object::Indent { below } => bytes(text, at, indent(block, offset, around, around && below)),
        Object::Entire => bytes(text, at, (0, block.len())),
        Object::Sentence => bytes(text, at, sentence(block, offset, around)),
        Object::Argument => bytes(text, at, argument(block, offset, around)?),
    }
}

/// `]` and `[` with an object: the next object after `from` (`forward`)
/// or the one before it, around, as Helix and rho-gui went; `None` for
/// the objects that have no next.
pub fn next_object(
    text: &str,
    from: Selection<usize>,
    object: Object,
    forward: bool,
) -> Option<Selection<usize>> {
    let (start, end) = (from.start(), letter_end(text, from.end()));
    let found = match object {
        Object::Pair { open, close } => next_pair(text, start, end, open, close, forward),
        Object::AnyPair => {
            let pairs = SURROUNDS
                .iter()
                .filter_map(|&(open, close)| next_pair(text, start, end, open, close, forward));
            match forward {
                true => pairs.min_by_key(|&(open, _)| open),
                false => pairs.max_by_key(|&(_, close)| close),
            }
        }
        Object::Word { big } => {
            let word_at = |at: usize| {
                (!matches!(class(text, at, big), Class::Space | Class::Break)).then_some(at)
            };
            let at = match forward {
                // The first letter after `end` that starts a word.
                true => {
                    let mut at = end;
                    loop {
                        if at >= text.len() {
                            break None;
                        }
                        let starts = text
                            .previous(at)
                            .is_none_or(|before| class(text, before, big) != class(text, at, big));
                        if starts && word_at(at).is_some() {
                            break Some(at);
                        }
                        at = text.next(at)?;
                    }
                }
                false => {
                    let mut at = text.previous(start)?;
                    loop {
                        if word_at(at).is_some() {
                            break Some(at);
                        }
                        at = text.previous(at)?;
                    }
                }
            }?;
            let word = word(text, at, big, true);
            Some((word.start(), word.end()))
        }
        Object::Paragraph | Object::Sentence => {
            // Through the last byte, as the other objects end.
            let around = |at: usize| {
                let (start, end) = match object {
                    Object::Paragraph => paragraph(text, at, true),
                    _ => sentence(text, at, true),
                };
                (start, end.saturating_sub(1).max(start))
            };
            match forward {
                true => {
                    let (_, here_last) = around(text.letter(0, end.saturating_sub(1)));
                    let here_end = letter_end(text, here_last);
                    let next = text[here_end..]
                        .find(|c: char| !c.is_whitespace())
                        .map(|word| here_end + word)?;
                    Some(around(next))
                }
                false => {
                    let (here_start, _) = around(start);
                    let last = text[..here_start].trim_end().len().checked_sub(1)?;
                    Some(around(text.letter(0, last)))
                }
            }
        }
        Object::Quote | Object::Indent { .. } | Object::Entire | Object::Argument => return None,
    };
    let (first, last) = found?;
    let last = text.letter(0, last);
    Some(match forward {
        true => Selection {
            anchor: first,
            head: last,
        },
        false => Selection {
            anchor: last,
            head: first,
        },
    })
}

/// The bytes of the opening and the closing letter of the first pair of
/// `open` and `close` after `end` (`forward`), or the last before
/// `start`.
fn next_pair(
    text: &str,
    start: usize,
    end: usize,
    open: char,
    close: char,
    forward: bool,
) -> Option<(usize, usize)> {
    if open == close {
        let quotes: Vec<usize> = text.match_indices(open).map(|(i, _)| i).collect();
        let mut pairs = quotes.as_chunks::<2>().0.iter().map(|&[a, b]| (a, b));
        return match forward {
            true => pairs.find(|&(a, _)| a >= end),
            false => pairs.filter(|&(_, b)| b < start).last(),
        };
    }
    match forward {
        true => text[end..]
            .match_indices(open)
            .find_map(|(i, _)| pair(text, end + i, open, close)),
        false => text[..start]
            .rmatch_indices(close)
            .find_map(|(i, _)| pair(text, i, open, close)),
    }
}

/// The letters of the bytes from `start` up to `end` of `at`'s block;
/// none when there are none.
fn bytes<L: Letters + ?Sized>(
    text: &L,
    at: L::At,
    (start, end): (usize, usize),
) -> Option<Selection<L::At>> {
    (start < end).then(|| Selection {
        anchor: text.letter(at, start),
        head: text.letter(at, end - 1),
    })
}

/// `q`: where the quotes nearest around byte `at` open and close, or
/// else the first pair after it on its line.
fn quote(text: &str, at: usize) -> Option<(usize, usize)> {
    const QUOTES: [char; 3] = ['"', '\'', '`'];
    if let Some(around) = QUOTES
        .iter()
        .filter_map(|&quote| pair(text, at, quote, quote))
        .min_by_key(|(start, end)| end - start)
    {
        return Some(around);
    }
    let line_end = text[at..].find('\n').map_or(text.len(), |end| at + end);
    QUOTES
        .iter()
        .filter_map(|&quote| {
            let open = at + text[at..line_end].find(quote)?;
            let close = open + 1 + text[open + 1..line_end].find(quote)?;
            Some((open, close))
        })
        .min_by_key(|&(open, _)| open)
}

/// `i`, `I`: the bytes of the lines around byte `at` of `text` indented
/// at least as far as its own, blank lines among them; `above` and
/// `below` take the line less indented on that side as well. The last
/// line's break is left out.
fn indent(text: &str, at: usize, above: bool, below: bool) -> (usize, usize) {
    let lines = lines(text);
    if lines.is_empty() {
        return (0, 0);
    }
    let here = line_index(&lines, at);
    // Spaces and tabs counted apart, as rho-gui's `mii` counts them.
    let indent = |line: usize| {
        let line = &text[lines[line].clone()];
        let spaces = line.chars().take_while(|&c| c == ' ' || c == '\t');
        let (spaces, tabs) = spaces.fold((0, 0), |(s, t), c| match c {
            ' ' => (s + 1, t),
            _ => (s, t + 1),
        });
        (line.trim().is_empty(), spaces, tabs)
    };
    let (_, spaces, tabs) = indent(here);
    let less = |line: usize| {
        let (blank, s, t) = indent(line);
        (!blank).then_some(s < spaces || t < tabs)
    };
    let mut first = here;
    for line in (0..here).rev() {
        match less(line) {
            None => continue,
            Some(true) => {
                if above {
                    first = line;
                }
                break;
            }
            Some(false) => first = line,
        }
    }
    let mut last = here;
    for line in here + 1..lines.len() {
        match less(line) {
            None => continue,
            Some(true) => {
                if below {
                    last = line;
                }
                break;
            }
            Some(false) => last = line,
        }
    }
    let end = lines[last].end;
    let end = end - usize::from(text[..end].ends_with('\n'));
    (lines[first].start, end)
}

/// `s`: the bytes of the sentence around byte `at` of `text`, as vim and
/// rho-gui read one: it ends at `.`, `!` or `?`, with any closing
/// brackets and quotes, before a space or a break, or at a blank line.
/// `around` takes the spaces after it, or else those before.
fn sentence(text: &str, at: usize, around: bool) -> (usize, usize) {
    let starts = |c: char| !c.is_whitespace() && c != '.';
    let mut start = None;
    let mut previous_end = at;
    let here = text[at..].chars().next().map(|c| (at, c));
    for (i, c) in here.into_iter().chain(text[..at].char_indices().rev()) {
        if sentence_ends(text, i) {
            break;
        }
        if starts(c) {
            start = Some(i);
        }
        previous_end = i;
    }
    let mut end = at;
    for (i, c) in text[at..].char_indices().map(|(i, c)| (at + i, c)) {
        if start.is_none() && starts(c) {
            if around {
                start = Some(i);
                continue;
            }
            end = i;
            break;
        }
        if c != '\n' {
            end = i + c.len_utf8();
        }
        if sentence_ends(text, end) {
            break;
        }
    }
    let (mut start, mut end) = (start.unwrap_or(previous_end), end);
    if around {
        let after = text[end..]
            .find(|c: char| !c.is_whitespace())
            .map_or(text.len(), |space| end + space);
        if after > end {
            end = after;
        } else {
            start = text[..start].trim_end().len();
        }
    }
    (start, end)
}

/// Whether a sentence ends at byte `at` of `text`.
fn sentence_ends(text: &str, at: usize) -> bool {
    let rest = &text[at..];
    if rest.starts_with("\n\n") {
        return true;
    }
    if rest
        .chars()
        .next()
        .is_some_and(|c| !matches!(c, ' ' | '\t' | '\n'))
    {
        return false;
    }
    for c in text[..at].chars().rev() {
        if matches!(c, '.' | '!' | '?') {
            return true;
        }
        if !matches!(c, ')' | ']' | '"' | '\'') {
            return false;
        }
    }
    false
}

/// `a`: the bytes of the argument around byte `at` of `text`, between
/// the commas of the nearest brackets around it. `around` takes the comma
/// before it, or for the first the comma after and the spaces up to the
/// next.
fn argument(text: &str, at: usize, around: bool) -> Option<(usize, usize)> {
    let at = text[at..]
        .find(|c: char| !c.is_whitespace())
        .map_or(text.len(), |word| at + word);
    let (open, close) = [('(', ')'), ('[', ']'), ('{', '}'), ('<', '>')]
        .into_iter()
        .filter_map(|(open, close)| pair(text, at, open, close))
        .filter(|&(open, close)| open != at && close != at && open + 1 < close)
        .min_by_key(|(open, close)| close - open)?;
    let inner = open + 1..close;
    // The commas between arguments, not those in brackets or quotes
    // within one.
    let mut commas = Vec::new();
    let mut depth = 0usize;
    let mut quoted = None;
    for (i, c) in text[inner.clone()].char_indices() {
        match (quoted, c) {
            (Some(quote), c) if c == quote => quoted = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => quoted = Some(c),
            (None, '(' | '[' | '{') => depth += 1,
            (None, ')' | ']' | '}') => depth = depth.saturating_sub(1),
            (None, ',') if depth == 0 => commas.push(inner.start + i),
            _ => {}
        }
    }
    let starts: Vec<usize> = std::iter::once(inner.start)
        .chain(commas.iter().map(|comma| comma + 1))
        .collect();
    let ends: Vec<usize> = commas.iter().copied().chain([inner.end]).collect();
    let trimmed = |index: usize| {
        let piece = &text[starts[index]..ends[index]];
        let start = starts[index] + (piece.len() - piece.trim_start().len());
        (start, start + piece.trim().len())
    };
    let index = (0..starts.len()).find(|&index| at <= ends[index])?;
    let (start, end) = trimmed(index);
    Some(match around {
        false => (start, end),
        true if index > 0 => (commas[index - 1], end),
        true if index + 1 < starts.len() => (start, trimmed(index + 1).0),
        true => (start, end),
    })
}

/// The pairs `ms`, `mr` and `md` know: a key names the pair it opens or
/// closes, and any other key pairs with itself.
const SURROUNDS: [(char, char); 8] = [
    ('(', ')'),
    ('[', ']'),
    ('{', '}'),
    ('<', '>'),
    ('"', '"'),
    ('\'', '\''),
    ('`', '`'),
    ('|', '|'),
];

/// What `ms` writes around a selection for `key`: its pair's opening and
/// closing letters.
pub fn surround_pair(key: char) -> (char, char) {
    SURROUNDS
        .into_iter()
        .find(|&(open, close)| key == open || key == close)
        .unwrap_or((key, key))
}

/// `mr`, `md`: the bytes of the opening and the closing letter of the
/// pair `key` names around byte `at` of `text`; `m` names the nearest pair
/// of any kind, as `mim` does.
pub fn surrounding(
    text: &str,
    at: usize,
    key: char,
) -> Option<(std::ops::Range<usize>, std::ops::Range<usize>)> {
    let (start, end) = match key {
        'm' => PAIRS
            .iter()
            .filter_map(|&(open, close)| pair(text, at, open, close))
            .min_by_key(|(start, end)| end - start)?,
        _ => {
            let (open, close) = surround_pair(key);
            pair(text, at, open, close)?
        }
    };
    let width = |at: usize| text[at..].chars().next().map_or(0, char::len_utf8);
    Some((start..start + width(start), end..end + width(end)))
}

/// `mm`: the bracket that pairs with the first bracket at or after byte
/// `at` on its line, as rho-gui's `mm` went in text without a grammar.
pub fn matching_bracket(text: &str, at: usize) -> Option<usize> {
    const BRACKETS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];
    let line_end = text[at..].find('\n').map_or(text.len(), |end| at + end);
    let (bracket, (open, close)) = text[at..line_end].char_indices().find_map(|(i, c)| {
        BRACKETS
            .into_iter()
            .find(|&(open, close)| c == open || c == close)
            .map(|pair| (at + i, pair))
    })?;
    let mut depth = 0usize;
    if text[bracket..].starts_with(open) {
        for (i, c) in text[bracket..].char_indices() {
            if c == open {
                depth += 1;
            } else if c == close {
                depth -= 1;
                if depth == 0 {
                    return Some(bracket + i);
                }
            }
        }
    } else {
        for (i, c) in text[..=bracket].char_indices().rev() {
            if c == close {
                depth += 1;
            } else if c == open {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
    }
    None
}

/// The bytes of the paragraph around byte `at` of `text`: its lines, each
/// with its break, up to a blank line or the end; a blank line's
/// paragraph is the blank lines around it. `around` takes the blank lines
/// after it too.
fn paragraph(text: &str, at: usize, around: bool) -> (usize, usize) {
    let mut lines = Vec::new();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        lines.push(start..start + line.len());
        start += line.len();
    }
    let blank = |line: &std::ops::Range<usize>| text[line.clone()].trim().is_empty();
    let Some(here) = lines.iter().position(|line| line.contains(&at)) else {
        return (0, text.len().max(1));
    };
    let kind = blank(&lines[here]);
    let mut first = here;
    while first > 0 && blank(&lines[first - 1]) == kind {
        first -= 1;
    }
    let mut last = here;
    while last + 1 < lines.len() && blank(&lines[last + 1]) == kind {
        last += 1;
    }
    if around && !kind {
        while last + 1 < lines.len() && blank(&lines[last + 1]) {
            last += 1;
        }
    }
    (lines[first].start, lines[last].end)
}

/// The letters from the opening byte `start` through the closing byte
/// `end` of `at`'s `block`, or those between them.
fn span<L: Letters + ?Sized>(
    text: &L,
    at: L::At,
    block: &str,
    start: usize,
    end: usize,
    open: usize,
    around: bool,
) -> Option<Selection<L::At>> {
    let (first, last) = match around {
        true => (start, end),
        false if start + open < end => {
            let last = block[..end].char_indices().next_back()?.0;
            (start + open, last)
        }
        false => return None,
    };
    Some(Selection {
        anchor: text.letter(at, first),
        head: text.letter(at, last),
    })
}

/// Where the pair of `open` and `close` around byte `at` of `text` opens
/// and closes. Quotes (`open == close`) pair up in order from the start;
/// brackets nest.
fn pair(text: &str, at: usize, open: char, close: char) -> Option<(usize, usize)> {
    if open == close {
        let quotes: Vec<usize> = text.match_indices(open).map(|(i, _)| i).collect();
        return quotes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[start, end]| (start, end))
            .find(|&(start, end)| start <= at && at <= end);
    }
    let mut depth = 0usize;
    let mut start = None;
    for (i, c) in text[..at].char_indices().rev().chain(
        // The point on the opening bracket is inside its pair.
        text[at..]
            .chars()
            .next()
            .filter(|&c| c == open)
            .map(|c| (at, c)),
    ) {
        if c == close {
            depth += 1;
        } else if c == open {
            if depth == 0 {
                start = Some(i);
                break;
            }
            depth -= 1;
        }
    }
    let start = start?;
    let mut depth = 0usize;
    for (i, c) in text[start + open.len_utf8()..].char_indices() {
        let i = start + open.len_utf8() + i;
        if c == open {
            depth += 1;
        } else if c == close {
            if depth == 0 {
                return (i >= at).then_some((start, i));
            }
            depth -= 1;
        }
    }
    None
}

/// `miw`, `maw`: the run of letters of one kind the point is in, and for
/// `around` the space after it, or else before it.
fn word<L: Letters + ?Sized>(text: &L, at: L::At, big: bool, around: bool) -> Selection<L::At> {
    let kind = class(text, at, big);
    let same = |a: L::At| text.same_block(a, at) && class(text, a, big) == kind;
    let mut start = at;
    while let Some(previous) = text.previous(start).filter(|&p| same(p)) {
        start = previous;
    }
    let mut end = at;
    while let Some(next) = text.next(end).filter(|&n| same(n)) {
        end = next;
    }
    if around && kind != Class::Space {
        let space = |a: L::At| text.same_block(a, at) && class(text, a, big) == Class::Space;
        let mut after = end;
        while let Some(next) = text.next(after).filter(|&n| space(n)) {
            after = next;
        }
        if after != end {
            end = after;
        } else {
            while let Some(previous) = text.previous(start).filter(|&p| space(p)) {
                start = previous;
            }
        }
    }
    Selection {
        anchor: start,
        head: end,
    }
}

#[cfg(test)]
mod tests;
