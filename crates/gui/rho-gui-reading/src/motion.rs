//! Where each key moves the point and what it selects, over the text of
//! a [`Page`], as Helix moves over a buffer.

use crate::page::{At, Page};

/// The selection: from `anchor` through `head`, both letters included.
/// The point is `head`; a selection of one letter is the point alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Selection {
    pub anchor: At,
    pub head: At,
}

impl Selection {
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
}

fn class(page: &Page, at: At, big: bool) -> Class {
    let c = page.root(at).text[at.offset..]
        .chars()
        .next()
        .unwrap_or(' ');
    if c.is_whitespace() {
        Class::Space
    } else if big || c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punctuation
    }
}

/// Whether a word ends between `a` and the letter `b` next to it: a new
/// root starts a new line.
fn boundary(page: &Page, a: At, b: At, big: bool) -> bool {
    a.root != b.root || class(page, a, big) != class(page, b, big)
}

/// `w`: from the start of the next word through the space after it.
pub(crate) fn next_word_start(page: &Page, at: At, big: bool) -> Option<Selection> {
    let next = page.next(at)?;
    let start = if boundary(page, at, next, big) {
        next
    } else {
        at
    };
    let mut end = start;
    while let Some(next) = page
        .next(end)
        .filter(|&next| !boundary(page, end, next, big))
    {
        end = next;
    }
    if class(page, start, big) != Class::Space {
        while let Some(next) = page
            .next(end)
            .filter(|&next| next.root == end.root && class(page, next, big) == Class::Space)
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
pub(crate) fn next_word_end(page: &Page, at: At, big: bool) -> Option<Selection> {
    let next = page.next(at)?;
    let start = if boundary(page, at, next, big) {
        next
    } else {
        at
    };
    let mut end = start;
    while class(page, end, big) == Class::Space {
        end = page.next(end)?;
    }
    while let Some(next) = page
        .next(end)
        .filter(|&next| !boundary(page, end, next, big))
    {
        end = next;
    }
    Some(Selection {
        anchor: start,
        head: end,
    })
}

/// `b`: back to the start of the word, skipping the space after it.
pub(crate) fn previous_word_start(page: &Page, at: At, big: bool) -> Option<Selection> {
    let previous = page.previous(at)?;
    let start = if boundary(page, previous, at, big) {
        previous
    } else {
        at
    };
    let mut end = start;
    while class(page, end, big) == Class::Space {
        end = page.previous(end)?;
    }
    while let Some(previous) = page
        .previous(end)
        .filter(|&previous| !boundary(page, previous, end, big))
    {
        end = previous;
    }
    Some(Selection {
        anchor: start,
        head: end,
    })
}

/// The line of text `at` is on, as its first and last letters: a
/// paragraph, or the part of one between hard breaks. Its break is its
/// last letter.
pub(crate) fn text_line(page: &Page, at: At) -> (At, At) {
    let root = page.root(at);
    let text = &root.text;
    let start = text[..at.offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[at.offset..]
        .find('\n')
        .map_or(text.len(), |i| at.offset + i + 1);
    let first = At {
        root: at.root,
        offset: root.letter_at(start).unwrap_or(at.offset),
    };
    let (line, letter) = root.place(end.saturating_sub(1));
    let last = At {
        root: at.root,
        offset: root.lines[line].letters[letter].range.start,
    };
    (first.min(last), last)
}

/// `x`: the line of text the selection is on, or, when it already is
/// whole lines, those and the next.
pub(crate) fn select_line(page: &Page, selection: Selection) -> Selection {
    let (first, _) = text_line(page, selection.start());
    let (_, last) = text_line(page, selection.end());
    let whole = selection.start() == first && selection.end() == last;
    let last = match whole {
        true => match page.next(last) {
            Some(next) => text_line(page, next).1,
            None => last,
        },
        false => last,
    };
    Selection {
        anchor: first,
        head: last,
    }
}

/// `gs`: the first letter of the line of text that is not a space.
pub(crate) fn first_letter(page: &Page, at: At) -> At {
    let (mut first, last) = text_line(page, at);
    while first < last && class(page, first, false) == Class::Space {
        match page.next(first) {
            Some(next) => first = next,
            None => break,
        }
    }
    first
}

/// `gl`: the last letter of the line of text before its break.
pub(crate) fn line_end(page: &Page, at: At) -> At {
    let (first, last) = text_line(page, at);
    let is_break = page.root(last).text[last.offset..].starts_with('\n');
    match is_break && last > first {
        true => page.previous(last).unwrap_or(last),
        false => last,
    }
}

/// `j`, `k`: `by` drawn lines down (or up), at `x` on the line or the
/// letter nearest before it. `None` above the first line.
pub(crate) fn vertical(page: &Page, at: At, by: isize, x: f32) -> Option<At> {
    let here = (at.root, page.place(at).0);
    let lines: Vec<(usize, usize)> = page.lines().collect();
    let index = lines.iter().position(|&line| line == here)?;
    let to = index.checked_add_signed(by)?;
    let to = to.min(lines.len() - 1);
    Some(page.at_x(lines[to], x))
}

/// The line whose top is nearest `y` (viewport pixels), as its letter at
/// `x`.
pub(crate) fn at_y(page: &Page, y: f32, x: f32) -> Option<At> {
    let line = page.lines().min_by(|&a, &b| {
        let a = (page.line_box(a).0 - y).abs();
        let b = (page.line_box(b).0 - y).abs();
        a.total_cmp(&b)
    })?;
    Some(page.at_x(line, x))
}

/// Where `query` is in the page, smart-case: a query with a capital
/// letter matches case, one without does not. A match is within a root.
pub(crate) fn find(page: &Page, query: &str) -> Vec<Selection> {
    if query.is_empty() {
        return Vec::new();
    }
    let exact = query.chars().any(char::is_uppercase);
    let mut found = Vec::new();
    for (root, text) in page.roots.iter().enumerate() {
        for (start, _) in text.text.char_indices() {
            let Some(length) = matches(&text.text[start..], query, exact) else {
                continue;
            };
            let last = text.text[..start + length]
                .char_indices()
                .next_back()
                .map_or(start, |(i, _)| i);
            let (line, letter) = text.place(last);
            let head = At {
                root,
                offset: text.lines[line].letters[letter].range.start.max(start),
            };
            let (line, letter) = text.place(start);
            let anchor = At {
                root,
                offset: text.lines[line].letters[letter].range.start,
            };
            found.push(Selection { anchor, head });
        }
    }
    found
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
    fn a_click_lands_on_the_letter_under_it_in_the_region_clicked() {
        let mut page = Page::of(&[&[&["ab", "cd"]], &[&["efgh"]]]);
        // The second region's text starts 100 pixels in.
        page.roots[1].left = 100.0;
        assert_eq!(page.hit("r0", 15.0, 25.0), Some(at(0, 3)));
        // Below the region's last line, but in the region: that line, not
        // the next region's line under the click.
        assert_eq!(page.hit("r0", 5.0, 55.0), Some(at(0, 2)));
        assert_eq!(page.hit("r1", 115.0, 50.0), Some(at(1, 1)));
        assert_eq!(page.hit("r1", 50.0, 50.0), Some(at(1, 0)));
        assert_eq!(page.hit("r2", 0.0, 0.0), None);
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
