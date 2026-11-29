//! The motions over plain text, as the editor moves: one block, a
//! grapheme a letter, hard breaks in it. The reader's page runs them
//! over its own letters in its tests.

use super::*;

fn sel(anchor: usize, head: usize) -> Selection<usize> {
    Selection { anchor, head }
}

#[test]
fn letters_are_graphemes_and_a_letter_holds_each_of_its_bytes() {
    let text = "aéb";
    assert_eq!(text.next(0), Some(1));
    assert_eq!(text.next(1), Some(3));
    assert_eq!(text.next(3), None, "no letter after the last");
    assert_eq!(text.previous(3), Some(1));
    assert_eq!(text.previous(0), None);
    // The second byte of `é` is in its letter; past the end, the last.
    assert_eq!(text.letter(0, 2), 1);
    assert_eq!(text.letter(0, 9), 3);
    // An e with its accent apart is one letter of three bytes, as is a
    // flag of two characters.
    let text = "ae\u{301}\u{1F1EB}\u{1F1F7}b";
    assert_eq!(text.next(1), Some(4));
    assert_eq!(text.next(4), Some(12));
    assert_eq!(text.previous(12), Some(4));
    assert_eq!(text.letter(0, 3), 1, "the accent is in the e's letter");
    assert_eq!(text.letter(0, 9), 4, "inside the flag");
    assert_eq!(letter_end(text, 4), 12);
}

#[test]
fn w_stops_before_a_break_and_the_next_w_takes_the_word_after_it() {
    let text = "foo bar\nbaz";
    assert_eq!(next_word_start(text, 0, false), Some(sel(0, 3)));
    assert_eq!(next_word_start(text, 3, false), Some(sel(4, 6)));
    // From the last letter of a line: over the break to the next word.
    assert_eq!(next_word_start(text, 6, false), Some(sel(8, 10)));
    // Over a blank line too.
    let text = "a\n\n  b";
    assert_eq!(next_word_start(text, 0, false), Some(sel(3, 4)));
}

#[test]
fn e_takes_the_space_before_the_word_and_b_goes_back_over_a_break() {
    let text = "foo  bar\nqux";
    assert_eq!(next_word_end(text, 2, false), Some(sel(3, 7)));
    assert_eq!(next_word_end(text, 7, false), Some(sel(9, 11)));
    // `b` from the first letter of a line: the last word of the one
    // before, from its end back.
    assert_eq!(previous_word_start(text, 9, false), Some(sel(7, 5)));
    assert_eq!(previous_word_start(text, 0, false), None);
}

#[test]
fn f_and_t_find_across_breaks_and_t_skips_a_target_right_ahead() {
    let text = "a)\n)b";
    assert_eq!(find_letter(text, 0, Find::To, ')'), Some(sel(0, 1)));
    assert_eq!(find_letter(text, 0, Find::Till, ')'), Some(sel(0, 2)));
    assert_eq!(find_letter(text, 4, Find::BackTo, 'a'), Some(sel(4, 0)));
    assert_eq!(find_letter(text, 4, Find::BackTill, 'a'), Some(sel(4, 1)));
    assert_eq!(find_letter(text, 0, Find::To, 'z'), None);
}

#[test]
fn maw_takes_the_space_before_a_word_that_ends_its_line_not_the_break() {
    let text = "foo bar\nx";
    let word = Object::Word { big: false };
    assert_eq!(object(text, 5, word, false), Some(sel(4, 6)));
    assert_eq!(object(text, 5, word, true), Some(sel(3, 6)));
    assert_eq!(object(text, 1, word, true), Some(sel(0, 3)));
}

#[test]
fn mip_is_the_lines_up_to_a_blank_one_and_map_takes_the_blank_lines_after() {
    let text = "a\nb\n\n\nc\n";
    let paragraph = Object::Paragraph;
    assert_eq!(object(text, 2, paragraph, false), Some(sel(0, 3)));
    assert_eq!(object(text, 2, paragraph, true), Some(sel(0, 5)));
    assert_eq!(object(text, 6, paragraph, false), Some(sel(6, 7)));
    // On a blank line: the blank lines.
    assert_eq!(object(text, 4, paragraph, false), Some(sel(4, 5)));
}

#[test]
fn pairs_nest_across_lines_of_one_block() {
    let text = "f(a\n(b) c)";
    let parens = Object::Pair {
        open: '(',
        close: ')',
    };
    // On `b`: the inner pair; on `c`, the outer one, over the break.
    assert_eq!(object(text, 5, parens, false), Some(sel(5, 5)));
    assert_eq!(object(text, 8, parens, false), Some(sel(2, 8)));
    assert_eq!(object(text, 8, parens, true), Some(sel(1, 9)));
    assert_eq!(object(text, 0, parens, false), None);
}

