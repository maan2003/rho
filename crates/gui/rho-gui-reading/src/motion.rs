//! Where each key moves the point and what it selects, over the text of
//! a [`Page`], as Helix moves over a buffer: the motions the editor
//! shares ([`rho_gui_motion`]) over the page's letters, and those only a
//! page has, by drawn line and by search.

use rho_gui_motion::Letters;
pub(crate) use rho_gui_motion::{
    Find, Object, extend_lines, find_letter, first_letter, line_end, next_word_end,
    next_word_start, object, previous_word_start, select_line, step_text_line, text_line,
};

use crate::page::{At, Page};

/// The selection: from `anchor` through `head`, both letters included.
pub(crate) type Selection = rho_gui_motion::Selection<At>;

/// A block is an inline root, and a letter a drawn grapheme.
impl Letters for Page<'_> {
    type At = At;

    fn next(&self, at: At) -> Option<At> {
        Page::next(self, at)
    }

    fn previous(&self, at: At) -> Option<At> {
        Page::previous(self, at)
    }

    fn block(&self, at: At) -> (&str, usize) {
        (self.root(at).text, at.offset)
    }

    fn same_block(&self, a: At, b: At) -> bool {
        a.root == b.root
    }

    fn letter(&self, at: At, offset: usize) -> At {
        let root = self.root(at);
        let (line, letter) = root.place(offset);
        At {
            root: at.root,
            offset: root.line(line).letters[letter].range.start,
        }
    }
}

/// `}`: the next blank line in the block, as the editor's `}` goes (or
/// the first letter after it, where a blank line draws none), or else
/// the next block's start; in the last block, its last letter.
pub(crate) fn next_paragraph(page: &Page, at: At) -> At {
    let root = &page.roots[at.root];
    let blank = rho_gui_motion::next_paragraph(root.text, at.offset);
    let is_blank = root.text[blank..]
        .split('\n')
        .next()
        .is_some_and(|line| line.trim().is_empty());
    match is_blank.then(|| root.letter_at(blank)).flatten() {
        Some(offset) if offset > at.offset => At { offset, ..at },
        _ if at.root + 1 < page.roots.len() => page.root_start(at.root + 1),
        _ => page.root_end(at.root),
    }
}

/// `{`: the blank line before `at` in its block, as the editor's `{`
/// goes, or the block's start, or before that the last of the block
/// before; at the page's first letter, there.
pub(crate) fn previous_paragraph(page: &Page, at: At) -> At {
    // The start of a paragraph in `root` before `offset`.
    let start_before = |root: usize, offset: usize| -> Option<At> {
        let text = page.roots[root].text;
        let mut from = offset;
        loop {
            let blank = rho_gui_motion::previous_paragraph(text, from);
            let start = page.roots[root]
                .letter_at(blank)
                .unwrap_or(page.root_start(root).offset);
            if start < offset {
                return Some(At {
                    root,
                    offset: start,
                });
            }
            if blank == 0 {
                return None;
            }
            from = blank;
        }
    };
    start_before(at.root, at.offset)
        .or_else(|| {
            let root = at.root.checked_sub(1)?;
            start_before(root, page.roots[root].text.len())
        })
        .unwrap_or(at)
}

/// `mm`: the bracket that pairs with the first one at or after the
/// point on its line, in its block.
pub(crate) fn matching_bracket(page: &Page, at: At) -> Option<At> {
    let offset = rho_gui_motion::matching_bracket(page.root(at).text, at.offset)?;
    Some(Letters::letter(page, at, offset))
}

/// `j`, `k`: `by` drawn lines down (or up), at `x` on the line or the
/// letter nearest before it. `None` above the first line.
pub(crate) fn vertical(page: &Page, at: At, by: isize, x: f32) -> Option<At> {
    let (mut root, mut line) = (at.root, page.place(at).0);
    for _ in 0..by.unsigned_abs() {
        if by > 0 {
            if line + 1 < page.roots[root].line_count() {
                line += 1;
            } else if root + 1 < page.roots.len() {
                (root, line) = (root + 1, 0);
            }
        } else if line > 0 {
            line -= 1;
        } else {
            // Above the first line: out of the regions.
            root = root.checked_sub(1)?;
            line = page.roots[root].line_count() - 1;
        }
    }
    Some(page.at_x((root, line), x))
}

