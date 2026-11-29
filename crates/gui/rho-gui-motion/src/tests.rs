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