#[test]
fn x_and_gl_read_lines_between_breaks() {
    let text = "one\ntwo\nthree";
    assert_eq!(text_line(text, 5), (4, 7));
    assert_eq!(select_line(text, Selection::point(5)), sel(4, 7));
    assert_eq!(select_line(text, sel(4, 7)), sel(4, 12));
    assert_eq!(line_end(text, 4), 6);
    assert_eq!(line_end(text, 9), 12);
    assert_eq!(first_letter("  a", 0), 2);
}

#[test]
fn braces_go_to_the_blank_line_after_or_before_a_paragraph() {
    // a b, two blank lines, c d, a blank line, e.
    let text = "a\nb\n\n\nc\nd\n\ne";
    assert_eq!(next_paragraph(text, 0), 4, "the first blank line after a b");
    assert_eq!(
        next_paragraph(text, 4),
        10,
        "from a blank line, over the blank lines and the next paragraph"
    );
    assert_eq!(next_paragraph(text, 10), 11, "none after: the last letter");
    assert_eq!(previous_paragraph(text, 11), 10);
    assert_eq!(
        previous_paragraph(text, 10),
        5,
        "the blank line right above c d, not the first of the two"
    );
    assert_eq!(previous_paragraph(text, 5), 0, "none before: the start");
    assert_eq!(next_paragraph("", 0), 0);
}

#[test]
fn mm_goes_from_the_first_bracket_on_the_line_to_its_pair() {
    //          0123456789012345
    let text = "f(a[b](c)) x\n)";
    assert_eq!(matching_bracket(text, 1), Some(9), "nested pairs skipped");
    assert_eq!(matching_bracket(text, 9), Some(1), "and back");
    assert_eq!(
        matching_bracket(text, 0),
        Some(9),
        "the first bracket after"
    );
    assert_eq!(matching_bracket(text, 5), Some(3));
    assert_eq!(matching_bracket(text, 10), None, "none left on the line");
    assert_eq!(matching_bracket("(a", 0), None, "an open bracket alone");
}

#[test]
fn surround_keys_name_a_pair_by_either_letter_or_pair_with_themselves() {
    assert_eq!(surround_pair('('), ('(', ')'));
    assert_eq!(surround_pair(')'), ('(', ')'));
    assert_eq!(surround_pair('|'), ('|', '|'));
    assert_eq!(surround_pair('b'), ('b', 'b'), "no vim aliases");
    //          01234567890123
    let text = "x [a (b) 'c'] y";
    assert_eq!(surrounding(text, 6, '('), Some((5..6, 7..8)));
    assert_eq!(
        surrounding(text, 6, '['),
        Some((2..3, 12..13)),
        "the outer pair"
    );
    assert_eq!(surrounding(text, 6, 'm'), Some((5..6, 7..8)), "the nearest");
    assert_eq!(
        surrounding(text, 10, 'm'),
        Some((9..10, 11..12)),
        "quotes too"
    );
    assert_eq!(surrounding(text, 0, '('), None);
    assert_eq!(surrounding("é*x*", 3, '*'), Some((2..3, 4..5)));
}

/// The text `object` selects around byte `at`.
fn took<'a>(text: &'a str, at: usize, key: &str, around: bool) -> Option<&'a str> {
    let selection = object(text, at, Object::of(key).expect("an object"), around)?;
    Some(&text[selection.start()..letter_end(text, selection.end())])
}

#[test]
fn q_is_the_nearest_quotes_around_or_else_the_next_on_the_line() {
    let text = "say \"it is `x` here\" then 'b'\n'c'";
    let at = |s: &str| text.find(s).unwrap();
    assert_eq!(
        took(text, at("x"), "q", false),
        Some("x"),
        "backticks inside doubles"
    );
    assert_eq!(took(text, at("is"), "q", true), Some("\"it is `x` here\""));
    assert_eq!(
        took(text, 0, "q", false),
        Some("it is `x` here"),
        "the next on the line"
    );
    assert_eq!(took(text, at("b"), "q", false), Some("b"));
    assert_eq!(
        took(text, at("then"), "q", false),
        Some("b"),
        "the next after"
    );
    assert_eq!(took("a 'b\n'c'", 0, "q", false), None, "not past the line");
}