/// The line whose top is nearest `y` (viewport pixels), as its letter at
/// `x`. The roots run down the page in order, so only those around `y`
/// are read.
pub(crate) fn at_y(page: &Page, y: f32, x: f32) -> Option<At> {
    let below = page.roots.partition_point(|root| root.top() <= y);
    // The root `y` is in, and those beside it, such as a quote's mark.
    let near = below.saturating_sub(3)..(below + 2).min(page.roots.len());
    let line = near
        .flat_map(|root| (0..page.roots[root].line_count()).map(move |line| (root, line)))
        .min_by(|&a, &b| {
            let a = (page.line_box(a).0 - y).abs();
            let b = (page.line_box(b).0 - y).abs();
            a.total_cmp(&b)
        })?;
    Some(page.at_x(line, x))
}

/// How far past a window's edge a line may reach and still be in it, for
/// the rounding of where it is drawn.
pub(crate) const EDGE: f32 = 0.5;

/// The first line wholly in `window` (its top and foot in viewport
/// pixels), or with `last` the last, as its letter at `x`. The roots run
/// down the page in order, so only those in the window are read.
pub(crate) fn in_window(page: &Page, window: (f32, f32), last: bool, x: f32) -> Option<At> {
    let (top, foot) = window;
    // From the root the window's top is in, and those beside it.
    let from = page
        .roots
        .partition_point(|root| root.top() <= top)
        .saturating_sub(3);
    let to = page.roots.partition_point(|root| root.top() < foot);
    let lines = (from..to)
        .flat_map(|root| (0..page.roots[root].line_count()).map(move |line| (root, line)))
        .filter(|&line| {
            let (line_top, line_foot) = page.line_box(line);
            line_top >= top - EDGE && line_foot <= foot + EDGE
        });
    let line = match last {
        false => lines.min_by(|&a, &b| page.line_box(a).0.total_cmp(&page.line_box(b).0)),
        true => lines.max_by(|&a, &b| page.line_box(a).1.total_cmp(&page.line_box(b).1)),
    }?;
    Some(page.at_x(line, x))
}

/// Where `query` is in the page, smart-case: a query with a capital
/// letter matches case, one without does not. A match is within a root,
/// from the letter it starts in to the one its last letter starts, read
/// off the text alone: a page's matches are counted and stepped through
/// without laying out the roots they are in.
pub(crate) fn find(page: &Page, query: &str) -> Vec<Selection> {
    if query.is_empty() {
        return Vec::new();
    }
    let exact = query.chars().any(char::is_uppercase);
    let mut found = Vec::new();
    for (root, text) in page.roots.iter().enumerate() {
        for (start, length) in starts(text.text, query, exact) {
            let last = text.text[..start + length]
                .char_indices()
                .next_back()
                .map_or(start, |(i, _)| i);
            found.push(Selection {
                anchor: At {
                    root,
                    offset: start,
                },
                head: At { root, offset: last },
            });
        }
    }
    found
}

/// How many times `query` is in `text`, as [`find`] looks for it.
pub(crate) fn count(text: &str, query: &str, exact: bool) -> usize {
    match query.is_empty() {
        true => 0,
        false => starts(text, query, exact).count(),
    }
}

/// Whether `query` is in `text`, as [`find`] looks for it.
pub(crate) fn contains(text: &str, query: &str, exact: bool) -> bool {
    !query.is_empty() && starts(text, query, exact).next().is_some()
}

/// Where `query` starts in `text`, and its length there in bytes, at
/// every letter, so matches may overlap. An ASCII query matches only
/// ASCII letters, found by a vectorised search for its first byte, which
/// a long page and a list's count need (so `k` does not find the Kelvin
/// sign, which lowers to it).
fn starts<'t>(
    text: &'t str,
    query: &'t str,
    exact: bool,
) -> Box<dyn Iterator<Item = (usize, usize)> + 't> {
    if query.is_ascii() {
        return Box::new(ascii_starts(text, query, exact).map(move |start| (start, query.len())));
    }
    let at = move |start: usize| Some((start, matches(&text[start..], query, exact)?));
    Box::new(text.char_indices().filter_map(move |(start, _)| at(start)))
}

