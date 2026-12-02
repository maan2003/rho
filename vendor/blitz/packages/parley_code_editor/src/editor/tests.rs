use anyrender::recording::RenderCommand;
use kurbo::{Affine, Point, Rect, Shape, Size, Vec2};
use peniko::Color;

use crate::{
    CodeEditor, Command, EditorInput, ImeInput, Key, KeyInput, Modifiers, Movement, PlainInk,
    PointerButton, SpanStyle, StyledSpan, SyntaxHighlighter, TextContext, TextInk,
};

fn editor(text: &str) -> (CodeEditor, TextContext) {
    let mut editor = CodeEditor::new(text);
    editor.set_size(Size::new(800.0, 600.0));
    (editor, TextContext::new())
}

fn key(editor: &mut CodeEditor, cx: &mut TextContext, key: Key, mods: Modifiers) {
    let text = match &key {
        Key::Character(c) => Some(c.clone()),
        _ => None,
    };
    editor.handle_input(cx, EditorInput::Key(KeyInput { key, mods, text }));
}

fn type_text(editor: &mut CodeEditor, cx: &mut TextContext, text: &str) {
    for c in text.chars() {
        key(
            editor,
            cx,
            Key::Character(c.to_string()),
            Modifiers::default(),
        );
    }
}

fn primary() -> Modifiers {
    if cfg!(target_os = "macos") {
        Modifiers {
            meta: true,
            ..Default::default()
        }
    } else {
        Modifiers {
            ctrl: true,
            ..Default::default()
        }
    }
}

const SHIFT: Modifiers = Modifiers {
    shift: true,
    ctrl: false,
    alt: false,
    meta: false,
};

#[test]
fn typing_inserts_at_the_caret() {
    let (mut editor, mut cx) = editor("");
    type_text(&mut editor, &mut cx, "hello");
    assert_eq!(editor.text(), "hello");
    assert_eq!(editor.caret(), 5);

    key(&mut editor, &mut cx, Key::Backspace, Modifiers::default());
    assert_eq!(editor.text(), "hell");
}

#[test]
fn shortcuts_do_not_insert_text() {
    let (mut editor, mut cx) = editor("abc");
    key(&mut editor, &mut cx, Key::Character("q".into()), primary());
    assert_eq!(editor.text(), "abc");
}

#[test]
fn undo_and_redo() {
    let (mut editor, mut cx) = editor("");
    type_text(&mut editor, &mut cx, "abc");
    key(&mut editor, &mut cx, Key::Character("z".into()), primary());
    assert_eq!(editor.text(), "");
    let redo = Modifiers {
        shift: true,
        ..primary()
    };
    key(&mut editor, &mut cx, Key::Character("z".into()), redo);
    assert_eq!(editor.text(), "abc");
}

#[test]
fn moving_the_caret_starts_a_new_undo_group() {
    let (mut editor, mut cx) = editor("");
    type_text(&mut editor, &mut cx, "ab");
    key(&mut editor, &mut cx, Key::ArrowLeft, Modifiers::default());
    type_text(&mut editor, &mut cx, "c");
    assert_eq!(editor.text(), "acb");
    key(&mut editor, &mut cx, Key::Character("z".into()), primary());
    assert_eq!(editor.text(), "ab");
}

#[test]
fn caret_moves_do_not_grow_the_selection_history() {
    let (mut editor, mut cx) = editor("hello\nworld");
    for _ in 0..10 {
        key(&mut editor, &mut cx, Key::ArrowRight, Modifiers::default());
    }
    key(&mut editor, &mut cx, Key::ArrowUp, SHIFT);
    assert!(editor.cursor.history_selections.is_empty());
}

#[test]
fn shift_arrows_extend_the_selection() {
    let (mut editor, mut cx) = editor("hello world");
    key(&mut editor, &mut cx, Key::ArrowRight, SHIFT);
    key(&mut editor, &mut cx, Key::ArrowRight, SHIFT);
    assert_eq!(editor.selections(), vec![(0, 2)]);

    // Without shift, Right collapses the selection to its end
    key(&mut editor, &mut cx, Key::ArrowRight, Modifiers::default());
    assert_eq!(editor.selections(), vec![(2, 2)]);
}