#[test]
fn i_takes_the_lines_indented_as_far_and_a_and_capital_i_the_edges() {
    let text = "fn x {\n    a\n\n        b\n    c\n}\nz";
    let at = text.find('b').unwrap();
    assert_eq!(took(text, at, "i", false), Some("        b"), "only as far");
    let at = text.find('a').unwrap();
    assert_eq!(
        took(text, at, "i", false),
        Some("    a\n\n        b\n    c")
    );
    assert_eq!(
        took(text, at, "I", false),
        Some("    a\n\n        b\n    c")
    );
    assert_eq!(
        took(text, at, "i", true),
        Some("fn x {\n    a\n\n        b\n    c")
    );
    assert_eq!(
        took(text, at, "I", true),
        Some("fn x {\n    a\n\n        b\n    c\n}")
    );
}

#[test]
fn e_is_all_the_text() {
    assert_eq!(took("ab\ncd", 4, "e", false), Some("ab\ncd"));
    assert_eq!(took("ab\ncd", 0, "e", true), Some("ab\ncd"));
}

#[test]
fn s_is_the_sentence_up_to_its_stop_and_a_takes_the_spaces_after() {
    let text = "One two. Three (four.) Five?";
    let at = text.find("two").unwrap();
    assert_eq!(took(text, at, "s", false), Some("One two."));
    assert_eq!(took(text, at, "s", true), Some("One two. "));
    let at = text.find("four").unwrap();
    assert_eq!(
        took(text, at, "s", false),
        Some("Three (four.)"),
        "with its bracket"
    );
    let at = text.find("Five").unwrap();
    assert_eq!(took(text, at, "s", false), Some("Five?"));
    assert_eq!(
        took(text, at, "s", true),
        Some(" Five?"),
        "the spaces before at the end"
    );
    // A stop without a space after ends nothing; a blank line does.
    assert_eq!(took("a.b c", 0, "s", false), Some("a.b c"));
    assert_eq!(took("a b\n\nc", 0, "s", false), Some("a b"));
}

#[test]
fn a_is_the_argument_between_commas_and_around_takes_one_comma() {
    let text = "f(one, g(2, 3), \"x,y\")";
    let at = text.find("one").unwrap();
    assert_eq!(took(text, at, "a", false), Some("one"));
    assert_eq!(
        took(text, at, "a", true),
        Some("one, "),
        "the first: the comma after"
    );
    let at = text.find('g').unwrap();
    assert_eq!(
        took(text, at, "a", false),
        Some("g(2, 3)"),
        "commas in brackets"
    );
    assert_eq!(
        took(text, at, "a", true),
        Some(", g(2, 3)"),
        "the comma before"
    );
    let at = text.find('3').unwrap();
    assert_eq!(
        took(text, at, "a", false),
        Some("3"),
        "the nearest brackets"
    );
    let at = text.find('y').unwrap();
    assert_eq!(
        took(text, at, "a", false),
        Some("\"x,y\""),
        "commas in quotes"
    );
    assert_eq!(took("f()", 1, "a", false), None, "no argument");
    assert_eq!(took("a, b", 0, "a", false), None, "no brackets");
}

#[test]
fn brackets_go_to_the_next_object_or_the_one_before_around() {
    let next = |text: &str, from: (usize, usize), key: &str, forward: bool| {
        let from = sel(from.0, from.1);
        next_object(text, from, Object::of(key).expect("an object"), forward)
            .map(|s| (s.anchor, s.head))
    };
    let text = "a (b) c [d] (e)";
    assert_eq!(next(text, (0, 0), "(", true), Some((2, 4)));
    assert_eq!(
        next(text, (3, 3), "(", true),
        Some((12, 14)),
        "not the one it is in"
    );
    assert_eq!(
        next(text, (6, 6), "(", false),
        Some((4, 2)),
        "backward, head first"
    );
    assert_eq!(
        next(text, (6, 6), "m", true),
        Some((8, 10)),
        "the nearest of any kind"
    );
    assert_eq!(next(text, (13, 13), "m", false), Some((10, 8)));
    assert_eq!(next(text, (13, 13), "(", true), None);
    assert_eq!(next("x \"a\" \"b\"", (3, 3), "\"", true), Some((6, 8)));
    let text = "foo bar  baz";
    assert_eq!(
        next(text, (0, 2), "w", true),
        Some((4, 8)),
        "with its spaces"
    );
    assert_eq!(next(text, (9, 11), "w", false), Some((8, 4)));
    let text = "a\nb\n\nc\n\nd";
    assert_eq!(next(text, (0, 0), "p", true), Some((5, 7)));
    assert_eq!(next(text, (8, 8), "p", false), Some((7, 5)));
    assert_eq!(next(text, (8, 8), "p", true), None);
    let text = "One. Two. Three.";
    assert_eq!(next(text, (0, 0), "s", true), Some((5, 9)));
    assert_eq!(next(text, (10, 10), "s", false), Some((9, 5)));
    assert_eq!(next(text, (0, 0), "q", true), None, "no next for q");
}

