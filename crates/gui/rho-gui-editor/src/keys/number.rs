//! `ctrl-a` and `ctrl-x`: the number at or after the point, or the first
//! in each line of a selection, counted up or down, as gpui's Zed had
//! it: decimal (a `-` before it makes it negative), `0x` hexadecimal and
//! `0b` binary keep their width and case; true, yes and on swap with
//! false, no and off.

use std::ops::Range;

const BOOLEANS: &[(&str, &str)] = &[("true", "false"), ("yes", "no"), ("on", "off")];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Decimal,
    Hex,
    Binary,
    Boolean,
}

/// A number or a boolean word in a line: where it is, its digits or word
/// and what it is. A `0x` or `0b` is part of the range but not the digits.
struct Token {
    range: Range<usize>,
    digits: Range<usize>,
    kind: Kind,
}

/// The numbers and booleans of `line`, which starts at byte `start` of
/// the text, as ranges in the text.
fn tokens(line: &str, start: usize) -> Vec<Token> {
    let bytes = line.as_bytes();
    let run = |from: usize, digit: fn(u8) -> bool| {
        from + bytes[from..].iter().take_while(|&&b| digit(b)).count()
    };
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let b = bytes[at];
        let next = bytes.get(at + 1).copied();
        let after = bytes.get(at + 2).copied();
        let prefixed = |marks: [u8; 2], digit: fn(u8) -> bool| {
            b == b'0' && next.is_some_and(|n| marks.contains(&n)) && after.is_some_and(digit)
        };
        let token = if prefixed([b'x', b'X'], |b| b.is_ascii_hexdigit()) {
            let end = run(at + 2, |b| b.is_ascii_hexdigit());
            Some((at..end, at + 2..end, Kind::Hex))
        } else if prefixed([b'b', b'B'], |b| b == b'0' || b == b'1') {
            let end = run(at + 2, |b| b == b'0' || b == b'1');
            Some((at..end, at + 2..end, Kind::Binary))
        } else if b.is_ascii_digit() || (b == b'-' && next.is_some_and(|n| n.is_ascii_digit())) {
            let end = run(at + 1, |b| b.is_ascii_digit());
            Some((at..end, at..end, Kind::Decimal))
        } else if b.is_ascii_alphabetic() {
            let end = run(at, |b| b.is_ascii_alphabetic());
            let word = line[at..end].to_lowercase();
            let boolean = BOOLEANS.iter().any(|(a, b)| word == *a || word == *b);
            match boolean {
                true => Some((at..end, at..end, Kind::Boolean)),
                false => {
                    at = end;
                    continue;
                }
            }
        } else {
            None
        };
        match token {
            Some((range, digits, kind)) => {
                at = range.end;
                tokens.push(Token {
                    range: start + range.start..start + range.end,
                    digits: start + digits.start..start + digits.end,
                    kind,
                });
            }
            None => at += line[at..].chars().next().map_or(1, char::len_utf8),
        }
    }
    tokens
}

/// `token` of `text` counted by `delta`.
fn counted(text: &str, token: &Token, delta: i64) -> String {
    let digits = &text[token.digits.clone()];
    let prefix = &text[token.range.start..token.digits.start];
    match token.kind {
        Kind::Decimal => {
            let (negative, magnitude) = match digits.strip_prefix('-') {
                Some(magnitude) => (true, magnitude),
                None => (false, digits),
            };
            let value = magnitude.parse::<i128>().unwrap_or(i128::MAX);
            let value = match negative {
                true => -value,
                false => value,
            }
            .saturating_add(delta.into());
            let formatted = value.unsigned_abs().to_string();
            // Leading zeros keep the number's width.
            let width = match magnitude.starts_with('0') {
                true => magnitude.len(),
                false => 0,
            };
            let sign = if value < 0 { "-" } else { "" };
            format!("{sign}{formatted:0>width$}")
        }
        Kind::Hex | Kind::Binary => {
            let radix = if token.kind == Kind::Hex { 16 } else { 2 };
            let value = u64::from_str_radix(digits, radix)
                .unwrap_or(u64::MAX)
                .wrapping_add_signed(delta);
            let width = digits.len();
            let formatted = match token.kind {
                Kind::Binary => format!("{value:0width$b}"),
                _ if digits.bytes().any(|b| b.is_ascii_uppercase())
                    && !digits.bytes().any(|b| b.is_ascii_lowercase()) =>
                {
                    format!("{value:0width$X}")
                }
                _ => format!("{value:0width$x}"),
            };
            format!("{prefix}{formatted}")
        }
        Kind::Boolean => {
            let lower = digits.to_lowercase();
            let other = BOOLEANS
                .iter()
                .find_map(|&(a, b)| match lower.as_str() {
                    l if l == a => Some(b),
                    l if l == b => Some(a),
                    _ => None,
                })
                .unwrap_or(digits);
            if digits.chars().all(char::is_uppercase) {
                other.to_uppercase()
            } else if digits.starts_with(char::is_uppercase) {
                let mut letters = other.chars();
                letters
                    .next()
                    .map(|first| first.to_uppercase().chain(letters).collect())
                    .unwrap_or_default()
            } else {
                other.to_owned()
            }
        }
    }
}

/// The edits `ctrl-a` (`delta` up) or `ctrl-x` (down) makes: from the
/// point `head` on, the first number on its line; or in each line of the
/// selection `selected` (letters' bytes, end excluded), the first number
/// within it.
pub(super) fn increments(
    text: &str,
    head: usize,
    selected: Option<Range<usize>>,
    delta: i64,
) -> Vec<(Range<usize>, String)> {
    let mut edits = Vec::new();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let end = start + line.len();
        let found = match &selected {
            None if (start..end.max(start + 1)).contains(&head) => tokens(line, start)
                .into_iter()
                .find(|token| token.range.end > head),
            Some(selected) if selected.start < end && start < selected.end => {
                tokens(line, start).into_iter().find(|token| {
                    token.range.start >= selected.start && token.range.end <= selected.end
                })
            }
            _ => None,
        };
        if let Some(token) = found {
            edits.push((token.range.clone(), counted(text, &token, delta)));
        }
        start = end;
    }
    edits
}
