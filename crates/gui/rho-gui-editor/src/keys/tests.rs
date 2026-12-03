//! The keys as Helix has them, each checked on an editor: what the text
//! is after them and what they select, anchor then head, both letters
//! taken.

use blitz_traits::events::ClipboardImage;
use kurbo::Size;

use super::*;
use crate::Options;
use crate::registers::Registers;

struct Nor {
    core: Core,
    extending: bool,
}

fn nor(text: &str) -> Nor {
    nor_of(text, Height::Content)
}

fn nor_of(text: &str, height: Height) -> Nor {
    let (changes, _) = futures::channel::mpsc::unbounded();
    let shell = std::sync::Arc::new(Clipboard::default());
    let mut core = Core::new(
        &Options::new(text, height),
        Some(shell),
        None,
        Registers::default(),
        rho_gui_frame::NextKey::default(),
        changes,
    );
    core.editor.set_size(Size::new(400.0, 400.0));
    core.select_letters(0, 0);
    Nor {
        core,
        extending: false,
    }
}

impl Core {
    /// The primary selection, as Helix holds it.
    fn selection(&self, text: &str) -> Selection<usize> {
        let Selections { all, primary } = self.selections(text);
        all[primary]
    }

    fn select_letters(&mut self, anchor: usize, head: usize) {
        let text = self.editor.text();
        self.set_selection(&text, Selection { anchor, head });
    }
}

impl Nor {
    /// Selects from `anchor` through `head`.
    fn at(mut self, anchor: usize, head: usize) -> Self {
        self.core.select_letters(anchor, head);
        self
    }

    /// Presses each key of `keys`: a letter, or `<esc>`, `<ret>`, `<bs>`,
    /// `<ins>`,
    /// `<A-x>` (alt) and `<C-x>` (ctrl). Returns the last answer.
    fn press(&mut self, keys: &str) -> NormalKey {
        let mut answer = NormalKey::Passed;
        let mut rest = keys;
        while let Some(c) = rest.chars().next() {
            let (key, mods, len) = match c {
                '<' if rest.len() > 1 => {
                    let close = rest.find('>').expect("a closed key");
                    let name = &rest[1..close];
                    let (key, mods) = match name {
                        "esc" => (Key::Named(NamedKey::Escape), Modifiers::empty()),
                        "ret" => (Key::Named(NamedKey::Enter), Modifiers::empty()),
                        "bs" => (Key::Named(NamedKey::Backspace), Modifiers::empty()),
                        "ins" => (Key::Named(NamedKey::Insert), Modifiers::empty()),
                        _ => {
                            let (mods, letter) = name.split_at(2);
                            let mods = match mods {
                                "A-" => Modifiers::ALT,
                                "C-" => Modifiers::CONTROL,
                                _ => panic!("no key {name}"),
                            };
                            (Key::Character(letter.into()), mods)
                        }
                    };
                    (key, mods, close + 1)
                }
                c => {
                    let mods = match c.is_uppercase() {
                        true => Modifiers::SHIFT,
                        false => Modifiers::empty(),
                    };
                    (Key::Character(c.into()), mods, c.len_utf8())
                }
            };
            answer = self.core.normal_key(&key, mods, &mut self.extending).0;
            rest = &rest[len..];
        }
        answer
    }

    fn text(&self) -> String {
        self.core.editor.text()
    }

    /// Selects each `(anchor, head)`, the one at `primary` primary.
    fn many(mut self, all: &[(usize, usize)], primary: usize) -> Self {
        let text = self.text();
        let all: Vec<_> = all
            .iter()
            .map(|&(anchor, head)| Selection { anchor, head })
            .collect();
        self.core.set_selections(&text, &all, primary);
        self
    }

    /// Every selection as `(anchor, head)`, and which is primary.
    fn all_selected(&self) -> (Vec<(usize, usize)>, usize) {
        let Selections { all, primary } = self.core.selections(&self.text());
        (all.iter().map(|s| (s.anchor, s.head)).collect(), primary)
    }

    /// The selection as `(anchor, head)`.
    fn selected(&self) -> (usize, usize) {
        let s = self.core.selection(&self.text());
        (s.anchor, s.head)
    }
}

#[test]
fn a_word_motion_selects_the_word_it_goes_over() {
    let mut nor = nor("foo bar baz");
    nor.press("w");
    assert_eq!(nor.selected(), (0, 3), "foo and the space after it");
    let mut nor = self::nor("foo bar baz");
    nor.press("2w");
    assert_eq!(nor.selected(), (4, 7), "the second word alone");
    let mut nor = self::nor("foo bar baz");
    nor.press("e");
    assert_eq!(nor.selected(), (0, 2));
    let mut nor = self::nor("foo bar baz").at(6, 6);
    nor.press("b");
    assert_eq!(nor.selected(), (6, 4), "back over bar, head first");
    let mut nor = self::nor("a.b c").at(0, 0);
    nor.press("W");
    assert_eq!(nor.selected(), (0, 3), "a long word takes the dot");
}

#[test]
fn v_keeps_the_anchor_while_motions_move_the_head_until_escape() {
    let mut nor = nor("foo bar baz");
    nor.press("vww");
    assert_eq!(nor.selected(), (0, 7));
    assert!(nor.extending);
    assert_eq!(nor.press("<esc>"), NormalKey::Handled);
    assert!(!nor.extending);
    assert_eq!(nor.selected(), (0, 7), "escape keeps what is selected");
    // Without `v`, escape is the screen's.
    assert_eq!(nor.press("<esc>"), NormalKey::Passed);

    let mut nor = self::nor("abc\ndef").at(1, 1);
    nor.press("vj");
    assert_eq!(nor.selected(), (1, 5), "down a line, the anchor left");
    nor.press("v");
    assert!(!nor.extending, "v again ends it");
}

#[test]
fn an_edit_ends_v() {
    let mut nor = nor("foo bar");
    nor.press("vlld");
    assert_eq!(nor.text(), " bar");
    assert!(!nor.extending);
}

#[test]
fn shift_v_selects_and_extends_whole_lines() {
    // Line 1: "aaa\n" (0..4), line 2: "bbb\n" (4..8), line 3: "ccc" (8..11).
    let mut nor = self::nor("aaa\nbbb\nccc").at(5, 5);
    nor.press("V");
    assert!(nor.extending);
    assert_eq!(nor.selected(), (4, 7), "selects whole line 2");
    nor.press("j");
    assert_eq!(nor.selected(), (4, 10), "extends down through line 3");
    nor.press("k");
    assert_eq!(nor.selected(), (4, 7), "shrinks back to line 2");
    nor.press("k");
    assert_eq!(
        nor.selected(),
        (7, 0),
        "crosses anchor upward: lines 1 and 2"
    );
    nor.press("j");
    assert_eq!(nor.selected(), (4, 7), "back down to line 2");
    nor.press("V");
    assert!(!nor.extending, "V again leaves visual-line mode");

    // Deleting a V selection removes those whole lines cleanly and ends SEL.
    let mut nor = self::nor("aaa\nbbb\nccc\n").at(5, 5);
    nor.press("Vjd");
    assert_eq!(nor.text(), "aaa\n");
    assert!(!nor.extending);

    // Switching from V to v drops linewise snapping while staying in SEL.
    let mut nor = self::nor("aaa\nbbb\nccc").at(1, 1);
    nor.press("Vvl");
    assert!(nor.extending);
    assert_eq!(nor.selected(), (0, 4), "charwise extend past newline");
}

#[test]
fn f_t_and_their_backward_keys_find_a_letter_a_count_of_times() {
    let mut nor = nor("a,b,c,d");
    nor.press("f,");
    assert_eq!(nor.selected(), (0, 1));
    let mut nor = self::nor("a,b,c,d");
    nor.press("2f,");
    assert_eq!(nor.selected(), (0, 3), "from where the first started");
    let mut nor = self::nor("a,b,c,d");
    nor.press("t,");
    assert_eq!(nor.selected(), (0, 2), "next to it, t goes on to the next");
    let mut nor = self::nor("a,b,c,d").at(6, 6);
    nor.press("F,");
    assert_eq!(nor.selected(), (6, 5));
    let mut nor = self::nor("a,b,c,d").at(6, 6);
    nor.press("T,");
    assert_eq!(nor.selected(), (6, 4));
    // A letter not there selects nothing new, and the key is spent.
    let mut nor = self::nor("a,b").at(1, 1);
    nor.press("fz");
    assert_eq!(nor.selected(), (1, 1));
    assert_eq!(nor.text(), "a,b", "z did not write");
}

#[test]
fn mi_and_ma_select_inside_and_around_an_object() {
    let text = "say (hi there) ok";
    let mut nor = nor(text).at(5, 5);
    nor.press("mi(");
    assert_eq!(nor.selected(), (5, 12));
    let mut nor = self::nor(text).at(9, 9);
    nor.press("ma)");
    assert_eq!(nor.selected(), (4, 13));
    let mut nor = self::nor(text).at(9, 9);
    nor.press("miw");
    assert_eq!(nor.selected(), (8, 12));
    let mut nor = self::nor(text).at(9, 9);
    nor.press("mim");
    assert_eq!(nor.selected(), (5, 12), "the nearest pair");
}