#[test]
fn sentences_start_after_an_end_mark_and_a_space_or_an_empty_line() {
    let text = "One two. (Three?) Four\n\nFive";
    // From inside the first: after `. `.
    assert_eq!(next_sentence(text, 2), 9);
    // A closing bracket after the mark belongs to the sentence.
    assert_eq!(next_sentence(text, 9), 18);
    // An empty line ends one, and the next starts at its first letter.
    assert_eq!(next_sentence(text, 18), 23);
    assert_eq!(next_sentence(text, 23), 24);
    // A mark not followed by a space ends nothing: `3.5`.
    assert_eq!(next_sentence("a 3.5 b. c", 0), 9);
    // Back: from inside one to its start, from its start to the one before.
    assert_eq!(previous_sentence(text, 20), 18);
    assert_eq!(previous_sentence(text, 18), 9);
    assert_eq!(previous_sentence(text, 9), 0);
    assert_eq!(previous_sentence(text, 24), 23);
}

#[test]
fn g_big_e_goes_back_to_the_last_letter_of_the_word_before() {
    let text = "foo-bar baz\n\nqux";
    // From inside `baz`: the `r` of `foo-bar`, one WORD with its dash.
    assert_eq!(previous_word_end(text, 9, true), 6);
    // `ge` stops at the punctuation, a word of its own.
    assert_eq!(previous_word_end(text, 5, false), 3);
    // An empty line is a word: from `qux`, onto it.
    assert_eq!(previous_word_end(text, 14, true), 12);
    // At the first word, the text's start.
    assert_eq!(previous_word_end(text, 1, true), 0);
}

#[test]
fn line_starts_column_last_letter_and_percent_go_by_lines() {
    let text = "  ab\ncd  \n   \nef";
    // `+` and `-`: the first letter that is not a space, clamped.
    assert_eq!(line_start(text, 0, 1), 5);
    assert_eq!(line_start(text, 6, -1), 2);
    assert_eq!(line_start(text, 0, 9), 14);
    assert_eq!(line_start(text, 6, -9), 2);
    // `|`: counted from 1, the line's last letter past its end.
    assert_eq!(column(text, 1, 3), 2);
    assert_eq!(column(text, 1, 9), 3);
    // `g_`: the last letter that is not a space; a blank line's start.
    assert_eq!(last_letter(text, 5, 1), 6);
    assert_eq!(last_letter(text, 0, 2), 6, "a count goes lines down");
    assert_eq!(last_letter(text, 11, 1), 10);
    // `%` with a count: of 4 lines, 50 is the 2nd, 51 the 3rd; the
    // column stays where it fits.
    assert_eq!(percent(text, 1, 50), 6);
    assert_eq!(percent(text, 1, 51), 11);
    assert_eq!(percent(text, 3, 100), 15);
}

#[test]
fn indent_lines_measure_against_the_first_line_and_skip_blank_ones() {
    use crate::{Indent, indent_line};
    let text = "a\n  b\n    c\n\n  d\n\te\nf";
    let b = 4;
    // From `b` (2 spaces): more is `c`, the same is `d` past a blank line.
    assert_eq!(indent_line(text, b, 1, true, Indent::Greater), 10);
    assert_eq!(indent_line(text, b, 1, true, Indent::Same), 15);
    // Less: `\te` has fewer spaces though a tab more.
    assert_eq!(indent_line(text, b, 1, true, Indent::Lesser), 18);
    assert_eq!(indent_line(text, b, 1, false, Indent::Lesser), 0);
    // Twice counts against `b`'s indent, not the line reached.
    assert_eq!(indent_line(text, b, 2, true, Indent::Lesser), 20);
    // A tab more is more, though the spaces are fewer, as Zed's counts go.
    assert_eq!(indent_line(text, 10, 1, true, Indent::Greater), 18);
    // None further: it stays; a blank line stays too.
    assert_eq!(indent_line(text, 20, 1, true, Indent::Greater), 20);
    assert_eq!(indent_line(text, 12, 1, true, Indent::Same), 12);
}
