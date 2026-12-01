//! Which `:tokens` in the words act.
//!
//! A token is a `:` at the start of a line or after whitespace, then a
//! label's name: lowercase letters and digits, with `-`, `_`, `.` and `/`
//! inside ([`rho_agent_types::LabelName`]), and after it `@` and a host's
//! name for `:rho@lab`. It ends at whitespace or at the end of the words;
//! sentence punctuation after it is not part of it (`:rho,` `(:rho)` is
//! not a token, as its `:` follows `(`), and anything else after it makes
//! the word no token (`:rho's`). So `Note:`, `12:30`, `a:b`, `https://x`,
//! `::` and a lone `:` never act, nor does `:Rho`. Nor do the faces and
//! emoji people type in prose: a name of one letter (`:p`, `:d`, `:3`) is
//! no token, as no label is ([`LabelName::MIN_LEN`]), nor is a name a `:`
//! closes (`:tada:`, `:rho@lab:`).
//!
//! Nothing acts in a line that starts with `>` (a quote), in a fenced code
//! block (from a line of three or more backticks or tildes to the line
//! that closes it, or the end), in an inline code span (a run of
//! backticks to the next run as long, on the same line), or where any
//! letter of `:name` was pasted. A directive's value may be pasted: a
//! pasted address after a typed `:repo ` is how a repository is given.
//!
//! A directive takes the next word on its line as its value, less
//! trailing sentence punctuation, unless that word is another `:token` or
//! starts in a code span; it is incomplete without one. `:repo` and `:dir`
//! take only a word that reads as a place, with a `/`, `~`, `.` or `:` in
//! it: in prose (`why does :repo register a label`) the plain word after
//! them is the sentence's, and they are incomplete.

use std::ops::Range;

use rho_agent_types::LabelName;

use crate::{Directive, Token, TokenKind};

/// Every `:token` in `text` that acts, in order, where the byte ranges in
/// `pasted` were pasted rather than typed.
pub fn scan(text: &str, pasted: &[Range<usize>]) -> Vec<Token> {
    let unplain = unplain(text);
    let mut tokens = Vec::new();
    let mut from = 0;
    while let Some(found) = text[from..].find(':') {
        let at = from + found;
        from = at + 1;
        if !starts_word(text, at) || inside(&unplain, at) {
            continue;
        }
        let Some((name, host, end)) = name_at(text, at + 1) else {
            continue;
        };
        if overlaps(pasted, at..end) {
            continue;
        }
        let kind = match (Directive::named(&name), host) {
            (Some(which), None) => {
                let value = value_after(text, end, which, &unplain);
                if let Some((range, _)) = &value {
                    from = range.end;
                }
                TokenKind::Directive { which, value }
            }
            (_, host) => TokenKind::Label { name, host },
        };
        let range = match &kind {
            TokenKind::Directive {
                value: Some((value, _)),
                ..
            } => at..value.end,
            _ => at..end,
        };
        tokens.push(Token { range, kind });
    }
    tokens
}

/// Whether the `:` at `at` starts a word: the line's first letter, or
/// after whitespace.
pub(crate) fn starts_word(text: &str, at: usize) -> bool {
    text[..at]
        .chars()
        .next_back()
        .is_none_or(char::is_whitespace)
}

/// A letter a label's name may hold.
pub(crate) fn label_letter(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || "-_./".contains(c)
}

/// A letter a label's name may start and end with.
fn label_edge(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit()
}

/// A letter a host's name after `@` may hold.
pub(crate) fn host_letter(c: char) -> bool {
    c.is_ascii_alphanumeric() || "-_.".contains(c)
}

/// What may follow a token in its word: the end of a sentence or clause.
fn trailing(c: char) -> bool {
    ",.;:!?)]}'\"".contains(c)
}