#[test]
fn a_count_repeats_and_zero_alone_is_the_line_start() {
    let mut nor = nor("abcdef\nxy");
    nor.press("3l");
    assert_eq!(nor.selected(), (3, 3));
    nor.press("0");
    assert_eq!(nor.selected(), (0, 0));
    nor.press("10l");
    assert_eq!(nor.selected(), (8, 8), "ten letters on, at most the last");
    nor.press("3h");
    assert_eq!(nor.selected(), (5, 5), "back across the break");
}

/// `gg`, `5gg` and `ge` keep the column, as Zed's `StartOfDocument` and
/// `EndOfDocument` did in rho-gui: counted in bytes, held to a letter
/// and to the line's last, not the first letter `G` goes to.
#[test]
fn gg_and_ge_go_to_a_line_at_the_same_column() {
    let mut nor = nor("  abcdef\nxy\n\nlonger line\né").at(17, 17);
    nor.press("gg");
    assert_eq!(nor.selected(), (4, 4), "column 4 of the first line");
    nor.press("4gg");
    assert_eq!(nor.selected(), (17, 17), "line 4, at column 4 again");
    nor.press("2gg");
    assert_eq!(nor.selected(), (10, 10), "held to y, xy's last letter");
    nor.press("3gg");
    assert_eq!(nor.selected(), (12, 12), "the empty line's break");
    nor.press("4ggge");
    assert_eq!(nor.selected(), (25, 25), "the last line, held to é");
    nor.press("2ge");
    assert_eq!(nor.selected(), (9, 9), "ge with a count is that line");
    let mut nor = self::nor("  ab\ncd").at(5, 5);
    nor.press("gg");
    assert_eq!(nor.selected(), (0, 0), "column 0, not the first letter");
    // Past the last line, the last; a column inside a letter is that
    // letter.
    let mut nor = self::nor("abcd\nhéllo").at(2, 2);
    nor.press("9gg");
    assert_eq!(nor.selected(), (6, 6), "byte 2 of héllo is inside é");
}

#[test]
fn x_takes_the_line_then_the_next() {
    let mut nor = nor("a\nb\nc").at(2, 2);
    nor.press("x");
    assert_eq!(nor.selected(), (2, 3));
    nor.press("x");
    assert_eq!(nor.selected(), (2, 4));
    let mut nor = self::nor("a\nb\nc");
    nor.press("2x");
    assert_eq!(nor.selected(), (0, 3));
}

#[test]
fn g_keys_go_along_the_line_and_to_its_ends() {
    let mut nor = nor("  ab\ncd").at(3, 3);
    nor.press("gs");
    assert_eq!(nor.selected(), (2, 2));
    nor.press("gl");
    assert_eq!(nor.selected(), (3, 3));
    nor.press("gh");
    assert_eq!(nor.selected(), (0, 0));
    nor.press("lge");
    assert_eq!(nor.selected(), (6, 6), "the last line, at the column");
    nor.press("gg");
    assert_eq!(nor.selected(), (1, 1), "the first line, at the column");
    let mut nor = self::nor(" ab\n  cd\n");
    nor.press("G");
    assert_eq!(
        nor.selected(),
        (6, 6),
        "the last line's first letter; a last break starts no line"
    );
    nor.press("1G");
    assert_eq!(nor.selected(), (1, 1));
    nor.press("2G");
    assert_eq!(nor.selected(), (6, 6));
    nor.press("9G");
    assert_eq!(nor.selected(), (6, 6), "past the last, the last");
    let mut nor = self::nor("  ab").at(3, 3);
    nor.press("^");
    assert_eq!(nor.selected(), (2, 2), "as gs");
}

/// `ctrl-<letter>` typed while writing.
fn ctrl(nor: &mut Nor, letter: &str) {
    nor.core
        .write_key(&Key::Character(letter.into()), Modifiers::CONTROL);
}

#[test]
fn writing_ctrl_w_deletes_the_word_before_the_caret_and_ctrl_u_the_line() {
    let mut nor = nor("one\ntwo three four").at(18, 18);
    ctrl(&mut nor, "w");
    assert_eq!(nor.text(), "one\ntwo three ");
    ctrl(&mut nor, "u");
    assert_eq!(
        nor.text(),
        "one\n",
        "the line before the caret, not the one above"
    );
}

#[test]
fn ctrl_r_redoes_as_shift_u_does() {
    let mut nor = nor("abc").at(0, 0);
    nor.press("d");
    assert_eq!(nor.text(), "bc");
    nor.press("u");
    assert_eq!(nor.text(), "abc");
    nor.press("<C-r>");
    assert_eq!(nor.text(), "bc");
}

#[test]
fn shift_i_writes_before_the_line_s_first_letter() {
    let mut nor = nor("x\n  ab cd").at(7, 7);
    assert_eq!(nor.press("I"), NormalKey::Insert);
    assert_eq!(nor.core.editor.caret(), 4);
}

#[test]
fn r_writes_one_letter_over_each_selected_and_keeps_the_selection() {
    let mut nor = nor("abc\nd").at(1, 4);
    nor.press("rx");
    assert_eq!(nor.text(), "axx\nx", "the break stays");
    assert_eq!(nor.selected(), (1, 4));
    let mut nor = self::nor("éa").at(2, 0);
    nor.press("ry");
    assert_eq!(nor.text(), "yy");
    assert_eq!(
        nor.selected(),
        (1, 0),
        "backward still, over the new letters"
    );
    let mut nor = self::nor("ab").at(1, 1);
    nor.press("r<ret>");
    assert_eq!(nor.text(), "a\n");
}

#[test]
fn tilde_switches_case_and_keeps_the_selection() {
    let mut nor = nor("aB cß").at(0, 3);
    nor.press("~");
    assert_eq!(nor.text(), "Ab Cß");
    assert_eq!(nor.selected(), (0, 3));
}

#[test]
fn j_joins_the_selected_lines_or_the_next() {
    let mut nor = nor("one\n   two\nthree");
    nor.press("J");
    assert_eq!(nor.text(), "one two\nthree", "the indent goes");
    let mut nor = self::nor("one\n\ntwo");
    nor.press("J");
    assert_eq!(nor.text(), "one\ntwo", "a blank line joins with no space");
    let mut nor = self::nor("a\nb\nc\nd").at(0, 4);
    nor.press("J");
    assert_eq!(
        nor.text(),
        "a b c\nd",
        "the selection's lines, not the next"
    );
    let mut nor = self::nor("last");
    nor.press("J");
    assert_eq!(nor.text(), "last");
}

#[test]
fn indent_and_outdent_the_line() {
    let mut nor = nor("a\nb");
    nor.press(">");
    let indented = nor.text();
    assert!(
        indented.starts_with([' ', '\t']) && indented.ends_with("a\nb"),
        "{indented:?}"
    );
    nor.press("<");
    assert_eq!(nor.text(), "a\nb");
}

#[test]
fn semicolon_collapses_to_the_head_and_alt_semicolon_flips() {
    let mut nor = nor("abcdef").at(1, 4);
    nor.press("<A-;>");
    assert_eq!(nor.selected(), (4, 1));
    nor.press(";");
    assert_eq!(nor.selected(), (1, 1));
}

#[test]
fn i_writes_before_the_selection_and_a_after_it() {
    let mut nor = nor("abcdef").at(4, 2);
    assert_eq!(nor.press("i"), NormalKey::Insert);
    assert_eq!(nor.core.editor.caret(), 2);
    let mut nor = self::nor("abcdef").at(4, 2);
    assert_eq!(nor.press("a"), NormalKey::Insert);
    assert_eq!(nor.core.editor.caret(), 5);
}

#[test]
fn ctrl_d_and_u_go_half_the_editor_down_and_up_where_it_scrolls() {
    let text = (1..=9)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let mut nor = nor_of(&text, Height::Fill);
    let line = nor.core.editor.line_height(&mut nor.core.cx);
    nor.core.size = Size::new(400.0, line * 6.0);
    nor.core.editor.set_size(nor.core.size);
    assert_eq!(nor.press("<C-d>"), NormalKey::Handled);
    assert_eq!(nor.selected(), (6, 6), "three rows down");
    nor.press("<C-u>");
    assert_eq!(nor.selected(), (0, 0));
    // An editor as tall as its text leaves them to the screen.
    let mut nor = self::nor(&text);
    assert_eq!(nor.press("<C-d>"), NormalKey::Passed);
}

#[test]
fn braces_go_a_count_of_paragraphs_to_the_blank_line_between() {
    // Blank lines at 4 and 9.
    let text = "a\nb\n\nc\nd\n\ne";
    let mut nor = nor(text);
    nor.press("}");
    assert_eq!(nor.selected(), (4, 4));
    let mut nor = self::nor(text);
    nor.press("2}");
    assert_eq!(nor.selected(), (9, 9));
    nor.press("}");
    assert_eq!(
        nor.selected(),
        (10, 10),
        "no blank line after: the last letter"
    );
    nor.press("{");
    assert_eq!(nor.selected(), (9, 9));
    nor.press("2{");
    assert_eq!(nor.selected(), (0, 0), "no blank line before: the start");
}