/// Where the ASCII `query` starts in `text`, matches overlapping.
fn ascii_starts<'t>(
    text: &'t str,
    query: &'t str,
    exact: bool,
) -> impl Iterator<Item = usize> + 't {
    let (text, query) = (text.as_bytes(), query.as_bytes());
    let first = query.first().copied().unwrap_or_default();
    let (lower, upper) = match exact {
        true => (first, first),
        false => (first.to_ascii_lowercase(), first.to_ascii_uppercase()),
    };
    let mut from = 0;
    std::iter::from_fn(move || {
        if query.is_empty() {
            return None;
        }
        while from < text.len() {
            let start = from + memchr::memchr2(lower, upper, &text[from..])?;
            from = start + 1;
            let Some(there) = text.get(start..start + query.len()) else {
                return None;
            };
            let same = match exact {
                true => there == query,
                false => there.eq_ignore_ascii_case(query),
            };
            if same {
                return Some(start);
            }
        }
        None
    })
}

/// The length in bytes of `query` at the start of `text`, if it is there.
fn matches(text: &str, query: &str, exact: bool) -> Option<usize> {
    let mut text_chars = text.char_indices();
    for q in query.chars() {
        let (_, t) = text_chars.next()?;
        let same = match exact {
            true => q == t,
            false => q.to_lowercase().eq(t.to_lowercase()),
        };
        if !same {
            return None;
        }
    }
    Some(text_chars.next().map_or(text.len(), |(i, _)| i))
}

/// The match after `at` (or before it, `backward`), around the end.
pub(crate) fn next_match(found: &[Selection], at: Option<At>, backward: bool) -> Option<Selection> {
    let after = |m: &&Selection| at.is_none_or(|at| m.anchor > at);
    let before = |m: &&Selection| at.is_none_or(|at| m.anchor < at);
    match backward {
        false => found.iter().find(after).or(found.first()).copied(),
        true => found.iter().rev().find(before).or(found.last()).copied(),
    }
}