/// The name (and host) of a token whose name starts at `start`, and where
/// it ends; `None` when the word there is no token.
fn name_at(text: &str, start: usize) -> Option<(String, Option<String>, usize)> {
    let rest = &text[start..];
    let word_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let word = &rest[..word_end];
    let run = word.find(|c| !label_letter(c)).unwrap_or(word.len());
    let (name, host, len) = match word[run..].strip_prefix('@') {
        Some(after) => {
            let name = &word[..run];
            if !edged(name, label_edge) {
                return None;
            }
            let host_run = after.find(|c| !host_letter(c)).unwrap_or(after.len());
            let host = trim_to(&after[..host_run], |c| c.is_ascii_alphanumeric());
            if host.is_empty() || !edged(host, |c| c.is_ascii_alphanumeric()) {
                return None;
            }
            (name, Some(host.to_owned()), run + 1 + host.len())
        }
        None => {
            let name = trim_to(&word[..run], label_edge);
            if !edged(name, label_edge) {
                return None;
            }
            (name, None, name.len())
        }
    };
    // `:tada:` is an emoji's name, not a token.
    let after = &word[len..];
    (name.len() >= LabelName::MIN_LEN && !after.starts_with(':') && after.chars().all(trailing))
        .then(|| (name.to_owned(), host, start + len))
}

/// `word` up to its last letter that `edge` takes.
fn trim_to(word: &str, edge: impl Fn(char) -> bool) -> &str {
    word.trim_end_matches(|c| !edge(c))
}

/// Whether `word` is not empty and starts and ends with letters `edge`
/// takes.
fn edged(word: &str, edge: impl Fn(char) -> bool) -> bool {
    word.chars().next().is_some_and(&edge) && word.chars().next_back().is_some_and(&edge)
}

/// The value of the directive `which` that ends at `end`: the next word
/// on its line, which for `:repo` and `:dir` must read as a place.
fn value_after(
    text: &str,
    end: usize,
    which: Directive,
    unplain: &[Range<usize>],
) -> Option<(Range<usize>, String)> {
    let rest = &text[end..];
    // The directive's own word ends at `end`: punctuation after it leaves
    // it without a value.
    let gap = rest.find(|c| c != ' ' && c != '\t').unwrap_or(rest.len());
    if gap == 0 {
        return None;
    }
    let start = end + gap;
    let word = &text[start..];
    let word = &word[..word.find(char::is_whitespace).unwrap_or(word.len())];
    let value = word.trim_end_matches(trailing);
    if value.is_empty() || value.starts_with(':') || inside(unplain, start) {
        return None;
    }
    let place = matches!(which, Directive::Repo | Directive::Dir);
    if place && !value.contains(['/', '~', '.', ':']) {
        return None;
    }
    Some((start..start + value.len(), value.to_owned()))
}

/// Whether byte `at` is in one of `ranges`.
pub(crate) fn inside(ranges: &[Range<usize>], at: usize) -> bool {
    ranges.iter().any(|range| range.contains(&at))
}

/// Whether any byte of `range` is in one of `ranges`.
pub(crate) fn overlaps(ranges: &[Range<usize>], range: Range<usize>) -> bool {
    ranges
        .iter()
        .any(|other| other.start < range.end && range.start < other.end)
}

/// The byte ranges of `text` that are not plain prose: quote lines, fenced
/// code blocks with their fences, and inline code spans.
pub(crate) fn unplain(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    // The open fence's letter and how long it is.
    let mut fence: Option<(char, usize)> = None;
    let mut start = 0;
    for line in text.split('\n') {
        let end = start + line.len();
        let lead = line.trim_start_matches([' ', '\t']);
        let run = |c: char| lead.chars().take_while(|&l| l == c).count();
        match fence {
            Some((c, len)) => {
                out.push(start..end);
                if run(c) >= len && lead[run(c)..].trim().is_empty() {
                    fence = None;
                }
            }
            None if run('`') >= 3 => {
                fence = Some(('`', run('`')));
                out.push(start..end);
            }
            None if run('~') >= 3 => {
                fence = Some(('~', run('~')));
                out.push(start..end);
            }
            None if lead.starts_with('>') => out.push(start..end),
            None => code_spans(line, start, &mut out),
        }
        start = end + 1;
    }
    out
}