/// An editor that scrolls, six rows tall, over `lines` lines of `x`:
/// line `n` starts at `2 * n`.
fn six_rows(lines: usize) -> (Nor, f64) {
    let text = vec!["x"; lines].join("\n");
    let mut nor = nor_of(&text, Height::Fill);
    let line = nor.core.editor.line_height(&mut nor.core.cx);
    nor.core.size = Size::new(400.0, line * 6.0);
    nor.core.editor.set_size(nor.core.size);
    (nor, line)
}

#[test]
fn ctrl_f_and_b_go_a_page_less_two_rows() {
    let (mut nor, _) = six_rows(20);
    assert_eq!(nor.press("<C-f>"), NormalKey::Handled);
    assert_eq!(nor.selected(), (8, 8), "four rows down");
    nor.press("<C-f>");
    assert_eq!(nor.selected(), (16, 16));
    nor.press("<C-b>");
    assert_eq!(nor.selected(), (8, 8));
    let mut nor = self::nor("x\nx");
    assert_eq!(nor.press("<C-f>"), NormalKey::Passed);
}

#[test]
fn z_t_b_and_z_put_the_caret_line_at_the_top_bottom_and_middle() {
    let (mut nor, line) = six_rows(30);
    nor.press("20G");
    nor.press("zt");
    assert_eq!(nor.core.editor.scroll_offset().y, 19.0 * line);
    nor.press("zb");
    assert_eq!(nor.core.editor.scroll_offset().y, 14.0 * line);
    nor.press("zz");
    assert_eq!(nor.core.editor.scroll_offset().y, 16.5 * line);
    assert_eq!(nor.selected(), (38, 38), "the caret stays");
    nor.press("zt");
    nor.press("zc");
    assert_eq!(nor.core.editor.scroll_offset().y, 16.5 * line, "Helix's zc");
    let mut nor = self::nor("x\nx");
    assert_eq!(nor.press("z"), NormalKey::Passed);
}

#[test]
fn ctrl_e_and_y_scroll_a_row_and_take_the_caret_along_at_the_edge() {
    let (mut nor, line) = six_rows(30);
    assert_eq!(nor.press("<C-e>"), NormalKey::Handled);
    assert_eq!(nor.core.editor.scroll_offset().y, line);
    assert_eq!(nor.selected(), (2, 2), "line 0 left the view");
    nor.press("<C-e>");
    nor.press("<C-y>");
    assert_eq!(nor.core.editor.scroll_offset().y, line);
    assert_eq!(nor.selected(), (4, 4), "still in view, it stays");
    nor.press("8G");
    nor.press("zb");
    nor.press("<C-y>");
    assert_eq!(nor.selected(), (12, 12), "line 7 left the bottom");
}

#[test]
fn read_only_text_moves_and_copies_but_takes_no_edit() {
    let (changes, _) = futures::channel::mpsc::unbounded();
    let core = Core::new(
        &Options::new("ab\ncd", Height::Content).read_only(),
        None,
        None,
        Registers::default(),
        rho_gui_frame::NextKey::default(),
        changes,
    );
    let mut nor = Nor {
        core,
        extending: false,
    };
    for key in ["d", "c", "p", "u", "U", "o", "O", "r", "~", "J", ">", "<"] {
        assert_eq!(nor.press(key), NormalKey::Passed, "{key}");
    }
    assert_eq!(nor.text(), "ab\ncd");
    // Writing starts elsewhere, with the selection left as it is.
    for key in ["i", "a", "I", "A"] {
        assert_eq!(nor.press(key), NormalKey::Insert, "{key}");
    }
    assert_eq!(nor.press("y"), NormalKey::Handled);
    assert_eq!(nor.press("w"), NormalKey::Handled);
}

#[test]
fn the_window_keys_are_not_the_editors() {
    let mut nor = nor("ab");
    for key in [" ", ":", "q", "/", "n", "<C-j>"] {
        assert_eq!(nor.press(key), NormalKey::Passed, "{key}");
    }
    // A key that waits holds the next one, so `g` then space is spent.
    assert_eq!(nor.press("g "), NormalKey::Handled);
    assert_eq!(nor.press(" "), NormalKey::Passed);
}

#[test]
fn h_l_and_r_go_by_grapheme() {
    // An e and its accent, then x.
    let mut nor = nor("e\u{301}x");
    nor.press("l");
    assert_eq!(nor.selected(), (3, 3), "over the accent too");
    nor.press("h");
    assert_eq!(nor.selected(), (0, 0));
    nor.press("ry");
    assert_eq!(nor.text(), "yx", "one letter for the two characters");
}

#[test]
fn backtick_lowers_and_alt_backtick_raises() {
    let mut nor = nor("aB c").at(0, 1);
    nor.press("`");
    assert_eq!(nor.text(), "ab c");
    nor.press("<A-`>");
    assert_eq!(nor.text(), "AB c");
    assert_eq!(nor.selected(), (0, 1));
}

#[test]
fn ctrl_a_and_ctrl_x_count_the_number_at_or_after_the_point() {
    let cases = [
        ("x 9 y", 0, "<C-a>", "x 10 y", 3),
        ("7", 0, "3<C-a>", "10", 1),
        ("0", 0, "<C-x>", "-1", 1),
        ("-1", 0, "2<C-a>", "1", 0),
        ("007", 0, "<C-a>", "008", 2),
        ("0x0f", 0, "<C-a>", "0x10", 3),
        ("0xFF", 0, "<C-a>", "0x100", 4),
        ("0b11", 0, "<C-a>", "0b100", 4),
        // A dot parts numbers, as in a version.
        ("0.81.46", 3, "<C-a>", "0.82.46", 3),
        ("1.2", 1, "<C-a>", "1.3", 2),
        // A dash before a number is its sign, as in vim.
        ("2025-05-10", 5, "<C-a>", "2025-04-10", 6),
        ("2025-05-10", 1, "<C-a>", "2026-05-10", 3),
        ("x = true;", 0, "<C-a>", "x = false;", 8),
        ("Yes", 0, "<C-x>", "No", 1),
        ("ON", 0, "<C-a>", "OFF", 2),
        // A number behind the point is not counted.
        ("5 x", 2, "<C-a>", "5 x", 2),
    ];
    for (text, at, keys, counted, point) in cases {
        let mut nor = nor(text).at(at, at);
        nor.press(keys);
        assert_eq!(nor.text(), counted, "{keys} on {text:?}");
        assert_eq!(nor.selected(), (point, point), "{keys} on {text:?}");
    }
}

#[test]
fn ctrl_a_on_a_selection_counts_the_first_number_of_each_line_in_it() {
    let mut nor = nor("1 1\nx 1\n1").at(0, 6);
    nor.press("<C-a>");
    assert_eq!(nor.text(), "2 1\nx 2\n1", "the last line is not selected");
    assert_eq!(nor.selected(), (0, 0));
}

#[test]
fn dot_makes_the_last_change_again() {
    let mut nor = nor("abcd");
    nor.press("d");
    nor.press("l");
    nor.press("h");
    nor.press(".");
    assert_eq!(nor.text(), "cd", "the moves between are not changes");
    nor.press("2.");
    assert_eq!(nor.text(), "");

    let mut nor = self::nor("1");
    nor.press("<C-a>.");
    assert_eq!(nor.text(), "3");
}

#[test]
fn dot_writes_again_what_was_typed_after_a_change() {
    let mut nor = nor("aa bb");
    nor.press("e");
    assert_eq!(nor.press("c"), NormalKey::Insert);
    nor.core.type_in("X".into());
    nor.press("w");
    assert_eq!(nor.selected(), (2, 3));
    nor.press(".");
    assert_eq!(nor.text(), "X X");
    assert_eq!(nor.press("."), NormalKey::Handled, "and stays in NOR");

    let mut nor = self::nor("x");
    nor.press("i");
    nor.core.type_in("hi".into());
    nor.press(".");
    assert_eq!(nor.text(), "hihix");
}

#[test]
fn typed_is_the_text_added_in_one_place() {
    assert_eq!(typed("ab", "aXYb").as_deref(), Some("XY"));
    assert_eq!(typed("aa", "aaa").as_deref(), Some("a"));
    assert_eq!(typed("ab", "ab").as_deref(), Some(""));
    assert_eq!(typed("ab", "a"), None, "a letter that was there went");
    assert_eq!(typed("ab", "Xb"), None);
}

/// Presses `keys`, which ask for the clipboard, and hands the editor
/// `pasted` as the shell would.
fn put(nor: &mut Nor, keys: &str, pasted: &str) {
    nor.press(keys);
    let request = nor.core.keys.awaits_paste();
    assert!(request.is_some(), "{keys} asks for the clipboard");
    nor.core.paste(&pasted_text(pasted, request));
    assert_eq!(nor.core.keys.awaits_paste(), None);
}

fn pasted_text(text: &str, request: Option<ClipboardRequest>) -> BlitzPasteEvent {
    BlitzPasteEvent {
        content: Some(Pasted::Text(text.into())),
        request,
    }
}