/// `>`: the lines of text the selection touches, each with `> ` in
/// front, and how many they are; a blank quoted line keeps two blocks
/// apart. `None` unless the selection is in one region.
pub(crate) fn quote(page: &Page, selection: Selection) -> Option<(String, usize)> {
    let (start, end) = (selection.start(), selection.end());
    if page.root(start).region != page.root(end).region {
        return None;
    }
    let mut lines: Vec<&str> = Vec::new();
    for (root, range) in page.ranges(start, end) {
        let text = &page.roots[root].text;
        if !lines.is_empty() {
            lines.push("");
        }
        let mut offset = 0;
        for line in text.split('\n') {
            let span = offset..offset + line.len() + 1;
            offset = span.end;
            if span.start < range.end.max(range.start + 1) && range.start < span.end {
                lines.push(line);
            }
        }
    }
    let mut quoted = String::new();
    for line in &lines {
        quoted.push_str("> ");
        quoted.push_str(&line.replace('\u{FFFC}', ""));
        quoted.push('\n');
    }
    Some((quoted, lines.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(root: usize, offset: usize) -> At {
        At { root, offset }
    }

    fn sel(anchor: At, head: At) -> Selection {
        Selection { anchor, head }
    }

    #[test]
    fn f_and_t_find_the_letter_ahead_and_t_steps_past_one_it_is_next_to() {
        // Two roots: finding goes on into the next block, as Helix does.
        let page = Page::of(&[&[&["a(b)c(d)"]], &[&["x)y"]]]);
        let f = |offset, find, c| find_letter(&page, at(0, offset), find, c);
        assert_eq!(f(0, Find::To, ')'), Some(sel(at(0, 0), at(0, 3))));
        assert_eq!(f(0, Find::Till, ')'), Some(sel(at(0, 0), at(0, 2))));
        // Already right before it: on to the next `)`.
        assert_eq!(f(2, Find::Till, ')'), Some(sel(at(0, 2), at(0, 6))));
        assert_eq!(f(7, Find::To, ')'), Some(sel(at(0, 7), at(1, 1))));
        assert_eq!(f(7, Find::BackTo, '('), Some(sel(at(0, 7), at(0, 5))));
        assert_eq!(f(7, Find::BackTill, '('), Some(sel(at(0, 7), at(0, 6))));
        assert_eq!(f(0, Find::To, 'z'), None);
    }

    #[test]
    fn mi_and_ma_select_inside_and_around_the_nearest_pair() {
        let page = Page::of(&[&[&["f(a [b] \"c\") end"]]]);
        let o = |offset, kind: Object, around| object(&page, at(0, offset), kind, around);
        let parens = Object::Pair {
            open: '(',
            close: ')',
        };
        // On `b`, inside the brackets that hold the square ones.
        assert_eq!(o(5, parens, false), Some(sel(at(0, 2), at(0, 10))));
        assert_eq!(o(5, parens, true), Some(sel(at(0, 1), at(0, 11))));
        // On the opening bracket itself: that pair.
        assert_eq!(o(1, parens, false), Some(sel(at(0, 2), at(0, 10))));
        // `m`: the nearest of any kind, here the square brackets.
        assert_eq!(o(5, Object::AnyPair, false), Some(sel(at(0, 5), at(0, 5))));
        // Inside the quotes, `m` finds them before the parentheses.
        assert_eq!(o(9, Object::AnyPair, true), Some(sel(at(0, 8), at(0, 10))));
        // Outside every pair.
        assert_eq!(o(13, parens, false), None);
        // `maw` takes the space after the word.
        assert_eq!(
            o(2, Object::Word { big: false }, true),
            Some(sel(at(0, 2), at(0, 3)))
        );
        assert_eq!(
            o(15, Object::Word { big: false }, false),
            Some(sel(at(0, 13), at(0, 15)))
        );
    }

    #[test]
    fn braces_go_by_blank_lines_in_a_block_and_then_by_blocks() {
        // A block with a blank line in it, then two more blocks.
        let page = Page::of(&[&[&["one\n", "\n", "two"], &["three"]], &[&["four"]]]);
        let next = |root, offset| next_paragraph(&page, at(root, offset));
        let previous = |root, offset| previous_paragraph(&page, at(root, offset));
        assert_eq!(next(0, 0), at(0, 4), "to the blank line");
        assert_eq!(next(0, 4), at(1, 0), "no more in the block: the next");
        assert_eq!(next(1, 2), at(2, 0), "into the next region");
        assert_eq!(next(2, 0), at(2, 3), "the last block: its last letter");
        assert_eq!(previous(2, 2), at(2, 0), "this block's start");
        assert_eq!(previous(2, 0), at(1, 0), "at its start: the block before");
        assert_eq!(previous(1, 0), at(0, 4), "its last blank line");
        assert_eq!(previous(0, 4), at(0, 0));
        assert_eq!(previous(0, 0), at(0, 0), "the page's first letter");
    }

    #[test]
    fn mm_goes_to_the_bracket_paired_with_the_next_one_on_the_line() {
        let page = Page::of(&[&[&["f(a [b] c)"]]]);
        let mm = |offset| matching_bracket(&page, at(0, offset));
        assert_eq!(mm(0), Some(at(0, 9)));
        assert_eq!(mm(9), Some(at(0, 1)));
        // On `b`: the next bracket is `]`, which pairs with `[`.
        assert_eq!(mm(5), Some(at(0, 4)));
        assert_eq!(matching_bracket(&Page::of(&[&[&["none"]]]), at(0, 0)), None);
    }

    #[test]
    fn the_lines_in_the_window_are_those_wholly_in_it() {
        // Lines every 20 px: `a0` 0 to 20, `a1` to 40; `b0` 40 to 60 and on
        // to `b3` at 100 to 120; `c0` 120 to 140.
        let page = Page::of(&[&[&["a0", "a1"]], &[&["b0", "b1", "b2", "b3"]], &[&["c0"]]]);
        let first = |window| in_window(&page, window, false, 10.0);
        let last = |window| in_window(&page, window, true, 10.0);
        // The window from 30 to 110 cuts `a1` and `b3`: the lines in it
        // are `b0` to `b2`, the last root above its top included.
        assert_eq!(first((30.0, 110.0)), Some(at(1, 1)));
        assert_eq!(last((30.0, 110.0)), Some(at(1, 5)));
        // On the edges exactly, `a1` and `b3` are in.
        assert_eq!(first((20.0, 120.0)), Some(at(0, 3)));
        assert_eq!(last((20.0, 120.0)), Some(at(1, 7)));
        // Shorter than a line: none.
        assert_eq!(first((45.0, 55.0)), None);
    }

    #[test]
    fn a_click_lands_on_the_letter_under_it_in_the_region_clicked() {
        let mut page = Page::of(&[&[&["ab", "cd"]], &[&["efgh"]]]);
        // The second region's text starts 100 pixels in.
        page.roots[1].move_to(40.0, 100.0);
        assert_eq!(page.hit("r0", 15.0, 25.0), Some(at(0, 3)));
        // Below the region's last line, but in the region: that line, not
        // the next region's line under the click.
        assert_eq!(page.hit("r0", 5.0, 55.0), Some(at(0, 2)));
        assert_eq!(page.hit("r1", 115.0, 50.0), Some(at(1, 1)));
        assert_eq!(page.hit("r1", 50.0, 50.0), Some(at(1, 0)));
        assert_eq!(page.hit("r2", 0.0, 0.0), None);
        // A mark beside its words, on the same line: the one under x.
        let mut page = Page::of(&[&[&[">"], &["words"]]]);
        page.roots[1].move_to(0.0, 20.0);
        assert_eq!(page.hit("r0", 45.0, 5.0), Some(at(1, 2)));
        assert_eq!(page.hit("r0", 0.0, 5.0), Some(at(0, 0)));
    }

    #[test]
    fn w_selects_the_word_and_the_space_after_it_then_the_next_word() {
        let page = Page::of(&[&[&["one two"]]]);
        let first = next_word_start(&page, at(0, 0), false).unwrap();
        assert_eq!(first, sel(at(0, 0), at(0, 3)));
        // From the space, the next word without the space before it.
        let second = next_word_start(&page, first.head, false).unwrap();
        assert_eq!(second, sel(at(0, 4), at(0, 6)));
        // Punctuation is a word of its own; `W` takes it with the letters.
        let page = Page::of(&[&[&["a.b c"]]]);
        assert_eq!(
            next_word_start(&page, at(0, 0), false).unwrap(),
            sel(at(0, 1), at(0, 1))
        );
        assert_eq!(
            next_word_start(&page, at(0, 0), true).unwrap(),
            sel(at(0, 0), at(0, 3))
        );
    }

    #[test]
    fn e_and_b_skip_the_space_between_words_and_e_goes_on_into_the_next_root() {
        let page = Page::of(&[&[&["one  two"]]]);
        assert_eq!(
            next_word_end(&page, at(0, 2), false).unwrap(),
            sel(at(0, 3), at(0, 7))
        );
        // `b` from inside a word goes back to its start only.
        assert_eq!(
            previous_word_start(&page, at(0, 6), false).unwrap(),
            sel(at(0, 6), at(0, 5))
        );
        assert_eq!(
            previous_word_start(&page, at(0, 5), false).unwrap(),
            sel(at(0, 4), at(0, 0))
        );
        let page = Page::of(&[&[&["end"], &["next word"]]]);
        assert_eq!(
            next_word_end(&page, at(0, 2), false).unwrap(),
            sel(at(1, 0), at(1, 3))
        );
        assert_eq!(next_word_end(&page, at(1, 8), false), None);
    }

    #[test]
    fn j_and_k_go_by_drawn_line_across_roots_and_regions_to_the_letter_under_x() {
        // A paragraph wrapped on two lines, a short one, a long one in the
        // next region.
        let page = Page::of(&[&[&["abcdef ", "ghij"], &["ab"]], &[&["klmnopq"]]]);
        assert_eq!(vertical(&page, at(0, 4), 1, 40.0), Some(at(0, 10)));
        // The short line has no letter at x 40: the last one before it.
        assert_eq!(vertical(&page, at(0, 10), 1, 40.0), Some(at(1, 1)));
        assert_eq!(vertical(&page, at(1, 1), 1, 40.0), Some(at(2, 4)));
        assert_eq!(vertical(&page, at(2, 4), 1, 40.0), Some(at(2, 4)));
        assert_eq!(vertical(&page, at(0, 3), -1, 30.0), None);
        assert_eq!(vertical(&page, at(2, 0), -3, 0.0), Some(at(0, 0)));
    }

    #[test]
    fn the_line_nearest_a_height_is_found_among_the_roots_around_it() {
        // Tops: root 0 at 0 (lines 0, 20), root 1 at 40, root 2 at 60
        // (lines 60, 80, 100).
        let page = Page::of(&[&[&["ab", "cd"], &["ef"]], &[&["gh", "ij", "kl"]]]);
        assert_eq!(at_y(&page, 85.0, 0.0), Some(at(2, 2)));
        assert_eq!(at_y(&page, 45.0, 15.0), Some(at(1, 1)));
        assert_eq!(at_y(&page, -50.0, 0.0), Some(at(0, 0)));
        assert_eq!(at_y(&page, 1000.0, 0.0), Some(at(2, 4)));
        // Many roots: still the one at that height, not one of the first.
        let lines: Vec<String> = (0..12).map(|n| format!("r{n}")).collect();
        let roots: Vec<[&str; 1]> = lines.iter().map(|line| [line.as_str()]).collect();
        let roots: Vec<&[&str]> = roots.iter().map(|root| root.as_slice()).collect();
        let page = Page::of(&[roots.as_slice()]);
        assert_eq!(at_y(&page, 7.0 * 20.0 + 6.0, 0.0), Some(at(7, 0)));
        assert_eq!(at_y(&page, 11.0 * 20.0 + 15.0, 0.0), Some(at(11, 0)));
    }

    #[test]
    fn x_selects_the_line_of_text_up_to_a_hard_break_and_again_the_next() {
        // One paragraph: "first line\n" drawn on two lines, then "second".
        let page = Page::of(&[&[&["first ", "line\n", "second"]]]);
        let line = select_line(&page, Selection::point(at(0, 8)));
        assert_eq!(line, sel(at(0, 0), at(0, 10)));
        assert_eq!(select_line(&page, line), sel(at(0, 0), at(0, 16)));
        assert_eq!(line_end(&page, at(0, 2)), at(0, 9));
        assert_eq!(text_line(&page, at(0, 13)), (at(0, 11), at(0, 16)));
        let page = Page::of(&[&[&["  indented"]]]);
        assert_eq!(first_letter(&page, at(0, 6)), at(0, 2));
    }

    #[test]
    fn search_is_smart_case_and_wraps_around() {
        let page = Page::of(&[&[&["Foo foo"], &["xfoo"]]]);
        let found = find(&page, "foo");
        let anchors: Vec<At> = found.iter().map(|found| found.anchor).collect();
        assert_eq!(anchors, [at(0, 0), at(0, 4), at(1, 1)]);
        assert_eq!(found[2].head, at(1, 3));
        assert_eq!(find(&page, "Foo").len(), 1);
        assert_eq!(next_match(&found, Some(at(0, 4)), false), Some(found[2]));
        assert_eq!(next_match(&found, Some(at(1, 1)), false), Some(found[0]));
        assert_eq!(next_match(&found, Some(at(0, 0)), true), Some(found[2]));
        // Letters that change length in lower case.
        let page = Page::of(&[&[&["STRAßE straße"]]]);
        assert_eq!(find(&page, "straße").len(), 2);
    }

    #[test]
    fn search_finds_overlapping_matches_in_ascii_and_other_text_alike() {
        // An ASCII root is compared by bytes, one with `·` by letters.
        let page = Page::of(&[&[&["aAa"], &["·aaa"]]]);
        let found = find(&page, "aa");
        let anchors: Vec<At> = found.iter().map(|found| found.anchor).collect();
        assert_eq!(anchors, [at(0, 0), at(0, 1), at(1, 2), at(1, 3)]);
        assert_eq!(found[1].head, at(0, 2));
        assert_eq!(found[3].head, at(1, 4));
        assert_eq!(find(&page, "aA").len(), 1);
        assert_eq!(find(&page, "·a").len(), 1);
    }

    /// A list's count is the page's: overlapping, smart-case, and an ASCII
    /// query matches only ASCII letters, a match at the very end too.
    #[test]
    fn a_count_finds_what_the_page_finds() {
        let text = "Soak, soAK; soaksoak · sOaK";
        let page = Page::of(&[&[&[text]]]);
        assert_eq!(count(text, "soak", false), 5);
        assert_eq!(count(text, "soak", false), find(&page, "soak").len());
        assert_eq!(count(text, "Soak", true), 1);
        assert_eq!(count("aaaa", "aa", false), 3);
        // The Kelvin sign lowers to `k`, but is not an ASCII `k`.
        assert_eq!(count("s\u{212A} sk", "sk", false), 1);
        assert_eq!(count("·aé·", "aé", false), 1);
        assert_eq!(count("abc", "", false), 0);
    }

    #[test]
    fn quote_takes_the_whole_lines_touched_in_one_region_only() {
        let page = Page::of(&[&[&["one\n", "two\n", "three"], &["para"]], &[&["other"]]]);
        // A letter of `two`: its line alone.
        assert_eq!(
            quote(&page, Selection::point(at(0, 5))),
            Some(("> two\n".to_owned(), 1))
        );
        // From `two` into the next paragraph: a blank quoted line between.
        assert_eq!(
            quote(&page, sel(at(1, 1), at(0, 4))),
            Some(("> two\n> three\n> \n> para\n".to_owned(), 4))
        );
        assert_eq!(quote(&page, sel(at(1, 0), at(2, 0))), None);
    }

    #[test]
    fn copied_text_is_a_line_for_each_root_without_inline_boxes() {
        let page = Page::of(&[&[&["ab\u{FFFC}c"], &["de"]]]);
        assert_eq!(page.text(at(0, 1), at(1, 0)), "bc\nd");
    }
}