/// The inline code spans of `line`, which starts at byte `start`: a run
/// of backticks to the next run exactly as long. A run with none after it
/// is only backticks.
fn code_spans(line: &str, start: usize, out: &mut Vec<Range<usize>>) {
    let runs: Vec<Range<usize>> = {
        let mut runs = Vec::new();
        let mut at = 0;
        while let Some(found) = line[at..].find('`') {
            let from = at + found;
            let len = line[from..].chars().take_while(|&c| c == '`').count();
            runs.push(from..from + len);
            at = from + len;
        }
        runs
    };
    let mut next = 0;
    while next < runs.len() {
        let open = &runs[next];
        let close = (next + 1..runs.len()).find(|&i| runs[i].len() == open.len());
        match close {
            Some(close) => {
                out.push(start + open.start..start + runs[close].end);
                next = close + 1;
            }
            None => next += 1,
        }
    }
}

#[cfg(test)]
// A byte range alone is what these tests mean by `[0..4]`.
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;

    fn label(name: &str) -> TokenKind {
        TokenKind::Label {
            name: name.into(),
            host: None,
        }
    }

    /// The tokens of `text`, as the words they span.
    fn acting(text: &str, pasted: &[Range<usize>]) -> Vec<String> {
        scan(text, pasted)
            .iter()
            .map(|token| text[token.range.clone()].to_owned())
            .collect()
    }

    #[test]
    fn a_typed_token_acts_at_a_line_start_after_a_space_or_after_a_newline() {
        let text = ":rho fix it\nthen :tide too\n:roboman";
        let tokens = scan(text, &[]);
        let kinds: Vec<_> = tokens.iter().map(|token| token.kind.clone()).collect();
        assert_eq!(kinds, [label("rho"), label("tide"), label("roboman")]);
        let ranges: Vec<_> = tokens.iter().map(|token| token.range.clone()).collect();
        assert_eq!(ranges, [0..4, 17..22, 27..35]);
        assert_eq!(acting("a\t:rho", &[]), [":rho"]);
    }

    #[test]
    fn a_host_s_label_names_the_host_after_an_at() {
        let tokens = scan("see :rho@lab and :org/tide@my-box.", &[]);
        let kinds: Vec<_> = tokens.iter().map(|token| token.kind.clone()).collect();
        assert_eq!(
            kinds,
            [
                TokenKind::Label {
                    name: "rho".into(),
                    host: Some("lab".into())
                },
                TokenKind::Label {
                    name: "org/tide".into(),
                    host: Some("my-box".into())
                },
            ]
        );
        assert_eq!(acting(":rho@", &[]), Vec::<String>::new(), "no host yet");
        assert_eq!(acting(":rho@lab@x", &[]), Vec::<String>::new());
    }

    #[test]
    fn prose_with_colons_never_acts() {
        for text in [
            "Note: the clock",
            "at 12:30 today",
            "https://github.com/org/rho",
            "see a:b",
            "a :: b",
            "a lone : here",
            ":",
            ":Rho is capitalised",
            ":-) smiles",
            ":p and :d and :3 are faces",
            ":p@lab",
            "party :tada: :rho:",
            ":rho@lab: done",
            "(:rho)",
            ":rho's",
            ":rho-",
            "git@github.com:org/tide.git",
        ] {
            assert_eq!(acting(text, &[]), Vec::<String>::new(), "{text:?}");
        }
    }

    #[test]
    fn punctuation_after_a_token_ends_it() {
        assert_eq!(
            acting("on :rho, :tide. and :a.b; or :org/x!", &[]),
            [":rho", ":tide", ":a.b", ":org/x"]
        );
        // Inside, the same letters are the name's.
        assert_eq!(acting(":a.b-c_d/e", &[]), [":a.b-c_d/e"]);
    }

    #[test]
    fn quotes_code_and_fences_never_act() {
        for text in [
            "> :rho said so",
            "  >:rho nested",
            "use `:rho` here",
            "use ``a ` :rho`` here",
            "```\n:rho\n```",
            "~~~~\n:rho\n~~~\n:tide\n~~~~",
            "```rust\nlet x = 1;\n:rho",
        ] {
            assert_eq!(acting(text, &[]), Vec::<String>::new(), "{text:?}");
        }
        // Outside them, on the same lines or after them, tokens act.
        assert_eq!(acting("`code` :rho `more`", &[]), [":rho"]);
        assert_eq!(acting("```\nx\n```\n:rho", &[]), [":rho"]);
        assert_eq!(acting("> quoted\n:rho", &[]), [":rho"]);
        // An unclosed backtick is a backtick: the span needs its closing run.
        assert_eq!(acting("a ` :rho", &[]), [":rho"]);
        assert_eq!(acting("``a` :rho", &[]), [":rho"]);
    }

    #[test]
    fn a_pasted_token_never_acts_but_a_pasted_value_does() {
        let text = "fix :rho now";
        assert_eq!(acting(text, &[4..8]), Vec::<String>::new());
        assert_eq!(acting(text, &[5..6]), Vec::<String>::new(), "one letter");
        assert_eq!(acting(text, &[0..4]), [":rho"], "pasted up to its colon");
        assert_eq!(acting(text, &[8..12]), [":rho"], "pasted after it");

        let text = ":repo git@github.com:org/tide.git audit";
        let tokens = scan(text, &[6..33]);
        assert_eq!(
            tokens,
            [Token {
                range: 0..33,
                kind: TokenKind::Directive {
                    which: Directive::Repo,
                    value: Some((6..33, "git@github.com:org/tide.git".into()))
                }
            }]
        );
    }

    #[test]
    fn a_directive_takes_the_next_word_on_its_line() {
        let value = |text: &str| -> Vec<(Directive, Option<String>)> {
            scan(text, &[])
                .into_iter()
                .filter_map(|token| match token.kind {
                    TokenKind::Directive { which, value } => {
                        Some((which, value.map(|(_, value)| value)))
                    }
                    TokenKind::Label { .. } => None,
                })
                .collect()
        };
        use Directive::*;
        assert_eq!(
            value(":model fable-high go"),
            [(Model, Some("fable-high".into()))]
        );
        assert_eq!(value(":dir   ~/src/x."), [(Dir, Some("~/src/x".into()))]);
        // Alone, at the end of its line, or before another token: none yet.
        assert_eq!(value(":repo"), [(Repo, None)]);
        assert_eq!(value(":repo\ngit@x:y"), [(Repo, None)]);
        assert_eq!(value(":repo :rho"), [(Repo, None)]);
        assert_eq!(value(":repo, then"), [(Repo, None)]);
        assert_eq!(value(":host `lab`"), [(Host, None)], "a code span");
        // In prose, the plain word after `:repo` or `:dir` is the
        // sentence's; a place has a `/`, `~`, `.` or `:`. Any word is a
        // host's or a runtime's name.
        assert_eq!(value("why does :repo register"), [(Repo, None)]);
        assert_eq!(value("so :dir works."), [(Dir, None)]);
        assert_eq!(value(":repo tide."), [(Repo, None)], "less its stop");
        for place in ["org/tide", "~", "tide.git", "git@x:y", "./x"] {
            assert_eq!(
                value(&format!(":repo {place} go")),
                [(Repo, Some(place.into()))]
            );
            assert_eq!(value(&format!(":dir {place}")), [(Dir, Some(place.into()))]);
        }
        assert_eq!(value(":host behave"), [(Host, Some("behave".into()))]);
        assert_eq!(value(":model behave"), [(Model, Some("behave".into()))]);
        // The value is no token of its own, and the scan goes on after it.
        assert_eq!(acting(":host lab :rho@lab", &[]), [":host lab", ":rho@lab"]);
        assert_eq!(acting(":dir /tmp/:x :rho", &[]), [":dir /tmp/:x", ":rho"]);
        // A directive's name is never a label, not even with a host.
        assert_eq!(value(":repo"), [(Repo, None)]);
        assert_eq!(
            scan(":repo@lab", &[])[0].kind,
            TokenKind::Label {
                name: "repo".into(),
                host: Some("lab".into())
            }
        );
    }
}