/// A paste in `INS` is kept apart from typing: typing before it moves it,
/// typing at its edges or inside it is not pasted, a delete across its end
/// takes what it took, and `u` and `U` bring back what the text had.
#[test]
#[allow(clippy::single_range_in_vec_init)]
fn what_a_paste_put_in_stays_pasted_until_typed_inside_deleted_or_undone() {
    let mut nor = nor("ab").at(0, 0);
    let caret = |nor: &mut Nor, at: usize| {
        let Core { editor, cx, .. } = &mut nor.core;
        editor.select(cx, at, at);
    };
    let pasted = |nor: &Nor| nor.core.editor.ranges().to_vec();
    nor.press("i");
    nor.core.paste(&pasted_text(":rho", None));
    assert_eq!(nor.text(), ":rhoab");
    assert_eq!(pasted(&nor), [0..4]);
    nor.core.type_in("x".into());
    assert_eq!(nor.text(), ":rhoxab");
    assert_eq!(pasted(&nor), [0..4], "typed at its end: not pasted");
    caret(&mut nor, 0);
    nor.core.type_in("y".into());
    assert_eq!(pasted(&nor), [1..5], "typed before it: it moves");
    caret(&mut nor, 3);
    nor.core.type_in("Q".into());
    assert_eq!(nor.text(), "y:rQhoxab");
    assert_eq!(pasted(&nor), [1..3, 4..6], "typed inside: it splits");
    nor.press("<esc>");
    let mut nor = nor.at(5, 6);
    nor.press("d");
    assert_eq!(nor.text(), "y:rQhab");
    assert_eq!(pasted(&nor), [1..3, 4..5]);
    nor.press("u");
    assert_eq!(nor.text(), "y:rQhoxab");
    assert_eq!(pasted(&nor), [1..3, 4..6], "undone, the o is pasted again");
    for _ in 0..10 {
        nor.press("u");
    }
    assert_eq!(nor.text(), "ab");
    assert!(pasted(&nor).is_empty());
    nor.press("U");
    assert_eq!(nor.text(), ":rhoab");
    assert_eq!(pasted(&nor), [0..4], "redone, the paste is pasted");
}

#[test]
fn pasting_multiline_text_into_line_editor_flattens_newlines() {
    let mut line = nor_of("", Height::Line);
    line.press("i");
    line.core
        .paste(&pasted_text("devbox=iroh:abc.def\r\n", None));
    assert_eq!(line.text(), "devbox=iroh:abc.def");
    line.core.paste(&pasted_text(" extra\nwords\r\n", None));
    assert_eq!(line.text(), "devbox=iroh:abc.def extra words");
}

/// `p` and `R` put a register's letters, pasted unless the user typed
/// every one of them in a text they write: `d` and `p` moving their own
/// `:x` leave it typed, through the clipboard too, while letters pasted
/// before, a message's, or the clipboard's from elsewhere are
/// pasted.
#[test]
#[allow(clippy::single_range_in_vec_init)]
fn a_put_is_pasted_unless_the_user_typed_it() {
    let mut nor = nor("ab :x").at(3, 4);
    nor.press("\"ay");
    let mut nor = nor.at(0, 0);
    nor.press("\"ap");
    assert_eq!(nor.text(), "a:xb :x");
    assert!(nor.core.editor.ranges().is_empty(), "typed, put back typed");
    // Moved with `d` and `p` through the clipboard: still typed.
    let mut nor = self::nor(":rho fix").at(0, 4);
    nor.press("d");
    assert_eq!(nor.text(), "fix");
    let mut nor = nor.at(2, 2);
    put(&mut nor, "p", ":rho ");
    assert_eq!(nor.text(), "fix:rho ");
    assert!(nor.core.editor.ranges().is_empty(), "the user's own :rho");
    // Taken with a pasted letter in it: pasted where it is put.
    let mut nor = self::nor("ab").at(0, 0);
    nor.press("i");
    nor.core.paste(&pasted_text(":x", None));
    nor.press("<esc>");
    let mut nor = nor.at(0, 2);
    nor.press("\"by");
    let mut nor = nor.at(3, 3);
    nor.press("\"bp");
    assert_eq!(nor.text(), ":xab:xa");
    assert_eq!(nor.core.editor.ranges(), [0..2, 4..7]);
    // A message's letters, as the reader keeps them, are never the
    // user's.
    let mut nor = self::nor("ab").at(0, 0);
    nor.core.registers.write(
        Register::named('c').unwrap(),
        vec![":x".into()],
        true,
        false,
    );
    nor.press("\"cp");
    assert_eq!(nor.text(), "a:xb");
    assert_eq!(nor.core.editor.ranges(), [1..3]);
    let mut nor = self::nor("ab cd").at(3, 4);
    put(&mut nor, "R", ":rho");
    assert_eq!(nor.text(), "ab :rho");
    assert_eq!(nor.core.editor.ranges(), [3..7]);
}

#[test]
fn p_and_shift_p_put_the_clipboard_after_and_before_and_select_it() {
    let mut nor = nor("ab").at(0, 0);
    put(&mut nor, "p", "XY");
    assert_eq!(nor.text(), "aXYb");
    assert_eq!(nor.selected(), (1, 2));
    let mut nor = self::nor("ab").at(1, 1);
    put(&mut nor, "P", "XY");
    assert_eq!(nor.text(), "aXYb");
    assert_eq!(nor.selected(), (1, 2));
    let mut nor = self::nor("ab").at(0, 0);
    put(&mut nor, "2p", "x");
    assert_eq!(nor.text(), "axxb");
    // `.` asks again.
    nor.press(".");
    assert!(nor.core.keys.awaits_paste().is_some());
}

#[test]
fn lines_go_after_or_before_the_selection_s_line() {
    let mut nor = nor("one\ntwo").at(1, 1);
    put(&mut nor, "p", "new\n");
    assert_eq!(nor.text(), "one\nnew\ntwo");
    assert_eq!(nor.selected(), (4, 7));
    let mut nor = self::nor("one\ntwo").at(5, 5);
    put(&mut nor, "P", "new\n");
    assert_eq!(nor.text(), "one\nnew\ntwo");
    let mut nor = self::nor("one").at(0, 0);
    put(&mut nor, "p", "new\n");
    assert_eq!(
        nor.text(),
        "one\nnew",
        "after the last line, on a line of its own"
    );
}

#[test]
fn shift_r_puts_the_clipboard_in_the_selection_s_place() {
    let mut nor = nor("ab cd").at(0, 1);
    put(&mut nor, "R", "Z");
    assert_eq!(nor.text(), "Z cd");
    assert_eq!(nor.selected(), (0, 0));
}

#[test]
fn a_clipboard_without_text_says_so_once_for_the_key_that_asked() {
    let (changes, mut changed) = futures::channel::mpsc::unbounded();
    let shell = std::sync::Arc::new(Clipboard::default());
    let core = Core::new(
        &Options::new("ab", Height::Content),
        Some(shell),
        None,
        Registers::default(),
        rho_gui_frame::NextKey::default(),
        changes,
    );
    let mut nor = Nor {
        core,
        extending: false,
    };
    let said = |changed: &mut futures::channel::mpsc::UnboundedReceiver<crate::widget::Change>| {
        std::iter::from_fn(|| changed.try_recv().ok())
            .filter_map(|change| change.asks)
            .collect::<Vec<_>>()
    };
    nor.press("p");
    let request = nor.core.keys.awaits_paste();
    let empty = |request| BlitzPasteEvent {
        content: None,
        request,
    };
    said(&mut changed);
    nor.core.paste(&empty(Some(ClipboardRequest::next())));
    assert_eq!(
        said(&mut changed),
        [],
        "an answer to another key says nothing"
    );
    nor.core.paste(&empty(request));
    assert_eq!(
        said(&mut changed),
        [Ask::Echo("paste: the clipboard holds no text or image")]
    );
    assert_eq!(nor.text(), "ab");
    assert_eq!(nor.core.keys.awaits_paste(), None, "nothing waits on it");
    nor.core.paste(&pasted_text("X", None));
    assert_eq!(said(&mut changed), [], "text says nothing");
}

/// An image the clipboard holds, answering the key that asked, is handed
/// to the screen to attach, whatever the key would have put; the text
/// stays as it was, and a read only editor takes no image.
#[test]
fn a_pasted_image_is_asked_to_be_attached_and_puts_no_text() {
    for read_only in [false, true] {
        let (changes, mut changed) = futures::channel::mpsc::unbounded();
        let shell = std::sync::Arc::new(Clipboard::default());
        let options = Options::new("ab", Height::Content);
        let options = if read_only {
            options.read_only()
        } else {
            options
        };
        let core = Core::new(
            &options,
            Some(shell),
            None,
            Registers::default(),
            rho_gui_frame::NextKey::default(),
            changes,
        );
        let mut nor = Nor {
            core,
            extending: false,
        };
        // A read only editor asks for none: the window's paste is handed
        // to it.
        nor.press("p");
        let request = nor.core.keys.awaits_paste();
        assert_eq!(request.is_some(), !read_only, "p asks for the clipboard");
        let image = ClipboardImage {
            mime: "image/png",
            bytes: vec![1, 2, 3],
        };
        nor.core.paste(&BlitzPasteEvent {
            content: Some(Pasted::Image(image.clone())),
            request,
        });
        let said: Vec<Ask> = std::iter::from_fn(|| changed.try_recv().ok())
            .filter_map(|change| change.asks)
            .collect();
        let expected = match read_only {
            false => vec![Ask::Attach(image)],
            true => Vec::new(),
        };
        assert_eq!(said, expected, "read only: {read_only}");
        assert_eq!(nor.text(), "ab");
        assert_eq!(nor.core.keys.awaits_paste(), None, "nothing waits on it");
    }
}

