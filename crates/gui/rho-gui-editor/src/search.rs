//! Finding text: what `/`, `?`, `n` and `N` select (`window.Every editor
//! screen`), as rho-gui's frame found it.

use std::ops::Range;

/// Where `query` is in `text`, without overlaps. Case does not count
/// unless the query has a capital in it, as in Helix and in vim's
/// `smartcase`.
pub(crate) fn matches(text: &str, query: &str) -> Vec<Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }
    let exact = query.chars().any(char::is_uppercase);
    let same = |a: char, b: char| match exact {
        true => a == b,
        false => a.to_lowercase().eq(b.to_lowercase()),
    };
    let mut found = Vec::new();
    let mut starts = text.char_indices();
    while let Some((start, _)) = starts.next() {
        let mut rest = text[start..].char_indices();
        let mut wanted = query.chars();
        let end = loop {
            match (wanted.next(), rest.next()) {
                (None, Some((at, _))) => break Some(start + at),
                (None, None) => break Some(text.len()),
                (Some(want), Some((_, got))) if same(want, got) => {}
                _ => break None,
            }
        };
        if let Some(end) = end {
            found.push(start..end);
            // The next match starts after this one.
            while starts.offset() < end {
                starts.next();
            }
        }
    }
    found
}

/// The match after `point`, or before it when `backwards`, going round
/// the end when there is none that way; and whether it went round.
pub(crate) fn next(
    matches: &[Range<usize>],
    point: usize,
    backwards: bool,
) -> Option<(usize, bool)> {
    let last = matches.len().checked_sub(1)?;
    Some(match backwards {
        false => match matches.iter().position(|found| found.start > point) {
            Some(at) => (at, false),
            None => (0, true),
        },
        true => match matches.iter().rposition(|found| found.start < point) {
            Some(at) => (at, false),
            None => (last, true),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "error one\nok\nError two\nerror three";

    fn find(query: &str, point: usize, backwards: bool) -> Option<(Range<usize>, bool)> {
        let found = matches(TEXT, query);
        next(&found, point, backwards).map(|(at, wrapped)| (found[at].clone(), wrapped))
    }

    #[test]
    fn n_goes_on_past_the_match_it_stands_on_and_round_the_end() {
        assert_eq!(find("error", 0, false), Some((13..18, false)));
        assert_eq!(find("error", 13, false), Some((23..28, false)));
        assert_eq!(find("error", 23, false), Some((0..5, true)));
    }

    #[test]
    fn going_back_goes_round_the_start() {
        assert_eq!(find("error", 23, true), Some((13..18, false)));
        assert_eq!(find("error", 0, true), Some((23..28, true)));
    }

    #[test]
    fn a_capital_in_the_query_matches_case() {
        assert_eq!(matches(TEXT, "Error"), vec![13..18]);
        assert_eq!(matches(TEXT, "error").len(), 3);
        assert_eq!(find("nothing", 0, false), None);
        assert!(matches(TEXT, "").is_empty());
    }

    #[test]
    fn matches_do_not_overlap_and_end_past_wide_letters() {
        assert_eq!(matches("aaaa", "aa"), vec![0..2, 2..4]);
        // "ß" is two bytes; the match after it starts where it ends.
        assert_eq!(matches("ßab ab", "ab"), vec![2..4, 5..7]);
    }

    /// `é` is two bytes and `ü` folds from `Ü`: the ranges land on the
    /// text's own boundaries whatever its letters, and a match may end
    /// the text.
    #[test]
    fn matches_are_byte_ranges_of_the_text_whatever_its_letters() {
        let text = "café ÜBER über";
        assert_eq!(matches(text, "über"), vec![6..11, 12..17]);
        assert_eq!(&text[6..11], "ÜBER");
        assert_eq!(matches("ends on it", "it"), vec![8..10]);
    }
}
