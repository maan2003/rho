// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Tests for optimal line breaking (`TextWrapStyle::Pretty`) and hyphenation.

use alloc::string::String;
use alloc::vec::Vec;

use super::utils::{
    ColorBrush,
    fonts::{FONT_FAMILY_LIST, create_font_context},
};
use crate::layout::hyphenation::{MIN_LETTERS_AFTER, MIN_LETTERS_BEFORE};
use crate::{
    FontContext, FontFamily, Hyphens, Layout, LayoutContext, OverflowWrap, StyleProperty,
    TextWrapStyle,
};

struct Env {
    fcx: FontContext,
    lcx: LayoutContext<ColorBrush>,
}

impl Env {
    fn new() -> Self {
        Self {
            fcx: create_font_context(),
            lcx: LayoutContext::new(),
        }
    }

    fn layout(
        &mut self,
        text: &str,
        width: f32,
        style: TextWrapStyle,
        hyphens: Hyphens,
    ) -> Layout<ColorBrush> {
        self.layout_with(text, width, style, &[StyleProperty::Hyphens(hyphens)])
    }

    fn layout_with(
        &mut self,
        text: &str,
        width: f32,
        style: TextWrapStyle,
        properties: &[StyleProperty<'static, ColorBrush>],
    ) -> Layout<ColorBrush> {
        let mut builder = self.lcx.ranged_builder(&mut self.fcx, text, 1., false);
        builder.push_default(FontFamily::from(FONT_FAMILY_LIST));
        builder.push_default(StyleProperty::FontSize(16.));
        builder.push_default(StyleProperty::Locale(Some("en-US".parse().unwrap())));
        for property in properties {
            builder.push_default(property.clone());
        }
        let mut layout = builder.build(text);
        layout.set_text_wrap_style(style);
        layout.break_all_lines(Some(width));
        layout
    }
}

/// The lines of `layout` as text, each hyphenated one ending in `-`.
fn lines(layout: &Layout<ColorBrush>, text: &str) -> Vec<String> {
    layout
        .lines()
        .map(|line| {
            let mut words = String::from(text[line.text_range()].trim_end());
            if line.data.hyphen.is_some() {
                words.push('-');
            }
            words
        })
        .collect()
}

const PARAGRAPH: &str = "The line breaker chooses every break of a paragraph together, \
weighing each way of breaking it against the others, so that no line is left much shorter than \
the lines around it and the last line does not hold a single short word alone at the end.";

/// A paragraph of the length of a message's, with long words.
const LONG: &str = "Typesetting systems have long distinguished between the greedy approach, \
which fills each line with as many words as it can hold before moving on, and the total-fit \
approach, which considers the paragraph as a whole. The difference is most visible in narrow \
columns, where a single long word that does not fit can leave a conspicuously short line behind \
it, and where the final line of a paragraph sometimes holds nothing but one solitary syllable. \
Hyphenation helps considerably: dividing an unwieldy word between two lines evens the rag, \
provided that hyphens do not pile up on consecutive lines and never break the paragraph's last \
word.";

/// The room left at the end of each line of `layout` but its last, squared, in percent of `width`.
fn squared_slack(layout: &Layout<ColorBrush>, width: f32) -> f32 {
    let lines: Vec<_> = layout.lines().collect();
    lines[..lines.len() - 1]
        .iter()
        .map(|line| {
            let metrics = line.metrics();
            let slack = 100. * (width - (metrics.advance - metrics.hanging_advance)) / width;
            slack * slack
        })
        .sum()
}

/// The part of `width` the last line of `layout` fills.
fn last_line_fill(layout: &Layout<ColorBrush>, width: f32) -> f32 {
    let metrics = *layout.lines().last().unwrap().metrics();
    (metrics.advance - metrics.hanging_advance) / width
}

/// Checks that the lines of `layout` hold all of `text`, in order, and each fits in `width`.
fn assert_lines_hold(layout: &Layout<ColorBrush>, text: &str, width: f32) {
    let mut end = 0;
    for line in layout.lines() {
        let range = line.text_range();
        assert_eq!(range.start, end, "lines are contiguous at width {width}");
        end = range.end;
        let metrics = line.metrics();
        assert!(
            metrics.advance - metrics.hanging_advance <= width + 0.1,
            "line {:?} is {} wide in {width}",
            &text[range],
            metrics.advance - metrics.hanging_advance,
        );
    }
    assert_eq!(
        end,
        text.len(),
        "the lines hold the whole text at width {width}"
    );
}

#[test]
fn pretty_leaves_no_word_alone_on_the_last_line() {
    let mut env = Env::new();
    let greedy = env.layout(PARAGRAPH, 260., TextWrapStyle::Auto, Hyphens::Manual);
    let pretty = env.layout(PARAGRAPH, 260., TextWrapStyle::Pretty, Hyphens::Manual);

    assert_eq!(lines(&greedy, PARAGRAPH).last().unwrap(), "end.");
    assert_eq!(lines(&pretty, PARAGRAPH).last().unwrap(), "the end.");
    assert_lines_hold(&pretty, PARAGRAPH, 260.);
}

#[test]
fn pretty_lines_are_no_more_ragged_than_greedy_ones() {
    // Where the greedy last line is not short, pretty breaking pays no penalty to beat it, so its
    // lines can't be more ragged.
    let mut env = Env::new();
    let mut evened = 0;
    let mut compared = 0;
    for width in (150..600).step_by(7) {
        let width = width as f32;
        let greedy = env.layout(LONG, width, TextWrapStyle::Auto, Hyphens::Manual);
        let pretty = env.layout(LONG, width, TextWrapStyle::Pretty, Hyphens::Manual);
        assert_lines_hold(&pretty, LONG, width);
        if f64::from(last_line_fill(&greedy, width)) < crate::layout::pretty::SHORT_LAST_LINE {
            continue;
        }
        compared += 1;
        let (greedy, pretty) = (squared_slack(&greedy, width), squared_slack(&pretty, width));
        assert!(
            pretty <= greedy + 0.01,
            "at width {width}, pretty lines leave {pretty} and greedy ones {greedy}"
        );
        if pretty < greedy - 1. {
            evened += 1;
        }
    }
    assert!(compared > 30, "only {compared} widths compared");
    assert!(
        evened > compared / 4,
        "pretty breaking evened {evened} of {compared}"
    );
}

#[test]
fn a_hyphen_never_ends_the_line_before_the_last() {
    let mut env = Env::new();
    let mut hyphenated = 0;
    for width in (150..600).step_by(3) {
        let width = width as f32;
        let layout = env.layout(LONG, width, TextWrapStyle::Pretty, Hyphens::Auto);
        assert_lines_hold(&layout, LONG, width);
        let hyphens: Vec<bool> = layout
            .lines()
            .map(|line| line.data.hyphen.is_some())
            .collect();
        hyphenated += hyphens.iter().filter(|&&h| h).count();
        assert!(
            hyphens.len() < 2 || !hyphens[hyphens.len() - 2] && !hyphens[hyphens.len() - 1],
            "at width {width}: {:?}",
            lines(&layout, LONG)
        );
    }
    assert!(hyphenated > 20, "only {hyphenated} hyphens");
}

#[test]
fn greedy_breaking_hyphenates_nothing() {
    let mut env = Env::new();
    for width in (150..600).step_by(10) {
        let layout = env.layout(LONG, width as f32, TextWrapStyle::Auto, Hyphens::Auto);
        assert!(layout.lines().all(|line| line.data.hyphen.is_none()));
    }
}

#[test]
fn a_hyphen_is_drawn_after_the_line_and_is_not_in_its_text() {
    let mut env = Env::new();
    // At this width, "considerably" is hyphenated.
    let width = (150..600)
        .map(|width| width as f32)
        .find(|&width| {
            let layout = env.layout(LONG, width, TextWrapStyle::Pretty, Hyphens::Auto);
            lines(&layout, LONG)
                .iter()
                .any(|line| line.ends_with("consid-"))
        })
        .expect("some width hyphenates \"considerably\"");
    let layout = env.layout(LONG, width, TextWrapStyle::Pretty, Hyphens::Auto);
    let line = layout
        .lines()
        .find(|line| line.data.hyphen.is_some())
        .unwrap();
    assert!(LONG[line.text_range()].ends_with("consid"));

    let hyphen = line.data.hyphen.unwrap().hyphen;
    let runs: Vec<_> = line
        .items()
        .filter_map(|item| match item {
            crate::PositionedLayoutItem::GlyphRun(run) => Some(run),
            crate::PositionedLayoutItem::InlineBox(_) => None,
        })
        .collect();
    let last = runs.last().unwrap();
    let glyphs: Vec<_> = last.positioned_glyphs().collect();
    let drawn = glyphs.last().unwrap();
    assert_eq!(drawn.id, hyphen.glyph_id);
    assert_eq!(drawn.advance, hyphen.advance);
    // The hyphen is the advance of a hyphen in the font, past the "d" before it.
    let d = glyphs[glyphs.len() - 2];
    assert_eq!(drawn.x, d.x + d.advance);
    assert!(
        hyphen.advance > 2. && hyphen.advance < 10.,
        "{}",
        hyphen.advance
    );
    // The line's advance includes it.
    let runs_advance: f32 = runs.iter().map(|run| run.advance()).sum();
    assert!((runs_advance - line.metrics().advance).abs() < 0.01);
    assert!((last.offset() + last.advance() - (drawn.x + drawn.advance)).abs() < 0.01);
}

/// The words of `text` that get hyphenation points, with the points as `-`.
fn hyphenated_words(
    env: &mut Env,
    text: &str,
    properties: &[StyleProperty<'static, ColorBrush>],
) -> Vec<String> {
    let layout = env.layout_with(text, f32::MAX, TextWrapStyle::Pretty, properties);
    let chars: Vec<char> = text.chars().collect();
    let points: Vec<usize> = layout
        .data
        .hyphenation_points
        .iter()
        .map(|point| point.char_index as usize)
        .collect();
    let mut words = Vec::new();
    let mut start = 0;
    for (index, word) in text.split(' ').enumerate() {
        let _ = index;
        let len = word.chars().count();
        let inside: Vec<usize> = points
            .iter()
            .filter(|&&p| p > start && p < start + len)
            .map(|&p| p - start)
            .collect();
        if !inside.is_empty() {
            let mut hyphenated = String::new();
            for (i, c) in chars[start..start + len].iter().enumerate() {
                if inside.contains(&i) {
                    hyphenated.push('-');
                }
                hyphenated.push(*c);
            }
            words.push(hyphenated);
        }
        start += len + 1;
    }
    words
}

#[test]
fn only_words_are_hyphenated() {
    let mut env = Env::new();
    let text = "hyphenation (documentation), unconventional. snake_case_identifier path/to/directory \
example.com/documentation camelCaseIdentifier version2release HYPHENATION :roboman @everyone \
#channel well-documented programmer's under pencil Typography";
    let words = hyphenated_words(&mut env, text, &[StyleProperty::Hyphens(Hyphens::Auto)]);
    assert_eq!(
        words,
        [
            "hy-phen-ation",
            "(doc-u-men-ta-tion),",
            "un-con-ven-tional.",
            "pen-cil",
            "Ty-pog-ra-phy",
        ]
    );
    for word in &words {
        let letters: Vec<&str> = word
            .trim_matches(|c: char| !c.is_alphabetic())
            .split('-')
            .collect();
        assert!(letters[0].chars().count() >= MIN_LETTERS_BEFORE, "{word}");
        assert!(
            letters.last().unwrap().chars().count() >= MIN_LETTERS_AFTER,
            "{word}"
        );
    }
}

#[test]
fn hyphenation_needs_hyphens_auto_and_a_language_with_patterns() {
    let mut env = Env::new();
    let text = "hyphenation documentation";
    assert!(
        hyphenated_words(&mut env, text, &[StyleProperty::Hyphens(Hyphens::Manual)]).is_empty()
    );
    for locale in [None, Some("de".parse().unwrap())] {
        assert!(
            hyphenated_words(
                &mut env,
                text,
                &[
                    StyleProperty::Hyphens(Hyphens::Auto),
                    StyleProperty::Locale(locale)
                ]
            )
            .is_empty(),
            "{locale:?}"
        );
    }
}

#[test]
fn a_word_wider_than_the_line_is_broken_and_the_lines_around_it_still_fit() {
    let mut env = Env::new();
    let text = "A short paragraph with an identifier \
                Supercalifragilisticexpialidocious_and_then_some_more_letters in the middle of it, \
                followed by enough ordinary words to fill a few more lines after it, and a last line.";
    for width in (120..300).step_by(9) {
        let width = width as f32;
        let layout = env.layout_with(
            text,
            width,
            TextWrapStyle::Pretty,
            &[
                StyleProperty::Hyphens(Hyphens::Auto),
                StyleProperty::OverflowWrap(OverflowWrap::Anywhere),
            ],
        );
        assert_lines_hold(&layout, text, width);
    }
}