#[test]
fn a_paste_no_key_asked_for_is_typed_at_the_caret() {
    let mut nor = nor("ab").at(1, 1);
    nor.core.paste(&pasted_text("X", None));
    assert_eq!(nor.text(), "aXb");
}

#[test]
fn a_paste_answering_another_request_is_dropped_and_p_still_waits() {
    let mut nor = nor("ab").at(0, 0);
    nor.press("p");
    let request = nor.core.keys.awaits_paste();
    nor.core
        .paste(&pasted_text("X", Some(ClipboardRequest::next())));
    assert_eq!(nor.text(), "ab", "an answer to someone else's ask");
    assert_eq!(nor.core.keys.awaits_paste(), request);
    nor.core.paste(&pasted_text("Y", request));
    assert_eq!(nor.text(), "aYb");
}

#[test]
fn an_earlier_unanswered_p_does_not_take_a_later_ones_paste() {
    let mut nor = nor("ab").at(0, 0);
    nor.press("p");
    let stale = nor.core.keys.awaits_paste();
    nor.press("P");
    let fresh = nor.core.keys.awaits_paste();
    assert_ne!(stale, fresh);
    nor.core.paste(&pasted_text("X", stale));
    assert_eq!(nor.text(), "ab");
    nor.core.paste(&pasted_text("Y", fresh));
    assert_eq!(nor.text(), "Yab", "before, as P asked");
}

/// The shell's clipboard, as an editor's keys set it.
#[derive(Default)]
struct Clipboard(std::sync::Mutex<Vec<String>>);

impl blitz_traits::shell::ShellProvider for Clipboard {
    fn set_clipboard_text(&self, text: String) -> Result<(), blitz_traits::shell::ClipboardError> {
        self.0.lock().unwrap().push(text);
        Ok(())
    }

    fn request_clipboard(&self) -> Result<ClipboardRequest, blitz_traits::shell::ClipboardError> {
        Ok(ClipboardRequest::next())
    }
}

fn with_clipboard(text: &str) -> (Nor, std::sync::Arc<Clipboard>) {
    let (changes, _) = futures::channel::mpsc::unbounded();
    let clipboard = std::sync::Arc::new(Clipboard::default());
    let core = Core::new(
        &Options::new(text, Height::Content),
        Some(clipboard.clone()),
        None,
        Registers::default(),
        rho_gui_frame::NextKey::default(),
        changes,
    );
    let nor = Nor {
        core,
        extending: false,
    };
    (nor, clipboard)
}

#[test]
fn y_d_and_c_put_the_letters_on_the_clipboard_and_alt_d_and_alt_c_do_not() {
    let (nor, clipboard) = with_clipboard("ab cd");
    let mut nor = nor.at(1, 1);
    nor.press("y");
    nor.press("w");
    nor.press("d");
    nor.press("<A-d>");
    // From the end of a word, `w` takes the space before the next.
    assert_eq!(*clipboard.0.lock().unwrap(), ["b", " "]);
    assert_eq!(nor.text(), "abd", "alt-d deleted the c too");
    let (nor, clipboard) = with_clipboard("ab");
    let mut nor = nor.at(0, 0);
    assert_eq!(nor.press("<A-c>"), NormalKey::Insert);
    assert_eq!(nor.text(), "b");
    assert!(clipboard.0.lock().unwrap().is_empty());
}

#[test]
fn c_copies_a_selection_onto_the_next_line_long_enough_and_makes_it_primary() {
    // The line between is too short for the third letter.
    let mut nor = nor("abcd\nx\nabcd").at(2, 2);
    nor.press("C");
    assert_eq!(nor.all_selected(), (vec![(2, 2), (9, 9)], 1));
    let mut nor = self::nor("abcd\nx\nabcd").at(9, 9);
    nor.press("<A-C>");
    assert_eq!(nor.all_selected(), (vec![(2, 2), (9, 9)], 0));
    // A selection of two lines is copied two lines on, anchor and head.
    let mut nor = self::nor("ab\ncd\nef\ngh").at(4, 1);
    nor.press("C");
    assert_eq!(nor.all_selected(), (vec![(4, 1), (10, 7)], 1));
    // A count makes as many copies; none past the last line.
    let mut nor = self::nor("a\nb\nc").at(0, 0);
    nor.press("5C");
    assert_eq!(nor.all_selected(), (vec![(0, 0), (2, 2), (4, 4)], 2));
}

#[test]
fn comma_keeps_the_primary_selection_alone() {
    let mut nor = nor("a b c").many(&[(0, 0), (2, 2), (4, 4)], 1);
    nor.press(",");
    assert_eq!(nor.all_selected(), (vec![(2, 2)], 0));
}

#[test]
fn d_deletes_at_every_selection_and_each_point_lands_where_its_letters_were() {
    let mut nor = nor("a1b22c3").many(&[(1, 1), (3, 4), (6, 6)], 1);
    nor.press("d");
    assert_eq!(nor.text(), "abc");
    assert_eq!(nor.all_selected(), (vec![(1, 1), (2, 2), (3, 3)], 1));
}

#[test]
fn i_writes_at_the_start_of_every_selection() {
    let mut nor = nor("ab\ncd").many(&[(1, 1), (3, 4)], 0);
    assert_eq!(nor.press("i"), NormalKey::Insert);
    nor.core.type_in("X".to_owned());
    assert_eq!(nor.text(), "aXb\nXcd");
}

#[test]
fn a_case_change_that_grows_the_text_moves_the_selections_after_it() {
    // `ß` is two bytes and upper-cases to `SS`.
    let mut nor = nor("ß x ß").many(&[(0, 0), (5, 5)], 0);
    nor.press("<A-`>");
    assert_eq!(nor.text(), "SS x SS");
    // Each point stays on the start of what it wrote.
    assert_eq!(nor.all_selected(), (vec![(0, 0), (5, 5)], 0));
    let mut nor = self::nor("ßß x ßß").many(&[(0, 2), (7, 9)], 1);
    nor.press("<A-`>");
    assert_eq!(nor.text(), "SSSS x SSSS");
    assert_eq!(nor.all_selected(), (vec![(0, 3), (7, 10)], 1));
}

#[test]
fn ctrl_a_counts_up_every_number_selected_and_the_text_after_moves() {
    let mut nor = nor("9 x 1").many(&[(0, 0), (4, 4)], 0);
    nor.press("<C-a>");
    assert_eq!(nor.text(), "10 x 2");
    assert_eq!(nor.all_selected(), (vec![(1, 1), (5, 5)], 0));
}

#[test]
fn underscore_trims_spaces_and_drops_a_selection_of_spaces_alone() {
    let mut nor = nor("  ab  \ncd").many(&[(0, 5), (6, 6), (7, 8)], 1);
    nor.press("_");
    assert_eq!(nor.all_selected(), (vec![(2, 3), (7, 8)], 0));
}

#[test]
fn alt_s_splits_each_selection_into_its_lines() {
    let mut nor = nor("ab\ncd\n\nef").at(0, 8);
    nor.press("<A-s>");
    assert_eq!(nor.all_selected(), (vec![(0, 1), (3, 4), (7, 8)], 2));
}

#[test]
fn v_then_j_moves_every_head_and_keeps_every_anchor() {
    let mut nor = nor("ab\ncd\nef\ngh").many(&[(0, 0), (6, 6)], 0);
    nor.press("vj");
    assert_eq!(nor.all_selected(), (vec![(0, 3), (6, 9)], 0));
}

#[test]
fn p_puts_at_every_selection() {
    let mut nor = nor("ab").many(&[(0, 0), (1, 1)], 1);
    put(&mut nor, "p", "Z");
    assert_eq!(nor.text(), "aZbZ");
    assert_eq!(nor.all_selected(), (vec![(1, 1), (3, 3)], 1));
}

#[test]
fn j_with_two_selections_on_a_line_joins_it_once() {
    let mut nor = nor("ab\nc\nd").many(&[(0, 0), (1, 1)], 0);
    nor.press("J");
    assert_eq!(nor.text(), "ab c\nd");
}

#[test]
fn percent_then_d_deletes_everything() {
    let mut nor = nor("one\ntwo").at(5, 5);
    nor.press("%d");
    assert_eq!(nor.text(), "");
}

#[test]
fn mm_goes_to_the_bracket_paired_with_the_first_one_on() {
    let mut nor = nor("f(a[b](c)) x");
    nor.press("mm");
    assert_eq!(nor.selected(), (9, 9));
    nor.press("mm");
    assert_eq!(nor.selected(), (1, 1));
    nor.press("e");
    nor.press("mm");
    assert_eq!(nor.text(), "f(a[b](c)) x", "mm writes nothing");
}

