//! The keys as Helix has them, each checked on an editor: what the text
//! is after them and what they select, anchor then head, both letters
//! taken.

use kurbo::Size;

use super::*;
use crate::Options;

struct Nor {
    core: Core,
    extending: bool,
}

fn nor(text: &str) -> Nor {
    nor_of(text, Height::Content)
}

fn nor_of(text: &str, height: Height) -> Nor {
    let (changes, _) = futures::channel::mpsc::unbounded();
    let mut core = Core::new(&Options::new(text, height), None, None, changes);
    core.editor.set_size(Size::new(400.0, 400.0));
    core.select_letters(0, 0);
    Nor {
        core,
        extending: false,
    }
}

impl Core {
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

    /// Presses each key of `keys`: a letter, or `<esc>`, `<ret>`,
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
    nor.press("ge");
    assert_eq!(nor.selected(), (6, 6), "the last letter");
    nor.press("gg");
    assert_eq!(nor.selected(), (0, 0));
    let mut nor = self::nor("ab\ncd\n");
    nor.press("G");
    assert_eq!(nor.selected(), (3, 3), "a last break starts no line");
    nor.press("1G");
    assert_eq!(nor.selected(), (0, 0));
    nor.press("2G");
    assert_eq!(nor.selected(), (3, 3));
    nor.press("9G");
    assert_eq!(nor.selected(), (3, 3), "past the last, the last");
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
fn read_only_text_moves_and_copies_but_takes_no_edit() {
    let (changes, _) = futures::channel::mpsc::unbounded();
    let core = Core::new(
        &Options::new("ab\ncd", Height::Content).read_only(),
        None,
        None,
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