#[test]
fn select_all_then_type_replaces_everything() {
    let (mut editor, mut cx) = editor("one\ntwo\nthree");
    key(&mut editor, &mut cx, Key::Character("a".into()), primary());
    type_text(&mut editor, &mut cx, "x");
    assert_eq!(editor.text(), "x");
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn up_and_down_keep_the_column() {
    let (mut editor, mut cx) = editor("abcdef\nab\nabcdef");
    for _ in 0..4 {
        key(&mut editor, &mut cx, Key::ArrowRight, Modifiers::default());
    }
    // The short middle line clamps the caret to its end...
    key(&mut editor, &mut cx, Key::ArrowDown, Modifiers::default());
    assert_eq!(editor.caret(), 9);
    // ...but the original column comes back on the next long line
    key(&mut editor, &mut cx, Key::ArrowDown, Modifiers::default());
    assert_eq!(editor.caret(), 14);
    key(&mut editor, &mut cx, Key::ArrowUp, Modifiers::default());
    key(&mut editor, &mut cx, Key::ArrowUp, Modifiers::default());
    assert_eq!(editor.caret(), 4);
}

#[test]
fn up_on_the_first_line_goes_to_the_start() {
    let (mut editor, mut cx) = editor("abc\ndef");
    key(&mut editor, &mut cx, Key::ArrowRight, Modifiers::default());
    key(&mut editor, &mut cx, Key::ArrowUp, Modifiers::default());
    assert_eq!(editor.caret(), 0);
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn rows_stop_on_the_first_and_last_row() {
    let (mut editor, mut cx) = editor("abc\ndef");
    key(&mut editor, &mut cx, Key::ArrowRight, Modifiers::default());
    key(&mut editor, &mut cx, Key::ArrowRight, Modifiers::default());
    editor.run(&mut cx, Command::Move(Movement::Rows(-1)));
    assert_eq!(editor.caret(), 2);
    editor.run(&mut cx, Command::Move(Movement::Rows(1)));
    assert_eq!(editor.caret(), 6);
    editor.run(&mut cx, Command::Move(Movement::Rows(1)));
    assert_eq!(editor.caret(), 6);
    // A count past the edge goes as far as there are rows
    editor.run(&mut cx, Command::Move(Movement::Rows(-5)));
    assert_eq!(editor.caret(), 2);
}

#[test]
fn enter_keeps_indentation() {
    let (mut editor, mut cx) = editor("    foo");
    key(&mut editor, &mut cx, Key::End, Modifiers::default());
    key(&mut editor, &mut cx, Key::Enter, Modifiers::default());
    type_text(&mut editor, &mut cx, "bar");
    assert_eq!(editor.text(), "    foo\n    bar");
}

#[test]
fn copy_and_paste_go_through_the_host() {
    let (mut editor, mut cx) = editor("hello world");
    key(&mut editor, &mut cx, Key::End, SHIFT);
    let resp = editor.handle_input(
        &mut cx,
        EditorInput::Key(KeyInput {
            key: Key::Character("c".into()),
            mods: primary(),
            text: None,
        }),
    );
    assert_eq!(resp.set_clipboard.as_deref(), Some("hello world"));

    key(&mut editor, &mut cx, Key::End, Modifiers::default());
    let resp = editor.handle_input(
        &mut cx,
        EditorInput::Key(KeyInput {
            key: Key::Character("v".into()),
            mods: primary(),
            text: None,
        }),
    );
    assert!(resp.request_clipboard);
    let resp = editor.handle_input(&mut cx, EditorInput::Paste("!".into()));
    assert!(resp.text_changed);
    assert_eq!(editor.text(), "hello world!");
}

#[test]
fn ime_commit_inserts_and_preedit_does_not() {
    let (mut editor, mut cx) = editor("");
    editor.handle_input(&mut cx, EditorInput::Focus(true));
    editor.handle_input(
        &mut cx,
        EditorInput::Ime(ImeInput::Preedit {
            text: "ni".into(),
            cursor: Some((2, 2)),
        }),
    );
    assert_eq!(editor.text(), "");
    // Keys typed while composing belong to the IME
    type_text(&mut editor, &mut cx, "x");
    assert_eq!(editor.text(), "");

    let resp = editor.handle_input(&mut cx, EditorInput::Ime(ImeInput::Commit("你".into())));
    assert_eq!(editor.text(), "你");
    assert!(resp.ime_cursor_area.is_some());
}

#[test]
fn focus_toggles_the_ime() {
    let (mut editor, mut cx) = editor("");
    let resp = editor.handle_input(&mut cx, EditorInput::Focus(true));
    assert_eq!(resp.ime_enabled, Some(true));
    let resp = editor.handle_input(&mut cx, EditorInput::Focus(false));
    assert_eq!(resp.ime_enabled, Some(false));
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn clicks_place_the_caret() {
    let (mut editor, mut cx) = editor("first line\nsecond line\nthird line");
    editor.prepare(&mut cx);
    let lh = editor.metrics.line_height;
    let cw = editor.metrics.char_width;
    let x = editor.text_x() + 3.0 * cw + cw * 0.25;

    let click = |editor: &mut CodeEditor, cx: &mut TextContext, pos: Point, click_count| {
        editor.handle_input(
            cx,
            EditorInput::PointerDown {
                pos,
                button: PointerButton::Primary,
                mods: Modifiers::default(),
                click_count,
            },
        );
        editor.handle_input(
            cx,
            EditorInput::PointerUp {
                pos,
                button: PointerButton::Primary,
            },
        );
    };

    click(&mut editor, &mut cx, Point::new(x, lh * 1.5), 1);
    assert_eq!(editor.caret(), 11 + 3);

    // Double click selects the word
    click(&mut editor, &mut cx, Point::new(x, lh * 1.5), 2);
    assert_eq!(editor.selections(), vec![(11, 17)]);

    // Below the last line hits the last line
    click(&mut editor, &mut cx, Point::new(x, lh * 10.0), 1);
    assert_eq!(editor.caret(), 23 + 3);
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn drag_extends_the_selection() {
    let (mut editor, mut cx) = editor("first line\nsecond line");
    editor.prepare(&mut cx);
    let lh = editor.metrics.line_height;
    let x0 = editor.text_x();
    editor.handle_input(
        &mut cx,
        EditorInput::PointerDown {
            pos: Point::new(x0, lh * 0.5),
            button: PointerButton::Primary,
            mods: Modifiers::default(),
            click_count: 1,
        },
    );
    editor.handle_input(
        &mut cx,
        EditorInput::PointerMove {
            pos: Point::new(x0, lh * 1.5),
        },
    );
    assert_eq!(editor.selections(), vec![(0, 11)]);
}

#[test]
fn edits_keep_the_line_cache_in_sync() {
    let (mut editor, mut cx) = editor("a\nb\nc");
    let mut scene = anyrender::Scene::new();
    editor.paint(&mut cx, &mut scene, Affine::IDENTITY, &PlainInk);
    assert_eq!(editor.cache.len(), 3);

    key(&mut editor, &mut cx, Key::Enter, Modifiers::default());
    key(&mut editor, &mut cx, Key::Enter, Modifiers::default());
    assert_eq!(editor.cache.len(), 5);

    key(&mut editor, &mut cx, Key::Character("a".into()), primary());
    key(&mut editor, &mut cx, Key::Backspace, Modifiers::default());
    assert_eq!(editor.cache.len(), 1);
    editor.paint(&mut cx, &mut scene, Affine::IDENTITY, &PlainInk);
    assert_eq!(editor.cache.cached().0, 1);
}

#[test]
fn paints_empty_and_tabbed_text() {
    let mut cx = TextContext::new();
    let mut scene = anyrender::Scene::new();
    for text in ["", "\tfoo\n\t\tbar\n", "a\r\nb"] {
        let mut editor = CodeEditor::new(text);
        editor.set_size(Size::new(400.0, 300.0));
        editor.handle_input(&mut cx, EditorInput::Focus(true));
        editor.paint(&mut cx, &mut scene, Affine::scale(2.0), &PlainInk);
    }
}

#[test]
fn tabs_advance_to_the_next_tab_stop() {
    let (mut editor, mut cx) = editor("\tx\nab\tx");
    editor.prepare(&mut cx);
    let cw = editor.metrics.char_width;
    let tab_x = super::caret_point(editor.cache.line(&mut cx, &editor.buffer, 0), 1).x;
    let tab_x2 = super::caret_point(editor.cache.line(&mut cx, &editor.buffer, 1), 3).x;
    assert!((tab_x - 4.0 * cw).abs() < 0.5, "{tab_x} vs {}", 4.0 * cw);
    assert!((tab_x2 - 4.0 * cw).abs() < 0.5, "{tab_x2} vs {}", 4.0 * cw);
}

fn multi_key(editor: &mut CodeEditor, cx: &mut TextContext, c: &str, shift: bool) {
    let mods = Modifiers { shift, ..primary() };
    key(editor, cx, Key::Character(c.into()), mods);
}

#[test]
fn select_next_occurrence_starts_with_the_word_then_adds_matches() {
    let (mut editor, mut cx) = editor("foo bar foo baz foo");
    multi_key(&mut editor, &mut cx, "d", false);
    assert_eq!(editor.selections(), vec![(0, 3)]);
    multi_key(&mut editor, &mut cx, "d", false);
    assert_eq!(editor.selections(), vec![(0, 3), (8, 11)]);
    multi_key(&mut editor, &mut cx, "d", false);
    assert_eq!(editor.selections(), vec![(0, 3), (8, 11), (16, 19)]);
    // Every occurrence is selected, so there's nothing more to add
    multi_key(&mut editor, &mut cx, "d", false);
    assert_eq!(editor.selections().len(), 3);

    // Typing replaces all of them
    type_text(&mut editor, &mut cx, "x");
    assert_eq!(editor.text(), "x bar x baz x");
}

#[test]
fn select_next_occurrence_wraps_around() {
    let (mut editor, mut cx) = editor("foo bar foo");
    for _ in 0..8 {
        key(&mut editor, &mut cx, Key::ArrowRight, Modifiers::default());
    }
    multi_key(&mut editor, &mut cx, "d", false);
    assert_eq!(editor.selections(), vec![(8, 11)]);
    multi_key(&mut editor, &mut cx, "d", false);
    assert_eq!(editor.selections(), vec![(0, 3), (8, 11)]);
}

#[test]
fn select_all_occurrences() {
    let (mut editor, mut cx) = editor("ab\nab ab\nx");
    multi_key(&mut editor, &mut cx, "l", true);
    assert_eq!(editor.selections(), vec![(0, 2), (3, 5), (6, 8)]);
}

#[test]
fn select_line_extends_by_a_line_each_time() {
    let (mut editor, mut cx) = editor("one\ntwo\nthree");
    multi_key(&mut editor, &mut cx, "l", false);
    assert_eq!(editor.selections(), vec![(0, 4)]);
    multi_key(&mut editor, &mut cx, "l", false);
    assert_eq!(editor.selections(), vec![(0, 8)]);
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn add_cursors_above_and_below() {
    let (mut editor, mut cx) = editor("abcdef\nabcdef\nabcdef");
    key(&mut editor, &mut cx, Key::ArrowDown, Modifiers::default());
    for _ in 0..3 {
        key(&mut editor, &mut cx, Key::ArrowRight, Modifiers::default());
    }
    let mods = Modifiers {
        alt: true,
        ..primary()
    };
    key(&mut editor, &mut cx, Key::ArrowUp, mods);
    key(&mut editor, &mut cx, Key::ArrowDown, mods);
    assert_eq!(editor.selections(), vec![(3, 3), (10, 10), (17, 17)]);
    // No line above the first one
    key(&mut editor, &mut cx, Key::ArrowUp, mods);
    assert_eq!(editor.selections().len(), 3);

    type_text(&mut editor, &mut cx, "_");
    assert_eq!(editor.text(), "abc_def\nabc_def\nabc_def");
}

#[test]
fn selection_undo_steps_back_through_multi_selection_commands() {
    let (mut editor, mut cx) = editor("foo foo foo");
    multi_key(&mut editor, &mut cx, "d", false);
    multi_key(&mut editor, &mut cx, "d", false);
    multi_key(&mut editor, &mut cx, "d", false);
    multi_key(&mut editor, &mut cx, "u", false);
    assert_eq!(editor.selections(), vec![(0, 3), (4, 7)]);
    multi_key(&mut editor, &mut cx, "u", false);
    multi_key(&mut editor, &mut cx, "u", false);
    assert_eq!(editor.selections(), vec![(0, 0)]);
}

#[test]
fn caret_blinks_on_timer_and_restarts_on_input() {
    let (mut editor, mut cx) = editor("abc");
    let resp = editor.handle_input(&mut cx, EditorInput::Focus(true));
    let interval = resp.timer.expect("focusing starts the blink timer");
    assert!(editor.caret_visible);

    let resp = editor.handle_input(&mut cx, EditorInput::Timer);
    assert!(!editor.caret_visible);
    assert!(resp.redraw);
    assert_eq!(resp.timer, Some(interval));

    // Moving the caret shows it again and restarts the cycle
    let resp = editor.handle_input(
        &mut cx,
        EditorInput::Key(KeyInput {
            key: Key::ArrowRight,
            mods: Modifiers::default(),
            text: None,
        }),
    );
    assert!(editor.caret_visible);
    assert_eq!(resp.timer, Some(interval));
}

#[test]
fn caret_stops_blinking_when_unfocused_or_disabled() {
    let (mut editor, mut cx) = editor("abc");
    editor.handle_input(&mut cx, EditorInput::Focus(true));
    editor.handle_input(&mut cx, EditorInput::Focus(false));
    let resp = editor.handle_input(&mut cx, EditorInput::Timer);
    assert_eq!(resp.timer, None);
    assert!(!resp.redraw);

    editor.set_caret_blink(None);
    let resp = editor.handle_input(&mut cx, EditorInput::Focus(true));
    assert_eq!(resp.timer, None);
    assert!(editor.caret_visible);
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn clicking_and_dragging_in_the_gutter_selects_lines() {
    let (mut editor, mut cx) = editor("one\ntwo\nthree\nfour");
    editor.prepare(&mut cx);
    let lh = editor.metrics.line_height;
    let x = editor.gutter_width() / 2.0;
    editor.handle_input(
        &mut cx,
        EditorInput::PointerDown {
            pos: Point::new(x, lh * 1.5),
            button: PointerButton::Primary,
            mods: Modifiers::default(),
            click_count: 1,
        },
    );
    assert_eq!(editor.selections(), vec![(4, 8)]);

    editor.handle_input(
        &mut cx,
        EditorInput::PointerMove {
            pos: Point::new(x, lh * 2.5),
        },
    );
    assert_eq!(editor.selections(), vec![(4, 14)]);
}

#[test]
fn dragging_below_the_editor_keeps_scrolling() {
    let text = (0..200).map(|i| format!("line {i}\n")).collect::<String>();
    let (mut editor, mut cx) = editor(&text);
    editor.set_size(Size::new(400.0, 200.0));
    editor.prepare(&mut cx);
    let x = editor.text_x();
    editor.handle_input(
        &mut cx,
        EditorInput::PointerDown {
            pos: Point::new(x, 5.0),
            button: PointerButton::Primary,
            mods: Modifiers::default(),
            click_count: 1,
        },
    );
    let resp = editor.handle_input(
        &mut cx,
        EditorInput::PointerMove {
            pos: Point::new(x, 260.0),
        },
    );
    let interval = resp.timer.expect("autoscroll timer");
    let end_before = editor.selections()[0].1;

    // The pointer stays put, but each timer tick scrolls and extends the selection
    let resp = editor.handle_input(&mut cx, EditorInput::Timer);
    assert_eq!(resp.timer, Some(interval));
    assert!(editor.scroll_offset().y > 0.0);
    for _ in 0..20 {
        editor.handle_input(&mut cx, EditorInput::Timer);
    }
    assert!(editor.selections()[0].1 > end_before);

    // Releasing the pointer stops the autoscroll
    editor.handle_input(
        &mut cx,
        EditorInput::PointerUp {
            pos: Point::new(x, 260.0),
            button: PointerButton::Primary,
        },
    );
    let scroll = editor.scroll_offset();
    editor.handle_input(&mut cx, EditorInput::Timer);
    assert_eq!(editor.scroll_offset(), scroll);
}

#[test]
fn scrolling_through_a_long_file_drops_off_screen_layouts() {
    let text = (0..5000).map(|i| format!("line {i}\n")).collect::<String>();
    let (mut editor, mut cx) = editor(&text);
    let mut scene = anyrender::Scene::new();
    for _ in 0..200 {
        editor.paint(&mut cx, &mut scene, Affine::IDENTITY, &PlainInk);
        editor.handle_input(
            &mut cx,
            EditorInput::Wheel {
                delta: crate::ScrollDelta::Pixels(0.0, -600.0),
            },
        );
        anyrender::PaintScene::reset(&mut scene);
    }
    let (lines, numbers) = editor.cache.cached();
    assert!(lines <= 1000, "{lines} line layouts cached");
    assert!(numbers <= 1000, "{numbers} number layouts cached");
    // Lines around the viewport are still cached
    assert!(lines > 0);
}

/// The text colors used by the glyphs of a line's layout
fn line_colors(editor: &mut CodeEditor, cx: &mut TextContext, line: usize) -> Vec<peniko::Color> {
    let layout = editor.cache.line(cx, &editor.buffer, line);
    let mut colors = Vec::new();
    for line in layout.lines() {
        for item in line.items() {
            if let parley::PositionedLayoutItem::GlyphRun(run) = item {
                colors.push(run.style().brush.0);
            }
        }
    }
    colors
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn highlighting_restyles_cached_lines_after_an_edit_above() {
    use crate::highlight::tests::{BlockComments, COMMENT};
    let (mut editor, mut cx) = editor("a\nb\nc");
    editor.set_highlighter(BlockComments {
        calls: Default::default(),
    });
    let mut scene = anyrender::Scene::new();
    editor.paint(&mut cx, &mut scene, Affine::IDENTITY, &PlainInk);
    let plain = editor.theme().foreground;
    assert_eq!(line_colors(&mut editor, &mut cx, 2), vec![plain]);

    type_text(&mut editor, &mut cx, "/*");
    editor.paint(&mut cx, &mut scene, Affine::IDENTITY, &PlainInk);
    assert_eq!(
        line_colors(&mut editor, &mut cx, 2),
        vec![COMMENT.foreground.unwrap()]
    );

    editor.clear_highlighter();
    assert_eq!(line_colors(&mut editor, &mut cx, 2), vec![plain]);
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn line_spans_style_their_lines_and_outlast_a_new_layout() {
    use crate::highlight::tests::COMMENT;
    let (mut editor, mut cx) = editor("a\nb\nc");
    let comment = COMMENT.foreground.unwrap();
    editor.set_line_spans(vec![
        vec![],
        vec![],
        vec![StyledSpan {
            range: 0..1,
            style: COMMENT,
        }],
    ]);
    let mut scene = anyrender::Scene::new();
    editor.paint(&mut cx, &mut scene, Affine::IDENTITY, &PlainInk);
    let plain = editor.theme().foreground;
    assert_eq!(line_colors(&mut editor, &mut cx, 1), vec![plain]);
    assert_eq!(line_colors(&mut editor, &mut cx, 2), vec![comment]);

    // A new font size lays every line out again; the spans stay
    editor.set_style(crate::EditorStyle {
        font_size: editor.style().font_size * 2.0,
        ..editor.style().clone()
    });
    editor.paint(&mut cx, &mut scene, Affine::IDENTITY, &PlainInk);
    assert_eq!(line_colors(&mut editor, &mut cx, 2), vec![comment]);

    editor.set_text("a\nb\nc");
    assert_eq!(line_colors(&mut editor, &mut cx, 2), vec![plain]);
}

/// An editor with soft wrapping, sized so a line wraps after about `columns` characters
fn wrapping_editor(text: &str, columns: f64) -> (CodeEditor, TextContext) {
    let (mut editor, mut cx) = editor(text);
    editor.set_style(crate::EditorStyle {
        soft_wrap: true,
        ..Default::default()
    });
    editor.prepare(&mut cx);
    let cw = editor.metrics.char_width;
    editor.set_size(Size::new(editor.text_x() + (columns + 1.5) * cw, 600.0));
    let mut scene = anyrender::Scene::new();
    editor.paint(&mut cx, &mut scene, Affine::IDENTITY, &PlainInk);
    (editor, cx)
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn long_lines_wrap_into_several_rows() {
    let words = "word ".repeat(12);
    let (editor, _) = wrapping_editor(&format!("{words}\nshort"), 20.0);
    // 60 characters at about 20 per row
    assert_eq!(editor.cache.rows().of(0), 3);
    assert_eq!(editor.cache.rows().of(1), 1);
    assert_eq!(editor.line_top(1), 3.0 * editor.metrics.line_height);
    assert_eq!(editor.max_scroll().x, 0.0);
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn up_and_down_move_through_wrapped_rows() {
    let words = "word ".repeat(12);
    let (mut editor, mut cx) = wrapping_editor(&format!("{words}\nshort"), 20.0);
    key(&mut editor, &mut cx, Key::ArrowRight, Modifiers::default());
    key(&mut editor, &mut cx, Key::ArrowDown, Modifiers::default());
    // Still in the first line, one row down
    assert_eq!(editor.caret(), 21);
    key(&mut editor, &mut cx, Key::ArrowDown, Modifiers::default());
    key(&mut editor, &mut cx, Key::ArrowDown, Modifiers::default());
    assert_eq!(editor.caret(), 61 + 1);
    key(&mut editor, &mut cx, Key::ArrowUp, Modifiers::default());
    assert_eq!(editor.caret(), 41);
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn rows_count_wrapped_rows_and_stop_at_the_edges() {
    let words = "word ".repeat(12);
    let (mut editor, mut cx) = wrapping_editor(&format!("{words}\nshort"), 20.0);
    key(&mut editor, &mut cx, Key::ArrowRight, Modifiers::default());
    editor.run(&mut cx, Command::Move(Movement::Rows(1)));
    assert_eq!(editor.caret(), 21);
    editor.run(&mut cx, Command::Move(Movement::Rows(-3)));
    assert_eq!(editor.caret(), 1);
    editor.run(&mut cx, Command::Move(Movement::Rows(10)));
    assert_eq!(editor.caret(), 61 + 1);
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn clicks_hit_wrapped_rows() {
    let words = "word ".repeat(12);
    let (mut editor, mut cx) = wrapping_editor(&format!("{words}\nshort"), 20.0);
    let lh = editor.metrics.line_height;
    let cw = editor.metrics.char_width;
    let pos = Point::new(editor.text_x() + 2.25 * cw, lh * 1.5);
    editor.handle_input(
        &mut cx,
        EditorInput::PointerDown {
            pos,
            button: PointerButton::Primary,
            mods: Modifiers::default(),
            click_count: 1,
        },
    );
    assert_eq!(editor.caret(), 22);
    // The line after the wrapped one starts three rows down
    let pos = Point::new(editor.text_x() + 2.25 * cw, lh * 3.5);
    editor.handle_input(
        &mut cx,
        EditorInput::PointerDown {
            pos,
            button: PointerButton::Primary,
            mods: Modifiers::default(),
            click_count: 1,
        },
    );
    assert_eq!(editor.caret(), 61 + 2);
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn resizing_rewraps() {
    let words = "word ".repeat(12);
    let (mut editor, mut cx) = wrapping_editor(&words, 20.0);
    assert_eq!(editor.cache.rows().of(0), 3);
    let cw = editor.metrics.char_width;
    editor.set_size(Size::new(editor.text_x() + 31.5 * cw, 600.0));
    let mut scene = anyrender::Scene::new();
    editor.paint(&mut cx, &mut scene, Affine::IDENTITY, &PlainInk);
    assert_eq!(editor.cache.rows().of(0), 2);
}

use floem_editor_core::buffer::rope_text::RopeText as _;

/// The x of the first offset of `line` on its second visual row
fn second_row_x(editor: &mut CodeEditor, cx: &mut TextContext, line: usize) -> f64 {
    let lh = editor.metrics.line_height;
    let start = editor.buffer.offset_of_line(line);
    let top = editor.offset_point(cx, start).y;
    let end = editor.buffer.line_end_offset(line, true);
    (start..=end)
        .map(|offset| editor.offset_point(cx, offset))
        .find(|point| point.y >= top + lh)
        .expect("the line wraps")
        .x
}

fn hanging_editor(text: &str, hanging_indent: bool) -> (CodeEditor, TextContext) {
    let (mut editor, mut cx) = editor(text);
    editor.set_style(crate::EditorStyle {
        soft_wrap: true,
        show_gutter: false,
        hanging_indent,
        ..Default::default()
    });
    editor.prepare(&mut cx);
    let cw = editor.metrics.char_width;
    editor.set_size(Size::new(editor.text_x() + 21.5 * cw, 600.0));
    let mut scene = anyrender::Scene::new();
    editor.paint(&mut cx, &mut scene, Affine::IDENTITY, &PlainInk);
    (editor, cx)
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn wrapped_list_items_hang_under_their_words() {
    let words = "word ".repeat(12);
    let text = format!("1.  {words}\n{words}\n  > {words}");
    let (mut editor, mut cx) = hanging_editor(&text, true);
    let item_start = editor.offset_point(&mut cx, 4).x;
    assert!(item_start > 0.0);
    assert_eq!(second_row_x(&mut editor, &mut cx, 0), item_start);
    // A line that is no list item does not hang
    assert_eq!(second_row_x(&mut editor, &mut cx, 1), 0.0);
    // An indented quote hangs under the words after `> `
    let quote_line = editor.buffer.offset_of_line(2);
    let quote_start = editor.offset_point(&mut cx, quote_line + 4).x;
    assert_eq!(second_row_x(&mut editor, &mut cx, 2), quote_start);

    let (mut flat, mut cx) = hanging_editor(&text, false);
    assert_eq!(second_row_x(&mut flat, &mut cx, 0), 0.0);
}

#[test]
fn list_markers() {
    use crate::layout::list_marker_len;
    assert_eq!(list_marker_len("- a"), Some(2));
    assert_eq!(list_marker_len("  * a"), Some(4));
    assert_eq!(list_marker_len("+   a"), Some(4));
    assert_eq!(list_marker_len("> a"), Some(2));
    assert_eq!(list_marker_len("12. a"), Some(4));
    assert_eq!(list_marker_len("1) a"), Some(3));
    assert_eq!(list_marker_len("- "), Some(2));
    assert_eq!(list_marker_len("-a"), None);
    assert_eq!(list_marker_len("1.a"), None);
    assert_eq!(list_marker_len(". a"), None);
    assert_eq!(list_marker_len("1234567890. a"), None);
    assert_eq!(list_marker_len("word - a"), None);
    assert_eq!(list_marker_len(""), None);
}

#[test]
fn text_margin_can_be_left_out() {
    let (mut editor, mut cx) = editor("abc");
    editor.set_style(crate::EditorStyle {
        show_gutter: false,
        text_margin: false,
        ..Default::default()
    });
    editor.prepare(&mut cx);
    assert_eq!(editor.text_x(), 0.0);
    editor.set_style(crate::EditorStyle {
        show_gutter: false,
        ..Default::default()
    });
    editor.prepare(&mut cx);
    assert_eq!(editor.text_x(), editor.metrics.char_width);
}

#[test]
fn commands_run_without_keys() {
    use crate::{Command, EditCommand, Movement};
    let (mut editor, mut cx) = editor("one two three");
    editor.run(&mut cx, Command::Move(Movement::WordRight));
    assert_eq!(editor.caret(), 3);
    editor.run(&mut cx, Command::Extend(Movement::LineEnd));
    assert_eq!(editor.selections(), vec![(3, 13)]);
    editor.run(&mut cx, Command::Edit(EditCommand::DeleteBackward));
    assert_eq!(editor.text(), "one");
    editor.run(&mut cx, Command::Edit(EditCommand::Undo));
    assert_eq!(editor.text(), "one two three");
    editor.select(&mut cx, 8, 100);
    assert_eq!(editor.selections(), vec![(8, 13)]);
    let resp = editor.run(&mut cx, Command::Paste);
    assert!(resp.request_clipboard);
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn rows_count_wrapped_rows() {
    let words = "word ".repeat(12);
    let (mut editor, mut cx) = wrapping_editor(&format!("{words}\nshort\n"), 20.0);
    assert_eq!(editor.rows(&mut cx), 3 + 1 + 1);
}

#[test]
fn a_caret_placed_before_the_editor_has_a_size_shows_once_it_has_one() {
    let text: String = (0..100).map(|i| format!("line {i}\n")).collect();
    let mut editor = CodeEditor::new(&text);
    let mut cx = TextContext::new();
    let at = text.find("line 80").unwrap();
    editor.select(&mut cx, at, at);
    editor.set_size(Size::new(800.0, 600.0));
    let mut scene = anyrender::Scene::new();
    editor.paint(&mut cx, &mut scene, Affine::IDENTITY, &PlainInk);
    // Scrolled from the top as far as needed: line 80 is the last row in
    // view, not the first.
    let lh = editor.line_height(&mut cx);
    assert_eq!(editor.scroll_offset().y, 81.0 * lh - 600.0);
}

#[test]
fn a_scroll_wins_over_a_caret_still_waiting_for_a_size() {
    let text: String = (0..100).map(|i| format!("line {i}\n")).collect();
    let mut editor = CodeEditor::new(&text);
    let mut cx = TextContext::new();
    let at = text.find("line 80").unwrap();
    editor.select(&mut cx, at, at);
    editor.set_scroll_offset(kurbo::Vec2::new(0.0, 0.0));
    editor.set_size(Size::new(800.0, 600.0));
    let mut scene = anyrender::Scene::new();
    editor.paint(&mut cx, &mut scene, Affine::IDENTITY, &PlainInk);
    assert_eq!(editor.scroll_offset().y, 0.0);
}

/// Underlines "ab" in red and strikes "cd" through in blue, on every line
struct Decorations;

const RED: Color = Color::from_rgb8(255, 0, 0);
const BLUE: Color = Color::from_rgb8(0, 0, 255);

impl SyntaxHighlighter for Decorations {
    type State = ();

    fn initial_state(&self) {}

    fn highlight_line(&mut self, _line: &str, _state: &mut (), spans: &mut Vec<StyledSpan>) {
        spans.push(StyledSpan {
            range: 0..2,
            style: SpanStyle {
                foreground: Some(RED),
                underline: true,
                ..SpanStyle::default()
            },
        });
        spans.push(StyledSpan {
            range: 3..5,
            style: SpanStyle {
                foreground: Some(BLUE),
                strikethrough: true,
                ..SpanStyle::default()
            },
        });
    }
}

#[test]
fn underlines_sit_below_the_baseline_and_strikethroughs_above_it() {
    let (mut editor, mut cx) = editor("ab cd ef");
    editor.set_highlighter(Decorations);
    let mut scene = anyrender::Scene::new();
    editor.paint(&mut cx, &mut scene, Affine::IDENTITY, &PlainInk);
    let text_x = editor.text_x();
    let layout = editor.cache.line(&mut cx, &editor.buffer, 0);
    let col = |col| super::caret_point(layout, col).x + text_x;
    let baseline = layout.lines().next().unwrap().metrics().baseline as f64;

    // The rectangles filled in each colour, in editor coordinates
    let fills = |color: Color| -> Vec<Rect> {
        scene
            .commands
            .iter()
            .filter_map(|command| match command {
                RenderCommand::Fill(fill) if matches!(fill.brush, anyrender::Paint::Solid(c) if c == color) => {
                    Some(fill.transform.transform_rect_bbox(fill.shape.bounding_box()))
                }
                _ => None,
            })
            .collect()
    };
    let close = |a: f64, b: f64| (a - b).abs() < 0.5;

    let [under] = fills(RED)[..] else {
        panic!("one underline, not {:?}", fills(RED));
    };
    assert!(
        close(under.x0, col(0)) && close(under.x1, col(2)),
        "{under:?}"
    );
    assert!(
        under.y0 > baseline && under.height() > 0.0,
        "{under:?} vs {baseline}"
    );

    let [strike] = fills(BLUE)[..] else {
        panic!("one strikethrough, not {:?}", fills(BLUE));
    };
    assert!(
        close(strike.x0, col(3)) && close(strike.x1, col(5)),
        "{strike:?}"
    );
    assert!(
        strike.y1 < baseline && strike.height() > 0.0,
        "{strike:?} vs {baseline}"
    );
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn a_caret_is_in_its_letter_s_colour_and_the_theme_s_at_a_line_end() {
    let (mut editor, mut cx) = editor("ab cd ef\nx");
    editor.set_highlighter(Decorations);
    editor.set_caret_shape(crate::CaretShape::Block);
    editor.handle_input(&mut cx, EditorInput::Focus(true));
    let lh = editor.line_height(&mut cx);
    let theme = editor.theme().caret;
    let text = editor.theme().foreground;
    assert_ne!(theme, text);
    let row = editor.theme().current_line;
    // The colour of the line-high fill other than the row's shade, the
    // caret, with the caret at `offset`
    let mut caret = |offset: usize| -> Color {
        editor.select(&mut cx, offset, offset);
        let mut scene = anyrender::Scene::new();
        editor.paint(&mut cx, &mut scene, Affine::IDENTITY, &PlainInk);
        let carets: Vec<Color> = scene
            .commands
            .iter()
            .filter_map(|command| match command {
                RenderCommand::Fill(fill) => match fill.brush {
                    anyrender::Paint::Solid(color)
                        if color != row
                            && (fill.shape.bounding_box().height() - lh).abs() < 0.5 =>
                    {
                        Some(color)
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect();
        let [color] = carets[..] else {
            panic!("one caret, not {carets:?}");
        };
        color
    };
    // `c` and `d` are struck through in blue; the spaces either side are
    // in the text's colour; past `f` the line ends
    assert_eq!(caret(3), BLUE);
    assert_eq!(caret(4), BLUE);
    assert_eq!(caret(2), text);
    assert_eq!(caret(5), text);
    assert_eq!(caret(0), RED);
    assert_eq!(caret(7), text);
    assert_eq!(caret(8), theme);
}

/// The blend modes of the layers a block caret on `ab` pushes, each with
/// whether a glyph run is drawn in it, with `caret_text` as given
fn caret_layers(caret_text: Color) -> Vec<(Option<peniko::BlendMode>, bool)> {
    let (mut editor, mut cx) = editor("ab");
    editor.set_caret_shape(crate::CaretShape::Block);
    editor.set_theme(crate::Theme {
        caret_text,
        ..editor.theme().clone()
    });
    editor.handle_input(&mut cx, EditorInput::Focus(true));
    editor.select(&mut cx, 0, 0);
    let mut scene = anyrender::Scene::new();
    editor.paint(&mut cx, &mut scene, Affine::IDENTITY, &PlainInk);
    // Each layer pushed, `None` for a clip, and whether glyphs were drawn
    // in it before it was popped
    let mut layers = Vec::new();
    let mut open = Vec::new();
    for command in &scene.commands {
        match command {
            RenderCommand::PushLayer(layer) => open.push((Some(layer.blend), false)),
            RenderCommand::PushClipLayer(_) => open.push((None, false)),
            RenderCommand::GlyphRun(_) => {
                if let Some(layer) = open.last_mut() {
                    layer.1 = true;
                }
            }
            RenderCommand::PopLayer => layers.extend(open.pop()),
            _ => {}
        }
    }
    layers
}

/// Emboldens a run by its font size plus its colour's red, across, and by
/// the vertical offset of the transform it is drawn through, down: what it
/// was asked about shows in what it answers.
struct ProbeInk;

impl TextInk for ProbeInk {
    fn hint(&self) -> bool {
        true
    }

    fn embolden(&self, font_size: f64, color: Color, transform: Affine) -> Vec2 {
        Vec2::new(
            font_size + f64::from(color.components[0]),
            transform.translation().y,
        )
    }
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn a_transparent_caret_text_cuts_the_letter_out_of_the_block() {
    let dest_out = Some(peniko::BlendMode::from(peniko::Compose::DestOut));
    let cut = caret_layers(Color::TRANSPARENT);
    assert!(
        cut.contains(&(dest_out, false)),
        "the text under the block is cleared first: {cut:?}"
    );
    assert!(
        cut.contains(&(dest_out, true)),
        "the letter drawn in a cut: {cut:?}"
    );
    // An opaque one draws the letter in it, clipped to the block, and cuts
    // nothing
    let drawn = caret_layers(Color::WHITE);
    assert!(drawn.contains(&(None, true)), "the letter drawn: {drawn:?}");
    assert!(
        !drawn.iter().any(|(blend, _)| *blend == dest_out),
        "nothing cut: {drawn:?}"
    );
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn glyphs_take_the_ink_for_their_own_colour_and_transform() {
    let (mut editor, mut cx) = editor("ab cd ef\nsecond");
    editor.set_highlighter(Decorations);
    let mut scene = anyrender::Scene::new();
    editor.paint(&mut cx, &mut scene, Affine::scale(2.0), &ProbeInk);
    let runs: Vec<_> = scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::GlyphRun(run) => Some(run),
            _ => None,
        })
        .collect();
    let mut reds = Vec::new();
    let mut tops = Vec::new();
    for run in &runs {
        let anyrender::Paint::Solid(color) = run.brush else {
            panic!("a solid brush, not {:?}", run.brush);
        };
        assert!(run.hint);
        assert_eq!(
            run.embolden,
            Vec2::new(
                f64::from(run.font_size) + f64::from(color.components[0]),
                run.transform.translation().y,
            )
        );
        reds.push(color.components[0]);
        tops.push(run.transform.translation().y);
    }
    // The red `ab` and the rest of the first line, and the second line below
    assert!(
        reds.contains(&1.0) && reds.iter().any(|&red| red < 1.0),
        "{reds:?}"
    );
    assert!(tops.iter().any(|&top| top > tops[0]), "{tops:?}");
}

#[test]
fn replace_edits_every_range_in_one_undo_step() {
    let (mut editor, mut cx) = editor("one two\nthree");
    editor.select(&mut cx, 8, 13);
    let resp = editor.replace(&mut cx, &[(4..7, "2"), (0..3, "1"), (7..8, " ")]);
    assert!(resp.text_changed);
    assert_eq!(editor.text(), "1 2 three");
    // The selection moved with `three`.
    assert_eq!(editor.selections(), vec![(4, 9)]);
    editor.run(&mut cx, crate::Command::Edit(crate::EditCommand::Undo));
    assert_eq!(editor.text(), "one two\nthree");
}

#[test]
fn a_block_caret_covers_the_last_letter_of_a_forward_selection() {
    use crate::CaretShape::{Bar, Block};
    use crate::paint::drawn_caret;
    use floem_editor_core::cursor::CursorAffinity;
    use floem_editor_core::selection::SelRegion;
    let (editor, _) = editor("aé\nb");
    let region = |start, end| SelRegion::new(start, end, CursorAffinity::Backward, None);
    let buffer = &editor.buffer;
    // Forward over `aé` and its break: the block is on the break.
    assert_eq!(drawn_caret(buffer, Block, &region(0, 4)), 3);
    assert_eq!(
        drawn_caret(buffer, Block, &region(0, 3)),
        1,
        "on `é`, not inside it"
    );
    // Backward, and a caret alone: where the caret is.
    assert_eq!(drawn_caret(buffer, Block, &region(3, 1)), 1);
    assert_eq!(drawn_caret(buffer, Block, &region(2, 2)), 2);
    assert_eq!(
        drawn_caret(buffer, Bar, &region(0, 3)),
        3,
        "a bar stays at the end"
    );
}

#[test]
fn set_selections_orders_them_and_names_the_primary_among_them() {
    let (mut editor, mut cx) = editor("0123456789abcdef");
    // Given out of order, the primary first.
    editor.set_selections(&mut cx, &[(12, 10), (0, 1), (5, 6)], 0);
    assert_eq!(editor.selections(), vec![(0, 1), (5, 6), (12, 10)]);
    assert_eq!(editor.primary(), 2);
    assert_eq!(editor.caret(), 10);
}

#[test]
fn set_selections_merges_overlaps_and_the_primary_goes_with_its_merge() {
    let (mut editor, mut cx) = editor("0123456789");
    editor.set_selections(&mut cx, &[(0, 4), (8, 9), (2, 6)], 2);
    assert_eq!(editor.selections(), vec![(0, 6), (8, 9)]);
    assert_eq!(editor.primary(), 0);
}

#[test]
fn set_selections_clamps_to_the_end() {
    let (mut editor, mut cx) = editor("abc");
    editor.set_selections(&mut cx, &[(1, 1), (2, 99)], 1);
    assert_eq!(editor.selections(), vec![(1, 1), (2, 3)]);
}

#[test]
fn typing_at_several_carets_keeps_the_primary_one() {
    let (mut editor, mut cx) = editor("a\nb\nc");
    editor.set_selections(&mut cx, &[(0, 0), (2, 2), (4, 4)], 1);
    type_text(&mut editor, &mut cx, "xy");
    assert_eq!(editor.text(), "xya\nxyb\nxyc");
    assert_eq!(editor.selections(), vec![(2, 2), (6, 6), (10, 10)]);
    // Without keeping it, editor-core makes the last caret primary.
    assert_eq!(editor.primary(), 1);
    assert_eq!(editor.caret(), 6);
    key(&mut editor, &mut cx, Key::Backspace, Modifiers::default());
    assert_eq!(editor.text(), "xa\nxb\nxc");
    assert_eq!(editor.primary(), 1);
}

#[test]
fn moving_several_carets_keeps_the_primary_one() {
    let (mut editor, mut cx) = editor("abc\ndef");
    editor.set_selections(&mut cx, &[(0, 0), (4, 4)], 0);
    key(&mut editor, &mut cx, Key::ArrowRight, Modifiers::default());
    assert_eq!(editor.selections(), vec![(1, 1), (5, 5)]);
    assert_eq!(editor.primary(), 0);
    assert_eq!(editor.caret(), 1);
}

#[test]
fn replacing_keeps_the_primary_selection() {
    let (mut editor, mut cx) = editor("one two three");
    editor.set_selections(&mut cx, &[(0, 3), (4, 7), (8, 13)], 0);
    editor.replace(&mut cx, &[(4..7, "2")]);
    assert_eq!(editor.text(), "one 2 three");
    assert_eq!(editor.primary(), 0);
    assert_eq!(editor.caret(), 3);
}

#[test]
fn undo_brings_back_the_primary_selection_it_held() {
    let (mut editor, mut cx) = editor("a\nb\nc");
    editor.set_selections(&mut cx, &[(0, 0), (2, 2), (4, 4)], 0);
    type_text(&mut editor, &mut cx, "x");
    // The same carets, with another one primary.
    let carets = editor.selections();
    editor.set_selections(&mut cx, &carets, 2);
    editor.run(&mut cx, crate::Command::Edit(crate::EditCommand::Undo));
    assert_eq!(editor.text(), "a\nb\nc");
    assert_eq!(editor.selections(), vec![(0, 0), (2, 2), (4, 4)]);
    assert_eq!(editor.primary(), 0);
}

#[test]
fn marks_move_with_the_text_around_them() {
    let (mut editor, mut cx) = editor("one two\nthree");
    editor.set_marks(vec![0, 4, 5, 8, 99]);
    assert_eq!(editor.marks(), &[0, 4, 5, 8, 13], "past the end: clamped");
    // Written at a mark: after it. Taken away round one: to where it was.
    editor.replace(&mut cx, &[(4..4, "2 "), (5..7, ""), (8..9, "T")]);
    assert_eq!(editor.text(), "one 2 t\nThree");
    assert_eq!(editor.marks(), &[0, 4, 7, 8, 13]);
    // Typing and undo move them too.
    editor.select(&mut cx, 0, 0);
    type_text(&mut editor, &mut cx, "ab");
    assert_eq!(editor.marks(), &[0, 6, 9, 10, 15]);
    editor.run(&mut cx, crate::Command::Edit(crate::EditCommand::Undo));
    assert_eq!(editor.marks(), &[0, 4, 7, 8, 13]);
    editor.set_text("x");
    assert_eq!(editor.marks(), &[0, 1, 1, 1, 1]);
}

/// What a paste wrote, kept apart as the host asked, through typing before it, at its edges
/// and inside it, a deletion across its end, and undo and redo.
#[test]
fn ranges_move_split_and_come_back_with_undo() {
    let (mut editor, mut cx) = editor("ab");
    let undo = |editor: &mut CodeEditor, cx: &mut TextContext| {
        editor.run(cx, Command::Edit(crate::EditCommand::Undo))
    };
    let redo = |editor: &mut CodeEditor, cx: &mut TextContext| {
        editor.run(cx, Command::Edit(crate::EditCommand::Redo))
    };
    editor.select(&mut cx, 1, 1);
    editor.handle_input(&mut cx, EditorInput::Paste(":rho".into()));
    assert_eq!(editor.text(), "a:rhob");
    assert_eq!(editor.inserted(), &[1..5]);
    // Nothing is kept until the host says so.
    assert_eq!(editor.ranges(), &[] as &[std::ops::Range<usize>]);
    editor.set_ranges(editor.inserted().to_vec());
    assert_eq!(editor.ranges(), &[1..5]);

    // Written before it, and at either edge: it moves, and takes none of it.
    editor.select(&mut cx, 0, 0);
    type_text(&mut editor, &mut cx, "x");
    assert_eq!(editor.text(), "xa:rhob");
    assert_eq!(editor.ranges(), &[2..6]);
    editor.select(&mut cx, 2, 2);
    type_text(&mut editor, &mut cx, "y");
    editor.select(&mut cx, 7, 7);
    type_text(&mut editor, &mut cx, "z");
    assert_eq!(editor.text(), "xay:rhozb");
    assert_eq!(editor.ranges(), &[3..7]);
    // Written inside it: it splits around what was written.
    editor.select(&mut cx, 5, 5);
    type_text(&mut editor, &mut cx, "Q");
    assert_eq!(editor.text(), "xay:rQhozb");
    assert_eq!(editor.ranges(), &[3..5, 6..8]);
    // Taken away across its end: what is left of it stays.
    editor.select(&mut cx, 7, 9);
    key(&mut editor, &mut cx, Key::Backspace, Modifiers::default());
    assert_eq!(editor.text(), "xay:rQhb");
    assert_eq!(editor.ranges(), &[3..5, 6..7]);

    // Undo brings back the letters and that they were pasted; redo takes them again.
    undo(&mut editor, &mut cx);
    assert_eq!(editor.text(), "xay:rQhozb");
    assert_eq!(editor.ranges(), &[3..5, 6..8]);
    redo(&mut editor, &mut cx);
    assert_eq!(editor.text(), "xay:rQhb");
    assert_eq!(editor.ranges(), &[3..5, 6..7]);
    // Undone back past the paste, nothing is kept; redone, the paste is again.
    for _ in 0..20 {
        undo(&mut editor, &mut cx);
    }
    assert_eq!(editor.text(), "ab");
    assert!(editor.ranges().is_empty());
    redo(&mut editor, &mut cx);
    assert_eq!(editor.text(), "a:rhob");
    assert_eq!(editor.ranges(), &[1..5]);
    // A new edit drops what redo would have brought back.
    editor.select(&mut cx, 0, 0);
    type_text(&mut editor, &mut cx, "n");
    assert_eq!(editor.ranges(), &[2..6]);
    redo(&mut editor, &mut cx);
    assert_eq!(editor.text(), "na:rhob");

    // Ranges that touch are one; a new text drops them.
    editor.set_ranges(vec![4..6, 0..1, 1..2, 9..99]);
    assert_eq!(editor.ranges(), &[0..2, 4..6]);
    editor.set_text("x");
    assert!(editor.ranges().is_empty());
}

/// The ghost shows after the caret it was set at, and goes with an edit; while the caret is
/// elsewhere it does not show, and back there it does.
#[test]
fn a_ghost_follows_its_caret_until_an_edit() {
    let (mut editor, mut cx) = editor(":rh");
    let ghost = crate::Ghost {
        text: "o".into(),
        color: Color::WHITE,
    };
    editor.select(&mut cx, 3, 3);
    editor.set_ghost(Some(ghost.clone()));
    assert_eq!(editor.ghost(), Some(&ghost));
    editor.select(&mut cx, 1, 1);
    assert_eq!(editor.ghost(), None);
    editor.select(&mut cx, 3, 3);
    assert_eq!(editor.ghost(), Some(&ghost));
    editor.select(&mut cx, 2, 3);
    assert_eq!(editor.ghost(), None, "a selection, not a caret");
    editor.select(&mut cx, 3, 3);
    type_text(&mut editor, &mut cx, "o");
    assert_eq!(editor.ghost(), None);
    editor.select(&mut cx, 3, 3);
    assert_eq!(editor.ghost(), None, "an edit took it away");
}

/// Painted, the ghost is its own colour's letters right after the caret, on the caret's line,
/// and only while the editor has the focus.
#[test]
fn a_ghost_is_painted_after_the_caret_in_its_colour() {
    let (mut editor, mut cx) = editor(":rh\nx");
    editor.select(&mut cx, 3, 3);
    editor.set_ghost(Some(crate::Ghost {
        text: "o@lab".into(),
        color: RED,
    }));
    let reds = |editor: &mut CodeEditor, cx: &mut TextContext| {
        let mut scene = anyrender::Scene::new();
        editor.paint(cx, &mut scene, Affine::IDENTITY, &PlainInk);
        scene
            .commands
            .iter()
            .filter_map(|command| match command {
                RenderCommand::GlyphRun(run) if run.brush == anyrender::Paint::Solid(RED) => Some(
                    run.glyphs
                        .iter()
                        .map(|glyph| run.transform * Point::new(glyph.x as f64, glyph.y as f64))
                        .collect::<Vec<_>>(),
                ),
                _ => None,
            })
            .flatten()
            .collect::<Vec<_>>()
    };
    assert!(reds(&mut editor, &mut cx).is_empty(), "unfocused: no ghost");
    editor.handle_input(&mut cx, EditorInput::Focus(true));
    let drawn = reds(&mut editor, &mut cx);
    let text_x = editor.text_x();
    let lh = editor.line_height(&mut cx);
    let layout = editor.cache.line(&mut cx, &editor.buffer, 0);
    let after_caret = super::caret_point(layout, 3).x + text_x;
    assert_eq!(drawn.len(), 5, "o@lab: {drawn:?}");
    assert!((drawn[0].x - after_caret).abs() < 0.5, "{drawn:?} vs {after_caret}");
    assert!(drawn.iter().all(|point| point.y < lh), "on the caret's line");
    assert_eq!(editor.text(), ":rh\nx", "no part of the text");
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts")]
fn an_italic_style_slants_every_line() {
    let mut cx = TextContext::new();
    let mut slant = |italic: bool| {
        let (mut editor, _) = editor("abc\ndef");
        editor.set_style(crate::EditorStyle {
            italic,
            ..Default::default()
        });
        editor.caret_rect(&mut cx);
        let layout = editor.cache.line(&mut cx, &editor.buffer, 1);
        let run = layout.lines().next().unwrap().runs().next().unwrap();
        (run.font().data.id(), run.font().index, run.synthesis().skew())
    };
    // An italic face, or the upright one skewed.
    assert_ne!(slant(true), slant(false));
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn a_label_is_drawn_in_its_colour_over_the_letters_it_hides_until_an_edit() {
    let (mut editor, mut cx) = editor("ab cd\nef");
    editor.set_labels(vec![crate::Label {
        at: 3,
        text: "zq".into(),
        shift: 2.0,
        scale: 1.0,
        color: RED,
        covers: 3..5,
    }]);
    let mut scene = anyrender::Scene::new();
    editor.paint(&mut cx, &mut scene, Affine::IDENTITY, &PlainInk);
    let text_x = editor.text_x();
    let lh = editor.line_height(&mut cx);
    let layout = editor.cache.line(&mut cx, &editor.buffer, 0);
    let col = |col| super::caret_point(layout, col).x + text_x;
    // The letters the label hides are left out of the text, and only those.
    let drawn: Vec<f64> = scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::GlyphRun(run) if run.brush != anyrender::Paint::Solid(RED) => Some(
                run.glyphs
                    .iter()
                    .map(|glyph| run.transform * Point::new(glyph.x as f64, glyph.y as f64)),
            ),
            _ => None,
        })
        .flatten()
        .filter(|point| point.y < lh)
        .map(|point| point.x)
        .collect();
    let shows = |at: usize| drawn.iter().any(|x| (x - col(at)).abs() < 0.5);
    assert!(shows(0) && shows(1), "ab shows: {drawn:?}");
    assert!(!shows(3) && !shows(4), "cd is hidden: {drawn:?}");
    // The label, in red, two pixels left of `c`.
    let reds: Vec<f64> = scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::GlyphRun(run) if run.brush == anyrender::Paint::Solid(RED) => {
                Some(run.transform.translation().x)
            }
            _ => None,
        })
        .collect();
    let [x] = reds[..] else {
        panic!("one red run, not {reds:?}");
    };
    assert!((x - (col(3) - 2.0)).abs() < 0.5, "{x} vs {}", col(3));
    // An edit drops it.
    editor.select(&mut cx, 0, 0);
    type_text(&mut editor, &mut cx, "x");
    let mut scene = anyrender::Scene::new();
    editor.paint(&mut cx, &mut scene, Affine::IDENTITY, &PlainInk);
    assert!(!scene.commands.iter().any(|command| matches!(
        command,
        RenderCommand::GlyphRun(run) if run.brush == anyrender::Paint::Solid(RED)
    )));
}

#[test]
#[cfg_attr(not(feature = "system-fonts"), ignore = "needs fonts for line metrics")]
fn the_visible_range_is_the_lines_in_view() {
    let text = (0..100).map(|i| format!("l{i}")).collect::<Vec<_>>().join("\n");
    let (mut editor, mut cx) = editor(&text);
    let lh = editor.line_height(&mut cx);
    editor.set_size(Size::new(400.0, lh * 5.0));
    editor.set_scroll_offset(Vec2::new(0.0, lh * 10.0));
    let range = editor.visible_range(&mut cx);
    assert_eq!(&text[range], "l10\nl11\nl12\nl13\nl14");
    assert!((editor.text_width(&mut cx, "ab") - 2.0 * editor.text_width(&mut cx, "a")).abs() < 0.5);
}