#[test]
fn ms_puts_a_pair_around_every_selection_and_selects_it_with_them() {
    let mut nor = nor("foo bar").many(&[(4, 6)], 0);
    nor.press("ms(");
    assert_eq!(nor.text(), "foo (bar)");
    assert_eq!(nor.selected(), (4, 8));
    // Selected with the pair, the next surround goes outside it.
    nor.press("ms\"");
    assert_eq!(nor.text(), "foo \"(bar)\"");
    assert_eq!(nor.selected(), (4, 10));
    // A key with no pair pairs with itself; a backward selection stays
    // backward; touching selections each get their own pair.
    let mut nor = self::nor("ab").many(&[(0, 0), (1, 1)], 1);
    nor.press("ms*");
    assert_eq!(nor.text(), "*a**b*");
    assert_eq!(nor.all_selected(), (vec![(0, 2), (3, 5)], 1));
    let mut nor = self::nor("abc").many(&[(2, 0)], 0);
    nor.press("ms]");
    assert_eq!(nor.text(), "[abc]");
    assert_eq!(nor.selected(), (4, 0));
    let mut nor = self::nor("abc");
    nor.press("ms<esc>");
    assert_eq!(nor.text(), "abc", "escape writes no pair");
}

#[test]
fn mr_and_md_change_the_pair_around_each_point_and_keep_the_selections() {
    let mut nor = nor("x (a (b) c) y").many(&[(6, 6)], 0);
    nor.press("mr([");
    assert_eq!(nor.text(), "x (a [b] c) y", "the innermost pair");
    assert_eq!(nor.selected(), (6, 6));
    nor.press("mrm'");
    assert_eq!(nor.text(), "x (a 'b' c) y", "m: the nearest of any kind");
    // Two points in one pair take it away once; one in none leaves its
    // text alone.
    let mut nor = self::nor("(ab) c (d)").many(&[(1, 1), (2, 2), (5, 5), (8, 8)], 3);
    nor.press("md(");
    assert_eq!(nor.text(), "ab c d");
    assert_eq!(
        nor.all_selected(),
        (vec![(0, 0), (1, 1), (3, 3), (5, 5)], 3)
    );
}

#[test]
fn s_asks_the_screen_then_selects_each_match_within_the_selections() {
    let mut nor = nor("foo bar Foo\nfoo").at(0, 10);
    assert_eq!(nor.press("s"), NormalKey::Select);
    // No capital: either case. The match past the selection is left.
    assert_eq!(nor.core.select_within("foo"), 2);
    assert_eq!(nor.all_selected(), (vec![(0, 2), (8, 10)], 0));
    // A capital matches its case.
    let mut nor = self::nor("foo bar Foo\nfoo").at(0, 10);
    assert_eq!(nor.core.select_within("Foo"), 1);
    assert_eq!(nor.all_selected(), (vec![(8, 10)], 0));
}

#[test]
fn s_makes_the_first_match_in_the_primary_selection_primary() {
    let mut nor = nor("ab ab | ab ab").many(&[(0, 4), (8, 12)], 1);
    assert_eq!(nor.core.select_within("ab"), 4);
    assert_eq!(
        nor.all_selected(),
        (vec![(0, 1), (3, 4), (8, 9), (11, 12)], 2)
    );
}

#[test]
fn s_with_no_match_keeps_the_selections() {
    let mut nor = nor("abc def").many(&[(0, 2), (4, 6)], 1);
    assert_eq!(nor.core.select_within("zz"), 0);
    assert_eq!(nor.all_selected(), (vec![(0, 2), (4, 6)], 1));
}

#[test]
fn k_on_the_first_line_and_j_on_the_last_stay_put() {
    // Not the start of the line, where the arrows would go
    let mut nor = nor("idea words here\nnext").at(13, 13);
    nor.press("k");
    assert_eq!(nor.selected(), (13, 13));
    let mut nor = self::nor("idea\nnext words").at(13, 13);
    nor.press("j");
    assert_eq!(nor.selected(), (13, 13));
}

#[test]
fn a_count_past_the_edge_stops_on_the_edge_line() {
    let mut nor = nor("abcd\nabcd\nabcd").at(12, 12);
    nor.press("5k");
    assert_eq!(nor.selected(), (2, 2));
    nor.press("9j");
    assert_eq!(nor.selected(), (12, 12));
    nor.press("k");
    assert_eq!(nor.selected(), (7, 7));
}

#[test]
fn the_new_objects_select_after_mi_and_ma() {
    let mut nor = nor("f(one, two)").at(8, 8);
    nor.press("mia");
    assert_eq!(nor.selected(), (7, 9));
    nor.press("maa");
    assert_eq!(nor.selected(), (5, 9), "with the comma before");
    let mut nor = self::nor("ab\ncd").at(4, 4);
    nor.press("mie");
    nor.press("d");
    assert_eq!(nor.text(), "");
}

#[test]
fn bracket_space_makes_empty_lines_and_the_selection_stays_on_its_letters() {
    let mut nor = nor("ab\ncd").at(1, 1);
    nor.press("] ");
    assert_eq!(nor.text(), "ab\n\ncd");
    assert_eq!(nor.selected(), (1, 1));
    let mut nor = self::nor("ab\ncd").at(4, 4);
    nor.press("2[ ");
    assert_eq!(nor.text(), "ab\n\n\ncd");
    assert_eq!(nor.selected(), (6, 6));
    nor.press("](");
    assert_eq!(nor.selected(), (6, 6), "no pair: it stays");
}

#[test]
fn a_named_register_keeps_the_letters_off_the_clipboard_and_puts_them_at_once() {
    let (nor, clipboard) = with_clipboard("one two");
    let mut nor = nor.at(0, 2);
    nor.press("\"ay");
    let mut nor = nor.at(6, 6);
    nor.press("\"ap");
    assert_eq!(nor.core.keys.awaits_paste(), None, "no clipboard asked");
    assert_eq!(nor.text(), "one twoone");
    assert_eq!(nor.selected(), (7, 9), "what it put is selected");
    assert!(clipboard.0.lock().unwrap().is_empty());
}

#[test]
fn a_capital_appends_to_the_letter() {
    let mut nor = nor("one two").at(0, 2);
    nor.press("\"ay");
    let mut nor = nor.at(4, 6);
    nor.press("\"Ay");
    let mut nor = nor.at(0, 0);
    nor.press("\"aP");
    assert_eq!(nor.text(), "onetwoone two");
}

#[test]
fn the_black_hole_keeps_nothing_and_puts_nothing() {
    let (nor, clipboard) = with_clipboard("ab cd");
    let mut nor = nor.at(0, 1);
    nor.press("\"_d");
    assert_eq!(nor.text(), " cd");
    nor.press("\"_p");
    assert_eq!(nor.core.keys.awaits_paste(), None);
    assert_eq!(nor.text(), " cd");
    assert!(clipboard.0.lock().unwrap().is_empty());
}

#[test]
fn a_count_goes_before_or_after_the_register() {
    for keys in ["2\"ap", "\"a2p"] {
        let mut nor = nor("x").at(0, 0);
        nor.press("\"ay");
        nor.press(keys);
        assert_eq!(nor.text(), "xxx", "{keys}");
    }
}

#[test]
fn a_register_named_goes_to_waste_on_a_key_that_keeps_nothing() {
    let (nor, clipboard) = with_clipboard("abc");
    let mut nor = nor.at(0, 0);
    nor.press("\"aly");
    assert_eq!(
        *clipboard.0.lock().unwrap(),
        ["b"],
        "the yank went to the clipboard"
    );
    nor.press("\"ap");
    assert_eq!(nor.text(), "abc", "a holds nothing");
}

#[test]
fn several_selections_yanked_put_back_a_piece_each() {
    let (nor, clipboard) = with_clipboard("ab cd");
    let mut nor = nor.many(&[(0, 1), (3, 4)], 0);
    nor.press("y");
    assert_eq!(
        *clipboard.0.lock().unwrap(),
        ["ab\ncd"],
        "a line each on the clipboard"
    );
    let mut nor = nor.many(&[(1, 1), (4, 4)], 0);
    put(&mut nor, "p", "ab\ncd");
    assert_eq!(
        nor.text(),
        "abab cdcd",
        "the first piece at the first selection"
    );
    // The clipboard changed since: its text goes whole to each.
    let mut nor = nor.many(&[(0, 0), (5, 5)], 0);
    put(&mut nor, "P", "z");
    assert_eq!(nor.text(), "zabab zcdcd");
}

#[test]
fn shift_y_and_d_keep_in_the_register_named() {
    let (nor, clipboard) = with_clipboard("ab\ncd");
    let mut nor = nor.at(0, 0);
    nor.press("\"aY");
    nor.press("j");
    nor.press("\"bD");
    assert_eq!(nor.text(), "ab\n");
    assert!(
        clipboard.0.lock().unwrap().is_empty(),
        "nothing on the clipboard"
    );
    let mut nor = nor.at(0, 0);
    nor.press("\"aP");
    assert_eq!(nor.text(), "ab\nab\n");
    // Before what `P` put, which it selected.
    nor.press("\"bP");
    assert_eq!(nor.text(), "cdab\nab\n");
}

