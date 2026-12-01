//! Finding text, the one way every `Write` and `Read` surface finds it
//! (`window.Screen`): `/` and `?` ask what to find, `n` and `N` find it
//! again, and the echo says which match of how many, and `search wrapped`
//! when it went round the end. The editor finds in its text, the reader
//! in a page's laid-out words; a screen whose items are lines of text,
//! such as a chart or a log, finds among them with [`ItemSearch`].

use std::ops::Range;
use std::rc::Rc;

use dioxus_native::prelude::*;

use crate::{Frame, Keyed, Prompt};

/// Where `query` is in `text`, without overlaps. Case does not count
/// unless the query has a capital in it, as in Helix and in vim's
/// `smartcase`.
pub fn matches(text: &str, query: &str) -> Vec<Range<usize>> {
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
pub fn next(matches: &[Range<usize>], point: usize, backwards: bool) -> Option<(usize, bool)> {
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

/// Where a search landed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    /// Which match it is, from the start, and how many there are.
    pub at: usize,
    pub of: usize,
    /// It went round the end (or the start, searching back) to find it.
    pub wrapped: bool,
}

/// What the echo line says of a search for `query` that landed on
/// `found`, or found nothing.
pub fn said(query: &str, found: Option<Found>) -> String {
    match found {
        None => format!("search: no {query}"),
        Some(found) if found.wrapped => {
            format!("search wrapped · {} of {}", found.at + 1, found.of)
        }
        Some(found) => format!("search: {} of {}", found.at + 1, found.of),
    }
}

/// The item after item `at` (before it, `backwards`) whose text holds
/// `query`, going round the end, among `items`.
pub fn next_item(
    items: &[String],
    query: &str,
    at: usize,
    backwards: bool,
) -> Option<(usize, Found)> {
    let holding: Vec<usize> = (0..items.len())
        .filter(|&item| !matches(&items[item], query).is_empty())
        .collect();
    let places: Vec<Range<usize>> = holding.iter().map(|&item| item..item + 1).collect();
    let (which, wrapped) = next(&places, at, backwards)?;
    Some((
        holding[which],
        Found {
            at: which,
            of: holding.len(),
            wrapped,
        },
    ))
}

/// A screen's items, read when a search needs them: each one's text.
pub type ItemTexts = Rc<dyn Fn() -> Vec<String>>;

/// A search among a `Read` surface's items, each a line of text, such as
/// a chart's rows: `/` and `?` ask, moving to the item that holds what is
/// typed as it is typed, `escape` goes back to where it began, and `n`
/// and `N` go on. Cheap to copy.
#[derive(Clone, Copy)]
pub struct ItemSearch {
    /// The last search, and whether it went back (`?`).
    searched: Signal<Option<(String, bool)>>,
}

/// Makes the calling screen's item search, once.
pub fn use_item_search() -> ItemSearch {
    use_hook(|| ItemSearch {
        searched: Signal::new(None),
    })
}

impl ItemSearch {
    /// `/`, `?`, `n` or `N` in `NOR`, on the item at `at` of those
    /// `items` reads; `go` moves to an item. Any other key is passed.
    pub fn key(
        &self,
        frame: Frame,
        key: &KeyboardData,
        items: ItemTexts,
        at: usize,
        go: Rc<dyn Fn(usize)>,
    ) -> Keyed {
        if key
            .modifiers()
            .intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::META)
        {
            return Keyed::Passed;
        }
        let Key::Character(c) = key.key() else {
            return Keyed::Passed;
        };
        match c.as_str() {
            "/" | "?" => self.ask(frame, items, at, go, c == "?"),
            "n" | "N" => {
                let Some((query, backwards)) = self.searched.peek().clone() else {
                    return Keyed::Passed;
                };
                let found = next_item(&items(), &query, at, backwards != (c == "N"));
                if let Some((item, _)) = found {
                    go(item);
                }
                frame.echo(said(&query, found.map(|(_, found)| found)));
            }
            _ => return Keyed::Passed,
        }
        Keyed::Handled
    }

    fn ask(
        &self,
        frame: Frame,
        items: ItemTexts,
        from: usize,
        go: Rc<dyn Fn(usize)>,
        backwards: bool,
    ) {
        let find = {
            let (items, go) = (items.clone(), go.clone());
            move |line: &str| {
                let found = next_item(&items(), line, from, backwards);
                go(found.map_or(from, |(item, _)| item));
                found.map(|(_, found)| found)
            }
        };
        let typed = find.clone();
        let searched = self.searched;
        let question = if backwards { "rsearch:" } else { "search:" };
        frame.ask(
            Prompt::new(
                question,
                |_| Vec::new(),
                move |frame, line, _| {
                    if line.is_empty() {
                        return;
                    }
                    let found = find(&line);
                    frame.echo(said(&line, found));
                    let mut searched = searched;
                    searched.set(Some((line, backwards)));
                },
            )
            .on_typed(move |_, line| {
                typed(line);
            })
            .on_cancel(move |_| go(from)),
        );
    }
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

    /// Among rows, `n` goes to the next row holding the query, not the one
    /// it is on, and from the last holding it round to the first, saying
    /// so; `N` goes back the same way.
    #[test]
    fn an_item_search_steps_rows_that_hold_it_and_says_when_it_wrapped() {
        let rows: Vec<String> = ["usage", "work 2h", "home 1h", "total", "work 30m"]
            .map(str::to_owned)
            .to_vec();
        let step = |at, backwards| {
            next_item(&rows, "work", at, backwards)
                .map(|(item, found)| (item, said("work", Some(found))))
        };
        assert_eq!(step(0, false), Some((1, "search: 1 of 2".to_owned())));
        assert_eq!(step(1, false), Some((4, "search: 2 of 2".to_owned())));
        assert_eq!(
            step(4, false),
            Some((1, "search wrapped · 1 of 2".to_owned()))
        );
        assert_eq!(step(4, true), Some((1, "search: 1 of 2".to_owned())));
        assert_eq!(
            step(1, true),
            Some((4, "search wrapped · 2 of 2".to_owned()))
        );
        assert_eq!(next_item(&rows, "nothing", 0, false), None);
        assert_eq!(said("nothing", None), "search: no nothing");
    }
}