#[test]
fn a_deleted_line_shifts_into_1() {
    let mut nor = nor("l1\nl2\n").at(0, 0);
    nor.press("xd");
    assert_eq!(nor.text(), "l2\n");
    nor.press("\"1p");
    assert_eq!(nor.text(), "l2\nl1\n");
}

#[test]
fn shift_x_takes_the_line_then_the_next_a_line_a_press() {
    let mut nor = nor("ab\ncd\nef").at(1, 1);
    nor.press("X");
    assert_eq!(nor.selected(), (0, 2), "the line with its break");
    nor.press("2X");
    assert_eq!(nor.selected(), (0, 5), "one more line, the count aside");
}

#[test]
fn shift_d_y_and_s_take_to_the_line_end_copy_lines_and_write_over_them() {
    let (nor, clipboard) = with_clipboard("ab cd\nef\ngh");
    let mut nor = nor.at(1, 1);
    nor.press("D");
    assert_eq!(nor.text(), "a\nef\ngh");
    assert_eq!(nor.selected(), (0, 0), "back off the break");
    nor.press("j");
    nor.press("2D");
    assert_eq!(
        nor.text(),
        "a\n",
        "this line and the next, the last break kept"
    );
    assert_eq!(*clipboard.0.lock().unwrap(), ["b cd", "ef\ngh"]);

    let (nor, clipboard) = with_clipboard("ab\ncd\nef");
    let mut nor = nor.at(1, 1);
    nor.press("Y");
    nor.press("2Y");
    nor.press("G");
    nor.press("Y");
    assert_eq!(*clipboard.0.lock().unwrap(), ["ab\n", "ab\ncd\n", "ef"]);
    assert_eq!(nor.text(), "ab\ncd\nef", "Y writes nothing");

    let (nor, clipboard) = with_clipboard("  ab cd\nef");
    let mut nor = nor.at(3, 5);
    assert_eq!(nor.press("S"), NormalKey::Insert);
    assert_eq!(nor.text(), "  \nef", "the indent stays");
    assert_eq!(nor.core.editor.caret(), 2);
    assert_eq!(*clipboard.0.lock().unwrap(), ["ab cd"]);
}

#[test]
fn g_x_finds_the_web_address_under_the_point_without_the_stops_after() {
    let text = "see https://a.b/c). and (https://w.org/X_(y)), http://";
    let at = |s: &str| text.find(s).unwrap();
    assert_eq!(link_at(text, at("a.b")), Some("https://a.b/c"));
    assert_eq!(link_at(text, at("see")), None, "before it");
    assert_eq!(
        link_at(text, at("w.org")),
        Some("https://w.org/X_(y)"),
        "its own brackets stay"
    );
    assert_eq!(link_at(text, at("(https")), None, "the bracket before it");
    assert_eq!(link_at(text, text.len() - 2), None, "a scheme alone");
    assert_eq!(link_at("é https://x.y", 3), Some("https://x.y"));
}

/// `text` after `gqie`: every paragraph of it rewrapped.
fn rewrapped(text: &str) -> String {
    let mut nor = nor(text).at(0, 0);
    nor.press("gqie");
    nor.text()
}

#[test]
fn gq_fills_each_line_with_words_up_to_eighty_columns() {
    // 16 words of 4 letters and the spaces between are 79 columns: the
    // 17th would make 84.
    let first = vec!["abcd"; 16].join(" ");
    assert_eq!(
        rewrapped(&format!("{first} abcd")),
        format!("{first}\nabcd")
    );
    // 80 columns stay one line.
    let eighty = format!("{} abcde", vec!["abcd"; 15].join(" "));
    assert_eq!(eighty.len(), 80);
    assert_eq!(rewrapped(&eighty), eighty);
    // Columns are letters, not bytes: 40 `é` and ` a` fit.
    let wide = format!("{}\na", "é".repeat(40));
    assert_eq!(rewrapped(&wide), wide.replace('\n', " "));
}

#[test]
fn gq_joins_short_lines_and_keeps_empty_lines_between_paragraphs() {
    assert_eq!(
        rewrapped("one\ntwo   three\n\n  four\nfive\n   \nsix"),
        "one two three\n\n  four five\n   \nsix",
    );
    // A no-break space holds its words together.
    assert_eq!(rewrapped("a\u{a0}b\nc"), "a\u{a0}b c");
}

#[test]
fn gq_puts_the_first_line_s_indent_on_every_line() {
    let words = vec!["word"; 20].join(" ");
    // A tab is 4 columns: 15 words of 4 and 14 spaces after it make 78,
    // a 16th would make 83.
    assert_eq!(
        rewrapped(&format!("\t{words}\n  more")),
        format!(
            "\t{}\n\t{} more",
            vec!["word"; 15].join(" "),
            vec!["word"; 5].join(" ")
        ),
    );
}

#[test]
fn gq_gives_a_word_longer_than_a_line_one_to_itself() {
    let long = "x".repeat(90);
    assert_eq!(rewrapped(&format!("a {long} b")), format!("a\n{long}\nb"));
}

#[test]
fn gqip_rewraps_the_paragraph_of_each_point_and_goes_to_its_line_start() {
    // The point on `d`: only its paragraph, and to the start of the line
    // `d` is on after.
    let mut nor = nor("a\nb\n\nc\nd\n\ne\nf").at(7, 7);
    nor.press("gqip");
    assert_eq!(nor.text(), "a\nb\n\nc d\n\ne\nf");
    assert_eq!(nor.selected(), (5, 5));
    // Two points in one paragraph rewrap it once.
    let mut nor = self::nor("a\nb\nc").many(&[(0, 0), (4, 4)], 0);
    nor.press("gqap");
    assert_eq!(nor.text(), "a b c");
    // A key that names no object after `gqi` is spent on it.
    let mut nor = self::nor("a\nb").at(0, 0);
    nor.press("gqi!");
    assert_eq!(nor.text(), "a\nb");
    nor.press("j");
    assert_eq!(nor.selected(), (2, 2), "the keys are NOR's again");
}

#[test]
fn read_only_text_is_not_rewrapped() {
    let (changes, _) = futures::channel::mpsc::unbounded();
    let core = Core::new(
        &Options::new("a\nb", Height::Content).read_only(),
        None,
        None,
        Registers::default(),
        rho_gui_frame::NextKey::default(),
        changes,
    );
    let mut nor = Nor {
        core,
        extending: false,
    };
    nor.press("gqip");
    assert_eq!(nor.text(), "a\nb");
}

#[test]
fn alt_period_finds_the_last_letter_found_again_and_goes_there() {
    let mut nor = nor("a.b.c.d.e").at(0, 0);
    // Before any find, nothing.
    nor.press("<A-.>");
    assert_eq!(nor.selected(), (0, 0));
    nor.press("f.");
    assert_eq!(nor.selected(), (0, 1));
    nor.press("<A-.>");
    assert_eq!(nor.selected(), (3, 3), "to a point on it, not a selection");
    nor.press("2<A-.>");
    assert_eq!(nor.selected(), (7, 7));
    // `t` right before its letter goes on to the next, not nowhere.
    let mut nor = self::nor("a.b.c.c").at(0, 0);
    nor.press("tc");
    assert_eq!(nor.selected(), (0, 3));
    nor.press("<A-.>");
    assert_eq!(nor.selected(), (5, 5));
    // Back with `F`, and in `v` the selection grows.
    let mut nor = self::nor("x.y.z").at(4, 4);
    nor.press("F.");
    assert_eq!(nor.selected(), (4, 3));
    nor.press("v<A-.>");
    assert_eq!(nor.selected(), (4, 1));
}

#[test]
fn rho_gui_s_vim_motions_go_to_a_point_as_its_helix_mode_collapsed_them() {
    // `)` and `(`: sentences, a count of them.
    let mut nor = nor("One. Two. Three.").at(1, 1);
    nor.press(")");
    assert_eq!(nor.selected(), (5, 5));
    nor.press("2(");
    assert_eq!(nor.selected(), (0, 0));
    // `+`, `enter`, `ctrl-m` and `-`: the first letter of the line below
    // or above, not the column.
    let mut nor = self::nor("ab\n  cd\n ef").at(1, 1);
    nor.press("+");
    assert_eq!(nor.selected(), (5, 5));
    nor.press("<ret>");
    assert_eq!(nor.selected(), (9, 9));
    nor.press("2-");
    assert_eq!(nor.selected(), (0, 0));
    nor.press("<C-m>");
    assert_eq!(nor.selected(), (5, 5));
    // `backspace` back a letter, as `h` goes.
    nor.press("<bs><bs>");
    assert_eq!(nor.selected(), (3, 3));
    // `|`: a column counted from 1; `g_` the last letter not a space.
    let mut nor = self::nor("abcd  \nef").at(3, 3);
    nor.press("2|");
    assert_eq!(nor.selected(), (1, 1));
    nor.press("|");
    assert_eq!(nor.selected(), (0, 0), "no count: the first column");
    nor.press("g_");
    assert_eq!(nor.selected(), (3, 3));
    nor.press("2g_");
    assert_eq!(nor.selected(), (8, 8), "a count: lines below");
    // `gE`: back to the end of the WORD before.
    let mut nor = self::nor("a-b cd").at(5, 5);
    nor.press("gE");
    assert_eq!(nor.selected(), (2, 2));
    // A count then `%`: that far through the lines; `%` alone all.
    let mut nor = self::nor("a\nb\nc\nd").at(0, 0);
    nor.press("75%");
    assert_eq!(nor.selected(), (4, 4));
    nor.press("%");
    assert_eq!(nor.selected(), (0, 6));
}

#[test]
fn insert_and_gj_gk_are_i_j_and_k() {
    let mut nor = nor("ab\ncd").at(1, 1);
    assert_eq!(nor.press("gj"), NormalKey::Handled);
    assert_eq!(nor.selected(), (4, 4));
    nor.press("gk");
    assert_eq!(nor.selected(), (1, 1));
    assert_eq!(nor.press("<ins>"), NormalKey::Insert);
    assert_eq!(nor.core.editor.caret(), 1, "before the letter, as `i`");
}

#[test]
fn h_m_and_l_go_to_rows_of_the_editor_as_zed_s_window_motions() {
    // Unscrolled, the top row is no margin away; the bottom is 3.
    let (mut nor, _) = six_rows(30);
    assert_eq!(nor.press("3H"), NormalKey::Handled);
    assert_eq!(nor.selected(), (4, 4), "a count less one rows in");
    nor.press("H");
    assert_eq!(nor.selected(), (0, 0));
    nor.press("M");
    assert_eq!(nor.selected(), (6, 6));
    nor.press("L");
    assert_eq!(nor.selected(), (4, 4), "three rows up from row 5");
    // Scrolled to rows 19 to 24: three rows in, or the count's.
    let (mut nor, _) = six_rows(30);
    nor.press("20Gzt");
    nor.press("gt");
    assert_eq!(nor.selected(), (44, 44));
    nor.press("5H");
    assert_eq!(nor.selected(), (46, 46));
    nor.press("gb");
    assert_eq!(nor.selected(), (42, 42));
    nor.press("gc");
    assert_eq!(nor.selected(), (44, 44));
    // The last row at the top: no margin, and the middle is that row.
    let (mut nor, _) = six_rows(30);
    nor.press("Gzt");
    nor.press("L");
    assert_eq!(nor.selected(), (58, 58));
    nor.press("kM");
    assert_eq!(nor.selected(), (56, 56), "k scrolled row 28 to the top");
    // `v` keeps the anchor.
    let (mut nor, _) = six_rows(30);
    nor.press("vM");
    assert_eq!(nor.selected(), (0, 6));
    // An editor as tall as its text leaves them to the screen.
    let mut nor = self::nor("x\nx");
    assert_eq!(nor.press("M"), NormalKey::Passed);
    assert_eq!(nor.press("gc"), NormalKey::Handled);
}

#[test]
fn bracket_minus_plus_and_equals_go_to_lines_indented_less_more_or_as_much() {
    let mut nor = nor("a\n  b\n    c\n  d\ne").at(4, 4);
    assert_eq!(nor.press("]+"), NormalKey::Handled);
    assert_eq!(nor.selected(), (10, 10));
    nor.press("[-");
    assert_eq!(nor.selected(), (4, 4), "the first line back less than c's");
    nor.press("]=");
    assert_eq!(nor.selected(), (14, 14));
    nor.press("gg");
    nor.press("v]-");
    assert_eq!(nor.selected(), (0, 0), "nothing less than a's: it stays");
    // A count measures against the first line: `x` is less than `c`,
    // though not less than `b`.
    let mut nor = self::nor("a\n   x\n  b\n    c").at(15, 15);
    nor.press("2[-");
    assert_eq!(nor.selected(), (5, 5));
}

#[test]
fn g_semicolon_and_comma_go_back_and_forth_through_where_edits_were() {
    let mut nor = nor("one\ntwo\nthree").at(0, 0);
    nor.press("r1");
    nor.press("jr2");
    nor.press("jr3");
    // Another edit on the same line moves its entry, adds none.
    nor.press("lr4");
    nor.press("gg");
    assert_eq!(nor.text(), "1ne\n2wo\n34ree");
    // Newest first; an older count; back newer.
    assert_eq!(nor.press("g;"), NormalKey::Handled);
    assert_eq!(nor.selected(), (9, 9));
    nor.press("2g;");
    assert_eq!(nor.selected(), (0, 0));
    nor.press("g;");
    assert_eq!(nor.selected(), (0, 0), "the oldest stays");
    nor.press("g,");
    assert_eq!(nor.selected(), (4, 4));
    // Typing at the start moves those after it; its own entry is the
    // letter before the caret.
    nor.press("gg");
    assert_eq!(nor.press("i"), NormalKey::Insert);
    for letter in ["a", "b"] {
        nor.core
            .write_key(&Key::Character(letter.into()), Modifiers::empty());
    }
    assert_eq!(nor.text(), "ab1ne\n2wo\n34ree");
    nor.press("g;");
    assert_eq!(nor.selected(), (1, 1), "b, the letter before the caret");
    nor.press("g;");
    assert_eq!(nor.selected(), (11, 11));
    nor.press("g;");
    assert_eq!(nor.selected(), (6, 6));
    nor.press("g;");
    assert_eq!(nor.selected(), (0, 0), "written after, it stays");
    assert_eq!(nor.press("g,"), NormalKey::Handled);
    let mut nor = self::nor("ab").at(1, 1);
    nor.press("g;");
    assert_eq!(nor.selected(), (1, 1), "no edits: it stays");
}

/// The text of each label `gw` draws, and the word under it.
fn labels(nor: &Nor) -> Vec<(String, String)> {
    let text = nor.text();
    nor.core
        .editor
        .labels()
        .iter()
        .map(|label| {
            let word = text[label.at..].split(' ').next().unwrap_or_default();
            (label.text.clone(), word.to_owned())
        })
        .collect()
}

#[test]
fn g_w_labels_the_words_in_view_nearest_first_but_the_one_under_the_head() {
    let mut nor = nor("one a two three");
    assert_eq!(nor.press("gw"), NormalKey::Handled);
    let shown = labels(&nor);
    let pairs: Vec<_> = shown
        .iter()
        .map(|(l, w)| (l.as_str(), w.as_str()))
        .collect();
    // `one` holds the head; `a` is one letter.
    assert_eq!(pairs, [("aa", "two"), ("ab", "three")]);
    // Back from a head past `one`'s last letter, it is labelled, and
    // the labels alternate forward and back.
    let mut nor = self::nor("one two three four").at(4, 4);
    nor.press("gw");
    let shown = labels(&nor);
    let pairs: Vec<_> = shown
        .iter()
        .map(|(l, w)| (l.as_str(), w.as_str()))
        .collect();
    assert_eq!(pairs, [("aa", "three"), ("ab", "one"), ("ac", "four")]);
    // The label's colour is the design's keys in motion.
    assert_eq!(nor.core.editor.labels()[0].color, crate::look::jump_label());
}

#[test]
fn a_label_typed_selects_its_word_and_the_labels_go() {
    let mut nor = nor("one two three");
    nor.press("gwab");
    assert_eq!(nor.selected(), (8, 12));
    assert!(nor.core.editor.labels().is_empty());
    assert!(!nor.core.keys.waiting());
    // Either case, as Zed's.
    let mut nor = self::nor("one two three").at(8, 12);
    // Past `three`'s last letter, the head leaves it a label: `aa`.
    nor.press("gwA");
    assert_eq!(nor.press("B"), NormalKey::Handled);
    assert_eq!(nor.selected(), (4, 6));
}

#[test]
fn a_letter_no_label_goes_on_with_ends_the_labels_and_is_spent() {
    for keys in ["gwz", "gwaz", "gw<esc>"] {
        let mut nor = nor("one two three");
        nor.press(keys);
        assert_eq!(nor.selected(), (0, 0), "{keys}");
        assert!(nor.core.editor.labels().is_empty(), "{keys}");
        assert!(!nor.core.keys.waiting(), "{keys}");
        // The next key is a key again.
        nor.press("w");
        assert_eq!(nor.selected(), (0, 3), "{keys}");
    }
    // Without a word to label, `gw` waits for nothing.
    let mut nor = self::nor("a b");
    nor.press("gw");
    assert!(!nor.core.keys.waiting());
}

#[test]
fn in_v_a_label_takes_the_head_to_its_word_keeping_the_selection() {
    // Forward of the anchor: the head to the word's end.
    let mut nor = nor("one two three four").at(4, 4);
    nor.press("vgwaa");
    assert_eq!(nor.selected(), (4, 12));
    assert!(nor.extending);
    // Back of it: the head to the word's start, the anchor at the
    // selection's end, so what was selected stays. Past `two`'s last
    // letter the head leaves it a label: `three`, `two`, `four`, `one`.
    let mut nor = self::nor("one two three four").at(4, 6);
    nor.press("vgwad");
    assert_eq!(nor.selected(), (6, 0));
}

#[test]
fn an_edit_ends_the_labels() {
    let mut nor = nor("one two three");
    nor.press("gw");
    assert!(!nor.core.editor.labels().is_empty());
    nor.core.editor.set_text("one two");
    assert!(nor.core.editor.labels().is_empty());
}
